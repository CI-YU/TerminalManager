//! 主題：終端機 16 色、指令變色與介面顏色。

use alacritty_terminal::vte::ansi::{Color, NamedColor};

use crate::{
    settings::ThemeName,
    shell::{lexer::Class, tracker::color_class},
};

pub struct TermTheme {
    pub dark: bool,
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    pub ansi: [u32; 16],
    /// 依 [`Class`] 的順序。
    pub classes: [u32; 9],
    pub error: u32,
    // 介面顏色。
    pub surface: u32,
    pub sidebar: u32,
    pub border: u32,
    pub muted: u32,
    pub hover: u32,
    pub accent: u32,
}

static DARK_PLUS: TermTheme = TermTheme {
    dark: true,
    background: 0x1e1e1e,
    foreground: 0xd4d4d4,
    cursor: 0xd4d4d4,
    selection: 0x264f78,
    ansi: [
        0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x767676,
        0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
    ],
    classes: [
        0xdcdcaa, 0x4ec9b0, 0x9cdcfe, 0x4fc1ff, 0xd7ba7d, 0xce9178, 0x6a9955, 0xc586c0, 0xa0a0a0,
    ],
    error: 0xf14c4c,
    surface: 0x252526,
    sidebar: 0x212122,
    border: 0x3a3a3c,
    muted: 0xa0a0a0,
    hover: 0x2f3032,
    accent: 0x3794ff,
};

static LIGHT_PLUS: TermTheme = TermTheme {
    dark: false,
    background: 0xffffff,
    foreground: 0x1f1f1f,
    cursor: 0x1f1f1f,
    selection: 0xadd6ff,
    ansi: [
        0x000000, 0xcd3131, 0x107c10, 0x7a6400, 0x0451a5, 0xbc05bc, 0x0a7391, 0x555555, 0x666666,
        0xcd3131, 0x0f7b0f, 0x795e00, 0x0451a5, 0xbc05bc, 0x0a7391, 0x3b3b3b,
    ],
    classes: [
        0x795e26, 0x1b7089, 0x0451a5, 0x0070c1, 0x7a5200, 0xa31515, 0x008000, 0xaf00db, 0x5f5f5f,
    ],
    error: 0xcd3131,
    surface: 0xf8f8f8,
    sidebar: 0xf3f3f3,
    border: 0xd4d4d4,
    muted: 0x5f5f5f,
    hover: 0xe8e8e8,
    accent: 0x005fb8,
};

static SOLARIZED_DARK: TermTheme = TermTheme {
    dark: true,
    background: 0x002b36,
    foreground: 0x9fb0b2,
    cursor: 0x9fb0b2,
    selection: 0x0d5061,
    ansi: [
        0x073642, 0xe0504d, 0x859900, 0xb58900, 0x268bd2, 0xdf5a96, 0x2aa198, 0xeee8d5, 0x6c8a92,
        0xe5713f, 0x9db322, 0xcfa21c, 0x5aa9e0, 0x8b8fd9, 0x4fbdb4, 0xfdf6e3,
    ],
    classes: [
        0xcfa21c, 0x2aa198, 0x5aa9e0, 0x4fbdb4, 0xc9a86a, 0x9db322, 0x6c8a92, 0xe5713f, 0x8fa3a6,
    ],
    error: 0xe0504d,
    surface: 0x073642,
    sidebar: 0x04303c,
    border: 0x17505e,
    muted: 0x8fa3a6,
    hover: 0x0e4351,
    accent: 0x3b9be0,
};

impl TermTheme {
    pub fn get(name: ThemeName) -> &'static Self {
        match name {
            ThemeName::DarkPlus => &DARK_PLUS,
            ThemeName::LightPlus => &LIGHT_PLUS,
            ThemeName::SolarizedDark => &SOLARIZED_DARK,
        }
    }

    pub fn class(&self, class: Class) -> u32 {
        self.classes[class as usize]
    }

    /// 256 色與前景、背景、游標的編號（與終端核心一致）。
    pub fn indexed(&self, index: usize) -> u32 {
        match index {
            0..=15 => self.ansi[index],
            16..=231 => {
                let i = index as u32 - 16;
                let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
                level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)
            },
            232..=255 => (8 + (index as u32 - 232) * 10) * 0x010101,
            i if i == NamedColor::Background as usize => self.background,
            i if i == NamedColor::Cursor as usize => self.cursor,
            i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
                self.ansi[i - NamedColor::DimBlack as usize]
            },
            _ => self.foreground,
        }
    }

    pub fn color(&self, color: Color, bold: bool) -> u32 {
        if let Some(class) = color_class(color) {
            return self.class(class);
        }
        match color {
            // 粗體的基本 8 色以亮色顯示。
            Color::Named(c) if bold && (c as usize) < 8 => self.ansi[c as usize + 8],
            Color::Named(c) => self.indexed(c as usize),
            Color::Indexed(i) if bold && i < 8 => self.ansi[i as usize + 8],
            Color::Indexed(i) => self.indexed(i as usize),
            Color::Spec(c) => u32::from_be_bytes([0, c.r, c.g, c.b]),
        }
    }
}

fn luminance(c: u32) -> f64 {
    let channel = |shift: u32| {
        let v = f64::from(c >> shift & 0xff) / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG 對比度。
pub fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_readable_in_every_theme() {
        for name in ThemeName::ALL {
            let t = TermTheme::get(name);
            for bg in [t.background, t.surface, t.sidebar] {
                assert!(contrast(t.foreground, bg) >= 4.5, "{name:?} fg");
                assert!(contrast(t.muted, bg) >= 4.5, "{name:?} muted {}", contrast(t.muted, bg));
            }
            for (i, c) in t.classes.iter().enumerate() {
                let min = if i == Class::Comment as usize { 3.5 } else { 4.5 };
                let got = contrast(*c, t.background);
                assert!(got >= min, "{name:?} {:?} {got}", Class::ALL[i]);
            }
        }
    }

    #[test]
    fn indexed_colours() {
        let t = TermTheme::get(ThemeName::DarkPlus);
        assert_eq!(t.indexed(196), 0xff0000);
        assert_eq!(t.indexed(255), 0xeeeeee);
        assert_eq!(t.color(Color::Named(NamedColor::Red), true), 0xf14c4c);
    }
}
