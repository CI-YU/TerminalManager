//! 視窗、對話框與終端畫面共用的狀態：資料、設定、字型與介面主題。

use std::{collections::HashSet, path::PathBuf};

use gpui_kit::{
    component::{Theme, ThemeMode},
    *,
};

use crate::{
    icons, paths,
    settings::Settings,
    store::Store,
    theme::{TermTheme, contrast},
};

#[cfg(target_os = "macos")]
const FALLBACK_FONTS: [&str; 3] = ["Menlo", "PingFang TC", "Heiti TC"];
#[cfg(not(target_os = "macos"))]
const FALLBACK_FONTS: [&str; 3] = ["Consolas", "Microsoft JhengHei", "Segoe UI Symbol"];

pub struct Shared {
    pub dir: PathBuf,
    pub store: Store,
    pub settings: Settings,
    installed: HashSet<String>,
}

pub fn rgb_hsla(color: u32) -> Hsla {
    rgb(color).into()
}

impl Shared {
    pub fn load(cx: &App) -> Self {
        let dir = paths::config_dir();
        let store = Store::load(&dir);
        let settings = Settings::load(&dir);
        let names = cx.text_system().all_font_names();
        let installed = names.iter().map(|n| n.to_lowercase()).collect();
        Self { dir, store, settings, installed }
    }

    pub fn theme(&self) -> &'static TermTheme {
        TermTheme::get(self.settings.theme)
    }

    pub fn save_settings(&self) -> anyhow::Result<()> {
        self.settings.save(&self.dir)
    }

    pub fn is_installed(&self, font: &str) -> bool {
        self.installed.contains(&font.trim().to_lowercase())
    }

    /// 第一個已安裝的字型，其餘依序補缺字。
    pub fn terminal_font(&self) -> Font {
        let mut fonts: Vec<String> = self
            .settings
            .fonts
            .iter()
            .map(String::as_str)
            .chain(FALLBACK_FONTS)
            .map(|f| f.trim().to_owned())
            .filter(|f| self.is_installed(f))
            .collect();
        // 主字型沒有的圖示字元，由內嵌字型補上。
        fonts.insert(fonts.len().min(1), icons::FAMILY.into());
        let family = if fonts.len() == 1 { FALLBACK_FONTS[0].into() } else { fonts.remove(0) };
        Font {
            family: family.into(),
            features: FontFeatures::disable_ligatures(),
            fallbacks: Some(FontFallbacks::from_fonts(fonts)),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        }
    }
}

/// 在底色上較清楚的文字顏色。
fn text_on(background: u32) -> u32 {
    if contrast(background, 0xffffff) >= 4.5 { 0xffffff } else { 0x101010 }
}

/// 把終端機主題套用到介面元件。
pub fn apply_theme(settings: &Settings, window: &mut Window, cx: &mut App) {
    let t = TermTheme::get(settings.theme);
    let mode = if t.dark { ThemeMode::Dark } else { ThemeMode::Light };
    if cx.global::<Theme>().mode != mode {
        Theme::change(mode, None, cx);
    }
    let size = px(16.0 * settings.ui_scale / 100.0);
    let danger = if t.dark { 0xc93c37 } else { 0xb42318 };
    Theme::update(cx, |theme| {
        theme.font_size = size;
        theme.radius = px(4.0);
        theme.radius_lg = px(8.0);
        // 右上角會蓋住搜尋列與「立即重新連線」。
        theme.notification.placement = Anchor::BottomRight;
        let c = |v: u32| rgb_hsla(v);
        let colors = &mut theme.colors;
        let accent_text = c(text_on(t.accent));

        for (slot, value) in [
            (&mut colors.background, t.surface),
            (&mut colors.foreground, t.foreground),
            (&mut colors.popover, t.surface),
            (&mut colors.popover_foreground, t.foreground),
            (&mut colors.border, t.border),
            (&mut colors.input, t.border),
            (&mut colors.muted, t.hover),
            (&mut colors.muted_foreground, t.muted),
            (&mut colors.accent, t.hover),
            (&mut colors.accent_foreground, t.foreground),
            (&mut colors.secondary, t.hover),
            (&mut colors.secondary_hover, t.border),
            (&mut colors.secondary_active, t.border),
            (&mut colors.secondary_foreground, t.foreground),
            (&mut colors.button, t.hover),
            (&mut colors.button_hover, t.border),
            (&mut colors.button_active, t.border),
            (&mut colors.button_foreground, t.foreground),
            (&mut colors.primary, t.accent),
            (&mut colors.primary_hover, t.accent),
            (&mut colors.primary_active, t.accent),
            (&mut colors.button_primary, t.accent),
            (&mut colors.button_primary_hover, t.accent),
            (&mut colors.button_primary_active, t.accent),
            (&mut colors.ring, t.accent),
            (&mut colors.caret, t.foreground),
            (&mut colors.link, t.accent),
            (&mut colors.selection, t.selection),
            (&mut colors.slider_bar, t.accent),
            (&mut colors.slider_thumb, t.foreground),
            (&mut colors.switch, t.border),
            (&mut colors.switch_thumb, 0xffffff),
            (&mut colors.danger, danger),
            (&mut colors.danger_hover, danger),
            (&mut colors.danger_active, danger),
            (&mut colors.danger_foreground, 0xffffff),
            (&mut colors.button_danger, danger),
            (&mut colors.button_danger_hover, danger),
            (&mut colors.button_danger_active, danger),
            (&mut colors.button_danger_foreground, 0xffffff),
            (&mut colors.list, t.surface),
            (&mut colors.list_hover, t.hover),
            (&mut colors.title_bar, t.sidebar),
            (&mut colors.title_bar_border, t.border),
            (&mut colors.sidebar, t.sidebar),
            (&mut colors.sidebar_foreground, t.foreground),
            (&mut colors.sidebar_border, t.border),
        ] {
            *slot = c(value);
        }
        colors.primary_foreground = accent_text;
        colors.button_primary_foreground = accent_text;
        colors.scrollbar = c(t.surface).opacity(0.0);
        colors.scrollbar_thumb = c(t.muted).opacity(0.45);
        colors.scrollbar_thumb_hover = c(t.muted).opacity(0.7);
    });
    window.set_rem_size(size);
}
