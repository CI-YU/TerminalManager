//! 本機與 SSH 共用的後端介面。

use std::sync::{
    Arc, Mutex, OnceLock,
    mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
};

use crate::shell::integration::ShellKind;

/// 每則最多約 64 KB，佇列滿了就讓來源等待。
const QUEUE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

/// 連線或 shell 結束的原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// 正常登出或 shell 結束。
    Clean,
    /// 曾經連上，之後斷線。只有這種情況會自動重連。
    Lost(String),
    /// 沒有連上。`retry` 為 `false` 表示密碼被拒、指紋不符等不該重試的原因。
    Failed { why: String, retry: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    Connected,
    /// 第一次連線時記住的主機指紋。
    NewHostKey { address: String, fingerprint: String },
}

/// 讀取端。輸出佇列關閉後，`exit` 會有結束原因。
pub struct Output {
    pub data: Receiver<Vec<u8>>,
    pub events: Receiver<BackendEvent>,
    pub exit: Arc<Mutex<Option<Exit>>>,
    /// 遠端登入 shell 的種類，偵測到之後才有值。
    pub shell: Arc<OnceLock<ShellKind>>,
}

pub trait TerminalBackend: Send {
    /// 取出讀取端，只能呼叫一次。
    fn take_output(&mut self) -> Option<Output>;
    fn write(&self, data: &[u8]);
    fn resize(&self, size: Size);
}

/// 後端寫入端，與 [`Output`] 成對。
#[derive(Clone)]
pub struct Producer {
    pub data: SyncSender<Vec<u8>>,
    pub events: std::sync::mpsc::Sender<BackendEvent>,
    pub exit: Arc<Mutex<Option<Exit>>>,
    pub shell: Arc<OnceLock<ShellKind>>,
}

pub fn output_pair() -> (Producer, Output) {
    let (data_tx, data) = sync_channel(QUEUE);
    let (events_tx, events) = std::sync::mpsc::channel();
    let exit = Arc::new(Mutex::new(None));
    let shell = Arc::new(OnceLock::new());
    (
        Producer { data: data_tx, events: events_tx, exit: exit.clone(), shell: shell.clone() },
        Output { data, events, exit, shell },
    )
}

impl Producer {
    pub fn finish(&self, exit: Exit) {
        self.exit.lock().unwrap().get_or_insert(exit);
    }

    /// 在非同步環境送出資料，佇列滿時讓出執行權。接收端消失時回傳 `false`。
    pub async fn send(&self, mut data: Vec<u8>) -> bool {
        loop {
            match self.data.try_send(data) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(back)) => {
                    data = back;
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                },
            }
        }
    }
}
