//! 自動重連的時機。

use std::time::{Duration, Instant};

use crate::backend::Exit;

const DELAYS: [u64; 5] = [1, 2, 5, 10, 30];
/// 連線維持這麼久才算穩定，之後斷線會從頭計算重試次數。
const STABLE: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
pub struct Reconnect {
    connected_at: Option<Instant>,
    ever_connected: bool,
    attempts: usize,
}

impl Reconnect {
    pub fn connected(&mut self) {
        self.ever_connected = true;
        self.connected_at = Some(Instant::now());
    }

    /// 目前是第幾次重連；0 表示第一次連線。
    pub fn attempt(&self) -> usize {
        self.attempts
    }

    /// 手動重連重新取得完整的重試次數。
    pub fn restart(&mut self) {
        self.attempts = 0;
    }

    /// 開始一次重連，回傳這是第幾次。
    pub fn begin(&mut self) -> usize {
        self.attempts += 1;
        self.attempts
    }

    /// 連線結束後，多久之後要自動重連。
    pub fn after_exit(&mut self, exit: &Exit, enabled: bool) -> Option<Duration> {
        let stable = self.connected_at.take().is_some_and(|at| at.elapsed() >= STABLE);
        if stable {
            self.attempts = 0;
        }
        let retry = match exit {
            Exit::Clean => false,
            Exit::Lost(_) => true,
            Exit::Failed { retry, .. } => *retry,
        };
        if !(retry && enabled && self.ever_connected) {
            return None;
        }
        DELAYS.get(self.attempts).map(|s| Duration::from_secs(*s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost() -> Exit {
        Exit::Lost(String::new())
    }
    fn failed(retry: bool) -> Exit {
        Exit::Failed { why: String::new(), retry }
    }

    #[test]
    fn retries_with_growing_delays_then_stops() {
        let mut r = Reconnect::default();
        r.connected();
        let mut delays = Vec::new();
        let mut exit = lost();
        while let Some(d) = r.after_exit(&exit, true) {
            delays.push(d.as_secs());
            r.begin();
            exit = failed(true);
        }
        assert_eq!(delays, DELAYS);
        r.restart();
        assert!(r.after_exit(&failed(true), true).is_some());
    }

    #[test]
    fn never_retries_when_it_should_not() {
        assert_eq!(Reconnect::default().after_exit(&failed(true), true), None);
        let after = |exit: Exit, enabled| {
            let mut r = Reconnect::default();
            r.connected();
            r.after_exit(&exit, enabled)
        };
        assert_eq!(after(Exit::Clean, true), None);
        assert_eq!(after(failed(false), true), None);
        assert_eq!(after(lost(), false), None);
        assert!(after(lost(), true).is_some());
    }

    #[test]
    fn unstable_connections_do_not_reset_the_count() {
        let mut r = Reconnect::default();
        r.connected();
        r.after_exit(&lost(), true);
        r.begin();
        r.connected();
        assert_eq!(r.after_exit(&lost(), true), Some(Duration::from_secs(2)));
    }
}
