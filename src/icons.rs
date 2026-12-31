//! 內嵌的圖示字型（Symbols Nerd Font Mono 3.5.1，MIT），以及 Powerline 分隔符號。

use gpui_kit::{App, Bounds, Font, Path, PathBuilder, Pixels, point, px};

/// 字型的家族名稱。
pub const FAMILY: &str = "Symbols Nerd Font Mono";

static DATA: &[u8] = include_bytes!("../assets/fonts/SymbolsNerdFontMono-Regular.ttf");

/// 讓整個程式可以使用內嵌字型。要在讀取字型清單前呼叫。
pub fn install(cx: &App) {
    if let Err(e) = register(cx) {
        log::warn!("無法載入內嵌的圖示字型：{e:#}");
    }
}

/// gpui 在 Windows 可以直接用內嵌字型畫字，但備援字型只查系統字型，
/// 所以圖示字元要用 [`font`] 指定字型。
#[cfg(not(target_os = "macos"))]
fn register(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![DATA.into()])
}

/// gpui 在 macOS 不接受沒有字母 m 的字型，所以向系統註冊，再由備援字型找到。
/// 只在這個行程內有效，不會安裝到系統。
#[cfg(target_os = "macos")]
fn register(_: &App) -> anyhow::Result<()> {
    use core_graphics::{
        data_provider::CGDataProvider,
        font::{CGFont, CGFontRef},
    };
    use std::{ffi::c_void, ptr, sync::Arc};

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterGraphicsFont(font: *const c_void, error: *mut *const c_void) -> bool;
    }

    let font_ref = CGFont::from_data_provider(CGDataProvider::from_buffer(Arc::new(DATA)))
        .map_err(|()| anyhow::anyhow!("字型資料無法解析"))?;
    let font: *const CGFontRef = &*font_ref;
    // SAFETY: font_ref 在呼叫期間有效，error 允許為 null。
    let registered = unsafe { CTFontManagerRegisterGraphicsFont(font.cast(), ptr::null_mut()) };
    anyhow::ensure!(registered, "系統拒絕註冊，可能已安裝同名字型");
    Ok(())
}

/// 主字型本身是否已含 Nerd Font 圖示；是的話就用它自己的圖示。
pub fn is_patched(family: &str) -> bool {
    let name = family.trim().to_lowercase();
    name.contains("nerd font") || [" nf", " nfm", " nfp"].iter().any(|s| name.ends_with(s))
}

/// 是否為圖示字元：私人使用區與電源符號。
pub fn is_icon(c: char) -> bool {
    matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{f1af0}' | '\u{23fb}'..='\u{23fe}' | '\u{2b58}')
}

/// 畫圖示字元用的字型；字型沒有的字元仍依主字型的順序補上。
pub fn font(main: &Font) -> Font {
    #[cfg(target_os = "macos")]
    return main.clone();
    #[cfg(not(target_os = "macos"))]
    Font { family: FAMILY.into(), ..main.clone() }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Arrow,
    Round,
    /// 直角在下方的斜角。
    Lower,
    /// 直角在上方的斜角。
    Upper,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Separator {
    shape: Shape,
    thin: bool,
    left: bool,
}

/// Powerline 的箭頭、半圓與斜角。必須填滿整格才能和底色相接，所以不用字型畫。
pub fn separator(c: char) -> Option<Separator> {
    let index = u32::from(c).checked_sub(0xe0b0).filter(|i| *i < 16)?;
    let shape = [Shape::Arrow, Shape::Round, Shape::Lower, Shape::Upper][index as usize / 4];
    Some(Separator { shape, thin: index & 1 != 0, left: index & 2 != 0 })
}

impl Separator {
    pub fn path(self, cell: Bounds<Pixels>) -> Option<Path> {
        // 細線往內縮，避免超出格子。
        let inset = if self.thin { px(0.5) } else { px(0.0) };
        let width = cell.size.width - inset;
        let height = cell.size.height;
        let at = |x: f32, y: f32| {
            let x = if self.left { cell.right() - width * x } else { cell.left() + width * x };
            point(x, cell.top() + height * y)
        };
        let mut path = if self.thin { PathBuilder::stroke(px(1.0)) } else { PathBuilder::fill() };
        match self.shape {
            Shape::Arrow => {
                path.move_to(at(0.0, 0.0));
                path.line_to(at(1.0, 0.5));
                path.line_to(at(0.0, 1.0));
            },
            Shape::Round => {
                // 以兩段貝茲曲線近似半橢圓。
                const K: f32 = 0.5523;
                path.move_to(at(0.0, 0.0));
                path.cubic_bezier_to(at(1.0, 0.5), at(K, 0.0), at(1.0, 0.5 - K / 2.0));
                path.cubic_bezier_to(at(0.0, 1.0), at(1.0, 0.5 + K / 2.0), at(K, 1.0));
            },
            Shape::Lower | Shape::Upper => {
                let (start, end, corner) =
                    if self.shape == Shape::Lower { (0.0, 1.0, 1.0) } else { (1.0, 0.0, 0.0) };
                path.move_to(at(0.0, start));
                path.line_to(at(1.0, end));
                if !self.thin {
                    path.line_to(at(0.0, corner));
                }
            },
        }
        if !self.thin {
            path.close();
        }
        path.build().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_symbols_count_as_icons() {
        for c in ['\u{e0b0}', '\u{f07b}', '\u{f0001}', '\u{23fb}'] {
            assert!(is_icon(c), "{c:?}");
        }
        for c in ['a', '中', '⚡', '❯', '─', '😀'] {
            assert!(!is_icon(c), "{c:?}");
        }
    }

    #[test]
    fn patched_fonts_keep_their_own_icons() {
        for name in ["CaskaydiaCove Nerd Font Mono", "MesloLGS NF", "JetBrainsMono NFM "] {
            assert!(is_patched(name), "{name}");
        }
        for name in ["Consolas", "Menlo", "Microsoft JhengHei"] {
            assert!(!is_patched(name), "{name}");
        }
    }

    #[test]
    fn separators_follow_the_powerline_order() {
        let sep = |shape, thin, left| Some(Separator { shape, thin, left });
        assert_eq!(separator('\u{e0b0}'), sep(Shape::Arrow, false, false));
        assert_eq!(separator('\u{e0b3}'), sep(Shape::Arrow, true, true));
        assert_eq!(separator('\u{e0b4}'), sep(Shape::Round, false, false));
        assert_eq!(separator('\u{e0b6}'), sep(Shape::Round, false, true));
        assert_eq!(separator('\u{e0ba}'), sep(Shape::Lower, false, true));
        assert_eq!(separator('\u{e0bd}'), sep(Shape::Upper, true, false));
        assert_eq!(separator('\u{e0c0}'), None);
        assert_eq!(separator('\u{e0af}'), None);
    }
}
