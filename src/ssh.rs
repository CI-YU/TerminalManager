//! SSH 後端：每條連線有自己的執行緒與 tokio 執行環境。

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use russh::{
    Channel, ChannelMsg, ChannelOpenFailure, Disconnect, Preferred, cipher, client, compression,
    kex,
    keys::{Algorithm, EcdsaCurve, HashAlg, PublicKeyOrCertificate},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

use crate::{
    backend::*,
    model::{Forward, ForwardKind, Hop},
    shell::integration::ShellKind,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const KEEPALIVE: Duration = Duration::from_secs(30);

enum Control {
    Data(Vec<u8>),
    Resize(Size),
}

pub struct SshBackend {
    output: Option<Output>,
    control: mpsc::UnboundedSender<Control>,
}

impl SshBackend {
    /// `chain` 由最外層跳板到目標主機。
    pub fn connect(chain: Vec<Hop>, forwards: Vec<Forward>, size: Size) -> anyhow::Result<Self> {
        let (producer, output) = output_pair();
        let (control, control_rx) = mpsc::unbounded_channel();
        thread::Builder::new().name("ssh".into()).spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let exit = match runtime {
                Ok(runtime) => {
                    let exit = runtime.block_on(run(chain, forwards, size, control_rx, &producer));
                    runtime.shutdown_background();
                    exit
                },
                Err(e) => Exit::Failed { why: format!("無法建立執行環境：{e}"), retry: false },
            };
            producer.finish(exit);
        })?;
        Ok(Self { output: Some(output), control })
    }
}

impl TerminalBackend for SshBackend {
    fn take_output(&mut self) -> Option<Output> {
        self.output.take()
    }

    fn write(&self, data: &[u8]) {
        let _ = self.control.send(Control::Data(data.to_vec()));
    }

    fn resize(&self, size: Size) {
        let _ = self.control.send(Control::Resize(size));
    }
}

fn preferred() -> Preferred {
    Preferred {
        kex: Cow::Borrowed(&[
            kex::MLKEM768X25519_SHA256,
            kex::CURVE25519,
            kex::CURVE25519_PRE_RFC_8731,
            kex::DH_GEX_SHA256,
            kex::DH_G14_SHA256,
            kex::DH_G16_SHA512,
            kex::DH_G18_SHA512,
            kex::DH_G17_SHA512,
            kex::DH_G15_SHA512,
            kex::EXTENSION_SUPPORT_AS_CLIENT,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
        ]),
        key: Cow::Borrowed(&[
            Algorithm::Ed25519,
            Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
            Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
            Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
        ]),
        cipher: Cow::Borrowed(&[
            cipher::CHACHA20_POLY1305,
            cipher::AES_256_GCM,
            cipher::AES_256_CTR,
            cipher::AES_192_CTR,
            cipher::AES_128_CTR,
        ]),
        compression: Cow::Borrowed(&[compression::NONE]),
        ..Preferred::DEFAULT
    }
}

fn config() -> Arc<client::Config> {
    let mut config = client::Config::default();
    config.preferred = preferred();
    config.keepalive_interval = Some(KEEPALIVE);
    config.keepalive_max = 3;
    config.inactivity_timeout = None;
    config.nodelay = true;
    Arc::new(config)
}

type RemoteForwards = Arc<Mutex<HashMap<u32, (String, u16)>>>;

struct Client {
    address: String,
    expected: Option<String>,
    events: std::sync::mpsc::Sender<BackendEvent>,
    /// 拒絕主機金鑰的原因，由 `connect_hop` 取出顯示。
    rejected: Arc<Mutex<Option<String>>>,
    /// 已要求的 `-R` 轉發：監聽埠 → 目標。
    remote: RemoteForwards,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let reject = |why: String| {
            *self.rejected.lock().unwrap() = Some(why);
            Ok(false)
        };
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return reject("伺服器提供的是主機憑證，本程式只支援主機金鑰".into());
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        match &self.expected {
            Some(known) if *known != fingerprint => reject(format!(
                "{} 的主機指紋與記錄不符，已拒絕連線。\r\n  記錄：{known}\r\n  收到：{fingerprint}\r\n\
                 可能是主機重灌，也可能有人攔截連線，請先向管理者確認。",
                self.address
            )),
            Some(_) => Ok(true),
            None => {
                self.expected = Some(fingerprint.clone());
                let _ = self.events.send(BackendEvent::NewHostKey {
                    address: self.address.clone(),
                    fingerprint,
                });
                Ok(true)
            },
        }
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let target = self.remote.lock().unwrap().get(&connected_port).cloned();
        let Some((host, port)) = target else {
            reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        };
        tokio::spawn(async move {
            match TcpStream::connect((host.as_str(), port)).await {
                Ok(mut socket) => {
                    reply.accept().await;
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                },
                Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
            }
        });
        Ok(())
    }
}

type Handle = client::Handle<Client>;

async fn say(out: &Producer, color: u8, text: &str) {
    out.send(format!("\x1b[{color}m{text}\x1b[0m\r\n").into_bytes()).await;
}

fn explain(error: &russh::Error) -> String {
    match error {
        russh::Error::IO(e) => match e.kind() {
            std::io::ErrorKind::ConnectionRefused => "連線被拒絕".into(),
            std::io::ErrorKind::TimedOut => "連線逾時".into(),
            _ => format!("網路錯誤：{e}"),
        },
        russh::Error::NoCommonAlgo { .. } => {
            format!("沒有雙方都支援的演算法（只提供 RSA 主機金鑰的伺服器無法連線）：{error}")
        },
        russh::Error::KeepaliveTimeout => "伺服器沒有回應".into(),
        russh::Error::Disconnect | russh::Error::HUP => "伺服器中斷連線".into(),
        _ => error.to_string(),
    }
}

struct Failure {
    why: String,
    /// 網路問題才值得重試；密碼被拒或指紋不符時重試可能讓帳號被鎖。
    retry: bool,
}

impl Failure {
    fn network(why: String) -> Self {
        Self { why, retry: true }
    }

    fn refused(why: String) -> Self {
        Self { why, retry: false }
    }
}

/// 連到一台主機並登入；`via` 是上一台跳板。
async fn connect_hop(
    hop: &Hop,
    via: Option<&Handle>,
    out: &Producer,
) -> Result<(Handle, RemoteForwards), Failure> {
    let rejected = Arc::new(Mutex::new(None));
    let remote = RemoteForwards::default();
    let handler = Client {
        address: hop.address(),
        expected: hop.fingerprint.clone(),
        events: out.events.clone(),
        rejected: rejected.clone(),
        remote: remote.clone(),
    };

    let connecting = async {
        match via {
            None => client::connect(config(), (hop.host.as_str(), hop.port), handler).await,
            Some(jump) => {
                let channel = jump
                    .channel_open_direct_tcpip(hop.host.clone(), hop.port.into(), "127.0.0.1", 0)
                    .await?;
                client::connect_stream(config(), channel.into_stream(), handler).await
            },
        }
    };
    let mut handle = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Err(_) => return Err(Failure::network("連線逾時".into())),
        Ok(Err(e)) => {
            return Err(match rejected.lock().unwrap().take() {
                Some(why) => Failure::refused(why),
                None => Failure::network(explain(&e)),
            });
        },
        Ok(Ok(handle)) => handle,
    };

    let login = handle.authenticate_password(hop.user.clone(), hop.password.as_str());
    match tokio::time::timeout(CONNECT_TIMEOUT, login).await {
        Err(_) => Err(Failure::network("登入逾時".into())),
        Ok(Err(e)) => Err(Failure::network(explain(&e))),
        Ok(Ok(result)) if result.success() => Ok((handle, remote)),
        Ok(Ok(_)) => Err(Failure::refused(format!(
            "登入失敗：{} 的密碼被拒，或伺服器不接受密碼登入",
            hop.user
        ))),
    }
}

async fn start_forward(
    handle: &Arc<Handle>,
    remote: &RemoteForwards,
    fw: &Forward,
) -> Result<String, String> {
    let (target, target_port) = (fw.target.trim().to_owned(), fw.target_port);
    match fw.kind {
        ForwardKind::Local => {
            let bind = fw.bind_address().trim_matches(['[', ']']).to_owned();
            let listener =
                TcpListener::bind((bind.as_str(), fw.port)).await.map_err(|e| e.to_string())?;
            let handle = Arc::downgrade(handle);
            tokio::spawn(async move {
                while let Ok((mut socket, from)) = listener.accept().await {
                    let Some(handle) = handle.upgrade() else { break };
                    let target = target.clone();
                    tokio::spawn(async move {
                        let channel = handle
                            .channel_open_direct_tcpip(
                                target,
                                target_port.into(),
                                from.ip().to_string(),
                                from.port().into(),
                            )
                            .await;
                        drop(handle);
                        if let Ok(channel) = channel {
                            let mut stream = channel.into_stream();
                            let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                        }
                    });
                }
            });
            Ok(fw.to_string())
        },
        ForwardKind::Remote => {
            let requested = u32::from(fw.port);
            if requested != 0 {
                remote.lock().unwrap().insert(requested, (target.clone(), target_port));
            }
            match handle.tcpip_forward(fw.bind_address(), requested).await {
                Ok(assigned) => {
                    // 監聽埠為 0 時由伺服器指定，以實際的埠登記。
                    let port = if requested == 0 { assigned } else { requested };
                    remote.lock().unwrap().insert(port, (target, target_port));
                    Ok(if requested == 0 { format!("{fw}（實際監聽埠 {port}）") } else { fw.to_string() })
                },
                Err(e) => {
                    remote.lock().unwrap().remove(&requested);
                    Err(match e {
                        russh::Error::RequestDenied => "伺服器拒絕".into(),
                        e => explain(&e),
                    })
                },
            }
        },
    }
}

/// 以另一個通道詢問登入 shell；失敗時不影響使用中的終端機。
async fn detect_shell(handle: &Handle) -> Option<ShellKind> {
    let query = async {
        let mut channel = handle.channel_open_session().await.ok()?;
        channel.exec(true, "echo $SHELL").await.ok()?;
        let mut text = Vec::new();
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } if text.len() < 1024 => text.extend_from_slice(&data),
                ChannelMsg::Failure | ChannelMsg::Close => break,
                _ => {},
            }
        }
        Some(ShellKind::detect(&String::from_utf8_lossy(&text)))
    };
    tokio::time::timeout(Duration::from_secs(5), query).await.ok().flatten()
}

async fn run(
    chain: Vec<Hop>,
    forwards: Vec<Forward>,
    mut size: Size,
    mut control: mpsc::UnboundedReceiver<Control>,
    out: &Producer,
) -> Exit {
    // 跳板的 handle 必須活著，後面的連線才不會中斷。
    let mut handles: Vec<Handle> = Vec::new();
    let mut remote = RemoteForwards::default();
    let total = chain.len();
    for (i, hop) in chain.iter().enumerate() {
        let role = if i + 1 < total { "跳板 " } else { "" };
        say(out, 90, &format!("正在連線到{role} {}（{}:{}）…", hop.name, hop.host, hop.port)).await;
        // 連線途中關閉分頁時立即放棄。
        let result = tokio::select! {
            result = connect_hop(hop, handles.last(), out) => result,
            _ = closed(&mut control, &mut size) => return Exit::Clean,
        };
        match result {
            Ok((handle, forwards)) => {
                handles.push(handle);
                remote = forwards;
            },
            Err(Failure { why, retry }) => {
                let why = format!("{role}{}：{why}", hop.name);
                say(out, 31, &why).await;
                return Exit::Failed { why, retry };
            },
        }
    }
    let Some(handle) = handles.pop().map(Arc::new) else {
        return Exit::Failed { why: "沒有連線目標".into(), retry: false };
    };

    for fw in &forwards {
        match start_forward(&handle, &remote, fw).await {
            Ok(text) => {
                say(out, 90, &format!("埠轉發已建立：{text}")).await;
                if fw.kind == ForwardKind::Local && fw.is_public() {
                    say(out, 33, "  警告：此埠對其他電腦開放").await;
                }
            },
            Err(e) => say(out, 33, &format!("埠轉發失敗：{fw}：{e}")).await,
        }
    }

    let channel = async {
        let channel = handle.channel_open_session().await?;
        channel
            .request_pty(false, "xterm-256color", size.cols.into(), size.rows.into(), 0, 0, &[])
            .await?;
        channel.request_shell(false).await?;
        Ok::<_, russh::Error>(channel)
    };
    let mut channel = match channel.await {
        Ok(channel) => channel,
        Err(e) => {
            let why = format!("無法開啟 shell：{}", explain(&e));
            say(out, 31, &why).await;
            return Exit::Failed { why, retry: true };
        },
    };
    let _ = out.events.send(BackendEvent::Connected);

    let (probe, shell) = (handle.clone(), out.shell.clone());
    let probe = tokio::spawn(async move {
        let _ = shell.set(detect_shell(&probe).await.unwrap_or(ShellKind::Other));
    });

    let mut clean = false;
    let exit = loop {
        tokio::select! {
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    if !out.send(data.to_vec()).await {
                        break Exit::Clean;
                    }
                },
                Some(ChannelMsg::ExitStatus { .. } | ChannelMsg::ExitSignal { .. }) => clean = true,
                Some(ChannelMsg::Close) => break Exit::Clean,
                Some(_) => {},
                None if clean => break Exit::Clean,
                None => break Exit::Lost("連線中斷".into()),
            },
            msg = control.recv() => match msg {
                Some(Control::Data(data)) => {
                    if channel.data_bytes(data).await.is_err() && !clean {
                        break Exit::Lost("連線中斷".into());
                    }
                },
                Some(Control::Resize(size)) => {
                    let _ = channel.window_change(size.cols.into(), size.rows.into(), 0, 0).await;
                },
                // 分頁已關閉。
                None => break Exit::Clean,
            },
        }
    };
    probe.abort();
    let bye = handle.disconnect(Disconnect::ByApplication, "", "");
    let _ = tokio::time::timeout(Duration::from_millis(500), bye).await;
    exit
}

/// 等到分頁關閉為止。連線完成前的輸入沒有接收對象，直接捨棄；視窗大小則記下來。
async fn closed(control: &mut mpsc::UnboundedReceiver<Control>, size: &mut Size) {
    while let Some(message) = control.recv().await {
        if let Control::Resize(new) = message {
            *size = new;
        }
    }
}
