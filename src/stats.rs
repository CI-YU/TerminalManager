//! `TM_STATS`：每半秒輸出解析量、畫面數與最長畫面間隔。

use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use crate::engine::PARSED_BYTES;

struct Frames {
    count: u32,
    last: Option<Instant>,
    longest: Duration,
}

static FRAMES: Mutex<Option<Frames>> = Mutex::new(None);

pub fn start() {
    if std::env::var_os("TM_STATS").is_none() {
        return;
    }
    *FRAMES.lock().unwrap() = Some(Frames { count: 0, last: None, longest: Duration::ZERO });
    thread::spawn(|| {
        loop {
            thread::sleep(Duration::from_millis(500));
            let bytes = PARSED_BYTES.swap(0, std::sync::atomic::Ordering::Relaxed);
            if let Some(f) = &mut *FRAMES.lock().unwrap() {
                eprintln!(
                    "[stats] parsed={:.1} KB frames={} longest_gap={} ms",
                    bytes as f64 / 1024.0,
                    f.count,
                    f.longest.as_millis()
                );
                (f.count, f.longest) = (0, Duration::ZERO);
            }
        }
    });
}

pub fn frame() {
    if let Some(f) = &mut *FRAMES.lock().unwrap() {
        let now = Instant::now();
        f.count += 1;
        if let Some(last) = f.last.replace(now) {
            f.longest = f.longest.max(now - last);
        }
    }
}
