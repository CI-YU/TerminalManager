//! 詢問密碼時關閉輸入法，避免密碼被組成中文。只有 Windows 需要處理。

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::Window;

static DISABLED: AtomicBool = AtomicBool::new(false);

/// 目前輸入的內容是否為密碼。
pub fn set_password_input(window: &Window, is_password: bool) {
    if DISABLED.swap(is_password, Ordering::Relaxed) != is_password {
        log(|| format!("password_input={is_password}"));
        platform::set_enabled(window, !is_password);
    }
}

/// `TM_IME_LOG`：輸出輸入法事件。
pub fn log(message: impl FnOnce() -> String) {
    static ENABLED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("TM_IME_LOG").is_some());
    if *ENABLED {
        eprintln!("[ime] {}", message());
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use gpui_kit::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const IACE_DEFAULT: u32 = 0x10;

    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmAssociateContextEx(hwnd: *mut c_void, himc: *mut c_void, flags: u32) -> i32;
    }

    pub fn set_enabled(window: &Window, enabled: bool) {
        let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        let flags = if enabled { IACE_DEFAULT } else { 0 };
        // SAFETY: hwnd 來自目前仍開啟的視窗，且在建立它的 UI 執行緒上呼叫。
        // 輸入法內容傳空值：旗標為 0 時解除關聯，IACE_DEFAULT 時還原。
        unsafe {
            ImmAssociateContextEx(handle.hwnd.get() as *mut c_void, std::ptr::null_mut(), flags);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn set_enabled(_: &gpui_kit::Window, _: bool) {}
}
