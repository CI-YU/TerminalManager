//! 以內附的本機測試伺服器驗證 SSH 登入、跳板、轉發、斷線與 shell integration。

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener as StdListener, TcpStream as StdStream},
    path::PathBuf,
    sync::{Arc, Mutex, atomic::{AtomicU32, Ordering}},
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line},
    term::cell::Flags,
};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use russh::{
    Channel, ChannelId, ChannelOpenFailure,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
};
use terminal_manager::{
    backend::*,
    engine::*,
    model::*,
    settings::Settings,
    shell::tracker::{color_class, line_text},
    ssh::SshBackend,
};
use tokio::io::copy_bidirectional;
use zeroize::Zeroizing;

type Input = std::sync::mpsc::Sender<Vec<u8>>;

#[derive(Clone)]
struct Server {
    shell: String,
    home: PathBuf,
    logins: Arc<AtomicU32>,
    sizes: Arc<Mutex<Vec<(u32, u32)>>>,
    inputs: Arc<Mutex<HashMap<ChannelId, Input>>>,
    /// 腳本模式的 shell 通道；轉發通道的資料不在這裡處理。
    scripted: Arc<Mutex<Vec<ChannelId>>>,
}

impl server::Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.logins.fetch_add(1, Ordering::SeqCst);
        Ok(if (user, password) == ("me", "secret") { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        match tokio::net::TcpStream::connect((host, port as u16)).await {
            Ok(mut socket) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let _ = copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
                });
            },
            Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
        }
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let Ok(listener) = tokio::net::TcpListener::bind((address, *port as u16)).await else {
            return Ok(false);
        };
        *port = listener.local_addr()?.port().into();
        let (handle, address, port) = (session.handle(), address.to_owned(), *port);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let opened = handle
                    .channel_open_forwarded_tcpip(address.clone(), port, "127.0.0.1", 1)
                    .await;
                if let Ok(channel) = opened {
                    let _ = copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
                }
            }
        });
        Ok(true)
    }

    async fn pty_request(
        &mut self,
        _: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(term, "xterm-256color");
        self.sizes.lock().unwrap().push((cols, rows));
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.sizes.lock().unwrap().push((cols, rows));
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(command, b"echo $SHELL");
        session.channel_success(id)?;
        session.data(id, format!("{}\n", self.shell).into_bytes())?;
        session.exit_status_request(id, 0)?;
        session.close(id)
    }

    async fn shell_request(&mut self, id: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        if self.shell == "scripted" {
            self.scripted.lock().unwrap().push(id);
            return session.data(id, b"ready> ".to_vec());
        }
        // 真實的 shell，使用獨立的家目錄，不碰使用者的設定與歷史。
        let (cols, rows) = *self.sizes.lock().unwrap().last().unwrap();
        let size = PtySize { cols: cols as u16, rows: rows as u16, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).unwrap();
        let mut command = CommandBuilder::new(&self.shell);
        command.arg("-i");
        command.env_clear();
        for (k, v) in [("PATH", "/usr/bin:/bin"), ("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")] {
            command.env(k, v);
        }
        command.env("HOME", &self.home);
        command.env("HISTFILE", self.home.join("history"));
        command.env("PS1", "me$ ");
        command.env("BASH_SILENCE_DEPRECATION_WARNING", "1");
        command.cwd(&self.home);
        let mut child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let (mut reader, mut writer) =
            (pair.master.try_clone_reader().unwrap(), pair.master.take_writer().unwrap());
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        self.inputs.lock().unwrap().insert(id, tx);
        thread::spawn(move || {
            for data in rx {
                if writer.write_all(&data).is_err() {
                    break;
                }
            }
        });
        let (handle, runtime) = (session.handle(), tokio::runtime::Handle::current());
        thread::spawn(move || {
            let _master = pair.master;
            let mut buffer = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut buffer) {
                if runtime.block_on(handle.data(id, buffer[..n].to_vec())).is_err() {
                    let _ = child.kill();
                    break;
                }
            }
            let status = child.wait().map_or(1, |s| s.exit_code());
            let _ = runtime.block_on(handle.exit_status_request(id, status));
            let _ = runtime.block_on(handle.close(id));
        });
        Ok(())
    }

    async fn data(&mut self, id: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        if let Some(input) = self.inputs.lock().unwrap().get(&id) {
            let _ = input.send(data.to_vec());
            return Ok(());
        }
        if !self.scripted.lock().unwrap().contains(&id) {
            return Ok(());
        }
        match data {
            b"exit\r" => {
                session.exit_status_request(id, 0)?;
                session.close(id)
            },
            b"drop\r" => Err(russh::Error::Disconnect),
            _ => session.data(id, [b"got:", data].concat()),
        }
    }
}

struct Running {
    address: SocketAddr,
    server: Server,
    fingerprint: String,
    _runtime: tokio::runtime::Runtime,
}

fn temp_home() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tm-ssh-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.server.home);
    }
}

fn start(shell: &str) -> Running {
    static SEED: AtomicU32 = AtomicU32::new(1);
    let seed = [SEED.fetch_add(1, Ordering::Relaxed) as u8; 32];
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    let fingerprint = key.fingerprint(russh::keys::HashAlg::Sha256).to_string();
    let mut config = server::Config::default();
    config.keys = vec![key];
    config.auth_rejection_time = Duration::from_millis(10);
    let config = Arc::new(config);
    let server = Server {
        shell: shell.into(),
        home: temp_home(),
        logins: Default::default(),
        sizes: Default::default(),
        inputs: Default::default(),
        scripted: Default::default(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let template = server.clone();
    runtime.spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let handler = Server { inputs: Default::default(), scripted: Default::default(), ..template.clone() };
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, socket, handler).await {
                    let _ = session.await;
                }
            });
        }
    });
    Running { address, server, fingerprint, _runtime: runtime }
}

impl Running {
    fn hop(&self) -> Hop {
        Hop {
            name: "test".into(),
            host: "127.0.0.1".into(),
            port: self.address.port(),
            user: "me".into(),
            password: Zeroizing::new("secret".into()),
            fingerprint: None,
        }
    }
}

const SIZE: Size = Size { cols: 80, rows: 24 };

struct Client {
    terminal: Arc<Terminal>,
    signals: Signals,
}

fn open(chain: Vec<Hop>, forwards: Vec<Forward>) -> Client {
    let (terminal, signals) = Terminal::new(Options::from(&Settings::default()), SIZE);
    terminal.attach(Box::new(SshBackend::connect(chain, forwards, SIZE).unwrap()), true);
    Client { terminal, signals }
}

fn wait<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        if let Some(value) = check() {
            return value;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("等不到：{what}");
}

impl Client {
    fn screen(&self) -> String {
        let st = self.terminal.lock();
        (st.term.topmost_line().0..=st.term.bottommost_line().0)
            .map(|l| line_text(&st.term, Line(l), 200).trim_end().to_owned() + "\n")
            .collect()
    }

    fn see(&self, text: &str) -> String {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            let screen = self.screen();
            if screen.contains(text) {
                return screen;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("畫面沒有出現 {text:?}：\n{}", self.screen().trim_end());
    }

    fn event(&self) -> EngineEvent {
        wait("事件", || self.signals.events.try_recv().ok())
    }

    fn exit(&self) -> Exit {
        loop {
            if let EngineEvent::Exited(exit) = self.event() {
                return exit;
            }
        }
    }

    fn enter(&self, text: &str) {
        self.terminal.input(text.as_bytes());
        if !text.is_empty() {
            self.see(text);
        }
        self.terminal.input(b"\r");
    }
}

#[test]
fn logs_in_learns_the_fingerprint_and_exits_cleanly() {
    let s = start("scripted");
    let c = open(vec![s.hop()], vec![]);
    let want = BackendEvent::NewHostKey {
        address: format!("127.0.0.1:{}", s.address.port()),
        fingerprint: s.fingerprint.clone(),
    };
    assert_eq!(c.event(), EngineEvent::Backend(want));
    assert_eq!(c.event(), EngineEvent::Backend(BackendEvent::Connected));
    c.see("ready>");
    c.terminal.input(b"hi");
    c.see("got:hi");
    c.terminal.resize(Size { cols: 100, rows: 30 });
    wait("視窗大小", || s.server.sizes.lock().unwrap().contains(&(100, 30)).then_some(()));
    c.terminal.input(b"exit\r");
    assert_eq!(c.exit(), Exit::Clean);
}

#[test]
fn known_fingerprint_connects_silently_and_a_mismatch_is_refused_before_login() {
    let s = start("scripted");
    let known = Hop { fingerprint: Some(s.fingerprint.clone()), ..s.hop() };
    assert_eq!(open(vec![known], vec![]).event(), EngineEvent::Backend(BackendEvent::Connected));
    let logins = s.server.logins.load(Ordering::SeqCst);

    let c = open(vec![Hop { fingerprint: Some("SHA256:old".into()), ..s.hop() }], vec![]);
    assert!(matches!(c.exit(), Exit::Failed { retry: false, .. }));
    let screen = c.screen();
    assert!(screen.contains("指紋與記錄不符") && screen.contains(&s.fingerprint), "{screen}");
    assert_eq!(s.server.logins.load(Ordering::SeqCst), logins);
}

#[test]
fn wrong_password_is_tried_once_and_never_retried() {
    let s = start("scripted");
    let c = open(vec![Hop { password: Zeroizing::new("bad".into()), ..s.hop() }], vec![]);
    assert!(matches!(c.exit(), Exit::Failed { retry: false, .. }));
    assert_eq!(s.server.logins.load(Ordering::SeqCst), 1);
}

#[test]
fn a_dropped_connection_is_lost_and_a_refused_one_is_retryable() {
    let s = start("scripted");
    let c = open(vec![s.hop()], vec![]);
    c.see("ready>");
    c.terminal.input(b"drop\r");
    assert!(matches!(c.exit(), Exit::Lost(_)));

    let free = StdListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let c = open(vec![Hop { port: free, ..s.hop() }], vec![]);
    assert!(matches!(c.exit(), Exit::Failed { retry: true, .. }));
}

#[test]
fn reconnecting_keeps_the_previous_screen() {
    let s = start("scripted");
    let c = open(vec![s.hop()], vec![]);
    c.see("ready>");
    c.terminal.input(b"first");
    c.see("got:first");
    c.terminal.input(b"drop\r");
    c.exit();
    c.terminal.attach(Box::new(SshBackend::connect(vec![s.hop()], vec![], SIZE).unwrap()), true);
    wait("重連", || (c.event() == EngineEvent::Backend(BackendEvent::Connected)).then_some(()));
    c.terminal.input(b"second");
    assert!(c.see("got:second").contains("got:first"));
}

#[test]
fn jump_hosts_check_every_fingerprint() {
    let (a, b, target) = (start("scripted"), start("scripted"), start("scripted"));
    let c = open(vec![a.hop(), b.hop(), target.hop()], vec![]);
    c.see("ready>");
    let mut learned = 0;
    while let Ok(event) = c.signals.events.try_recv() {
        learned += matches!(event, EngineEvent::Backend(BackendEvent::NewHostKey { .. })) as u32;
    }
    assert_eq!(learned, 3);

    let bad = Hop { fingerprint: Some("SHA256:x".into()), ..b.hop() };
    let before = target.server.logins.load(Ordering::SeqCst);
    let c = open(vec![a.hop(), bad, target.hop()], vec![]);
    assert!(matches!(c.exit(), Exit::Failed { retry: false, .. }));
    assert_eq!(target.server.logins.load(Ordering::SeqCst), before);
}

fn echo_service() -> u16 {
    let listener = StdListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let mut reader = socket.try_clone().unwrap();
            let mut writer = socket;
            thread::spawn(move || {
                let _ = std::io::copy(&mut reader, &mut writer);
                let _ = writer.shutdown(Shutdown::Write);
            });
        }
    });
    port
}

fn round_trip(port: u16) -> String {
    let mut socket = StdStream::connect(("127.0.0.1", port)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    socket.write_all(b"ping").unwrap();
    socket.shutdown(Shutdown::Write).unwrap();
    let mut text = String::new();
    socket.read_to_string(&mut text).unwrap();
    text
}

#[test]
fn local_and_remote_forwards_carry_data_and_failures_do_not_block_login() {
    let s = start("scripted");
    let target_port = echo_service();
    let taken = StdListener::bind("127.0.0.1:0").unwrap();
    let free = StdListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let fw = |kind, port| Forward {
        kind,
        port,
        target: "127.0.0.1".into(),
        target_port,
        ..Default::default()
    };
    let c = open(
        vec![s.hop()],
        vec![
            fw(ForwardKind::Local, taken.local_addr().unwrap().port()),
            fw(ForwardKind::Local, free),
            fw(ForwardKind::Remote, 0),
        ],
    );
    let screen = c.see("ready>");
    assert!(screen.contains("埠轉發失敗：-L"), "{screen}");
    assert_eq!(round_trip(free), "ping");
    // 由伺服器指定的監聽埠也能使用。
    let assigned = screen.split("實際監聽埠 ").nth(1).unwrap().split('）').next().unwrap();
    assert_eq!(round_trip(assigned.parse().unwrap()), "ping");
}

/// 以真實 shell 驗證 integration、變色、失敗標記與 `cat` 著色。
fn real_shell(shell: &str) -> (Running, Client) {
    let s = start(shell);
    // macOS 的 /etc/zshrc 會改掉提示字元，由使用者設定檔改回來。
    std::fs::write(s.server.home.join(".zshrc"), "PS1='me$ '\n").unwrap();
    std::fs::write(s.server.home.join("a b.json"), "{\"key\": [1, true]}\n").unwrap();
    let c = open(vec![s.hop()], vec![]);
    wait("shell integration", || c.terminal.lock().is_integrated().then_some(()));
    c.see("me$");
    let screen = c.screen();
    assert!(!screen.contains("__tm_"), "設定指令不應出現：\n{screen}");
    assert_eq!(screen.matches("me$").count(), 1, "{screen}");

    c.enter("ls /nope-xyz");
    c.see("No such file");
    c.enter("echo ok-$((20+2))");
    c.see("ok-22");
    wait("失敗標記", || {
        let st = c.terminal.lock();
        let marked: Vec<String> = (0..24)
            .filter(|l| st.term.grid()[Line(*l)][Column(0)].flags.contains(Flags::COMMAND_FAILED))
            .map(|l| line_text(&st.term, Line(l), 80).trim_end().to_owned())
            .collect();
        (marked == ["me$ ls /nope-xyz"]).then_some(())
    });

    c.enter("cat 'a b.json'");
    let screen = c.see("{\"key\": [1, true]}");
    assert!(!screen.contains("base64") && !screen.contains("eyJ"), "{screen}");
    {
        let st = c.terminal.lock();
        let line = (0..24).find(|l| line_text(&st.term, Line(*l), 80).starts_with('{')).unwrap();
        let fg = st.term.grid()[Line(line)][Column(2)].fg;
        assert!(matches!(fg, alacritty_terminal::vte::ansi::Color::Spec(_)));
        assert!(color_class(fg).is_none());
    }
    c.enter("cat missing.txt");
    c.see("missing.txt: No such file");
    (s, c)
}

#[test]
fn bash_integration_end_to_end() {
    let (_s, c) = real_shell("/bin/bash");
    c.enter("history");
    let screen = c.see("history\n");
    let screen = if screen.contains("  echo ok") { screen } else { c.see("  echo ok") };
    assert!(!screen.contains("__tm_"), "歷史不應留下設定指令：\n{screen}");
    assert!(screen.contains("cat 'a b.json'"));
    c.enter("exit");
    assert_eq!(c.exit(), Exit::Clean);
}

#[cfg(target_os = "macos")]
#[test]
fn zsh_integration_end_to_end() {
    real_shell("/bin/zsh");
}


/// 供手動檢查介面：啟動測試伺服器並印出埠，30 秒後結束（帳號 me、密碼 secret）。
#[test]
#[ignore = "手動檢查介面時才執行"]
fn serve_for_manual_check() {
    let server = start("/bin/bash");
    println!("PORT {}", server.address.port());
    std::io::stdout().flush().unwrap();
    thread::sleep(Duration::from_secs(30));
}
