//! 介面設定（`settings.json`）。缺少欄位或檔案損壞時使用預設值。

use std::{fs, path::Path};

use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};

use crate::paths::write_atomic;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeName {
    #[default]
    DarkPlus,
    LightPlus,
    SolarizedDark,
}

impl ThemeName {
    pub const ALL: [Self; 3] = [Self::DarkPlus, Self::LightPlus, Self::SolarizedDark];

    pub fn label(self) -> &'static str {
        match self {
            Self::DarkPlus => "VS Code Dark+",
            Self::LightPlus => "VS Code Light+",
            Self::SolarizedDark => "Solarized Dark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UrlAction {
    #[default]
    Ask,
    Open,
    Disabled,
}

impl UrlAction {
    pub const ALL: [Self; 3] = [Self::Ask, Self::Open, Self::Disabled];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "詢問後開啟",
            Self::Open => "直接開啟",
            Self::Disabled => "停用",
        }
    }
}

pub const FONT_SIZE: (f32, f32) = (8.0, 32.0);
pub const UI_SCALE: (f32, f32) = (80.0, 150.0);
pub const MAX_SCROLLBACK: usize = 100_000;

/// 單一欄位無法解析時只有該欄位回到預設值。
fn lenient<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).ok())
}

macro_rules! settings {
    ($($name:ident: $ty:ty = $default:expr),* $(,)?) => {
        #[derive(Clone, Debug, PartialEq, Serialize)]
        pub struct Settings { $(pub $name: $ty),* }

        impl Default for Settings {
            fn default() -> Self { Self { $($name: $default),* } }
        }

        #[derive(Deserialize)]
        struct Raw { $(#[serde(default, deserialize_with = "lenient")] $name: Option<$ty>),* }

        impl From<Raw> for Settings {
            fn from(raw: Raw) -> Self {
                Self { $($name: raw.$name.unwrap_or_else(|| $default)),* }.clamped()
            }
        }
    };
}

settings! {
    theme: ThemeName = ThemeName::default(),
    font_size: f32 = 14.0,
    fonts: Vec<String> = vec!["Consolas".into()],
    ui_scale: f32 = 100.0,
    copy_on_select: bool = true,
    url_action: UrlAction = UrlAction::default(),
    shell_integration: bool = true,
    command_colors: bool = true,
    mark_failures: bool = true,
    auto_reconnect: bool = true,
    scrollback: usize = 3000,
    sidebar_collapsed: bool = false,
}

impl Settings {
    pub fn clamped(mut self) -> Self {
        self.font_size = self.font_size.clamp(FONT_SIZE.0, FONT_SIZE.1);
        self.ui_scale = self.ui_scale.clamp(UI_SCALE.0, UI_SCALE.1);
        self.scrollback = self.scrollback.min(MAX_SCROLLBACK);
        self.fonts.retain(|f| !f.trim().is_empty());
        if self.fonts.is_empty() {
            self.fonts = Self::default().fonts;
        }
        self
    }

    pub fn load(dir: &Path) -> Self {
        fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Raw>(&bytes).ok())
            .map(Self::from)
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        write_atomic(&dir.join("settings.json"), &serde_json::to_vec_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Settings {
        serde_json::from_str::<Raw>(text).map(Settings::from).unwrap_or_default()
    }

    #[test]
    fn missing_or_invalid_fields_use_defaults() {
        assert_eq!(parse("{}"), Settings::default());
        assert_eq!(parse("not json"), Settings::default());
        let s = parse(r#"{"theme":"nope","font_size":20,"auto_reconnect":"x"}"#);
        assert_eq!(s.theme, ThemeName::DarkPlus);
        assert_eq!(s.font_size, 20.0);
        assert!(s.auto_reconnect);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let s = parse(r#"{"font_size":99,"ui_scale":10,"scrollback":9999999,"fonts":[" "]}"#);
        assert_eq!((s.font_size, s.ui_scale, s.scrollback), (32.0, 80.0, 100_000));
        assert_eq!(s.fonts, ["Consolas"]);
    }

    #[test]
    fn round_trips() {
        let s = Settings { theme: ThemeName::SolarizedDark, scrollback: 0, ..Default::default() };
        assert_eq!(parse(&serde_json::to_string(&s).unwrap()), s);
    }
}
