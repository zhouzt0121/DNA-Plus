//! Persistent user settings for dna-desktop.
//!
//! Stored as a small TOML file at
//! `<platform config dir>/dna-plus/settings.toml`
//! (via the `dirs` crate: `~/.config/dna-plus/` on Linux,
//! `%APPDATA%\dna-plus\` on Windows, `~/Library/Application Support/`
//! on macOS). Parsing/writing is hand-rolled for the three known
//! keys so no extra serde/toml dependency is needed.

use std::path::{Path, PathBuf};

/// UI theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    /// Follow the operating system / desktop environment.
    Follow,
    Light,
    Dark,
}

impl Theme {
    pub fn as_str(&self) -> &'static str {
        match self {
            Theme::Follow => "follow",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Theme::Dark,
            "light" => Theme::Light,
            _ => Theme::Follow,
        }
    }

    /// Index used by the Slint `theme-mode` property: 0/1/2.
    pub fn index(&self) -> i32 {
        match self {
            Theme::Follow => 0,
            Theme::Light => 1,
            Theme::Dark => 2,
        }
    }

    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Theme::Light,
            2 => Theme::Dark,
            _ => Theme::Follow,
        }
    }
}

/// UI language preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Zh,
    En,
}

impl Language {
    pub fn as_str(&self) -> &'static str {
        match self {
            Language::Zh => "zh",
            Language::En => "en",
        }
    }

    pub fn from_str(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        if lower.starts_with("en") {
            Language::En
        } else {
            Language::Zh
        }
    }

    /// Index used by the Slint `language` property: 0 = zh, 1 = en.
    pub fn index(&self) -> i32 {
        match self {
            Language::Zh => 0,
            Language::En => 1,
        }
    }

    pub fn from_index(i: i32) -> Self {
        if i == 1 {
            Language::En
        } else {
            Language::Zh
        }
    }
}

/// All persisted settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Default directory for job outputs (Settings page).
    pub output_dir: PathBuf,
    pub theme: Theme,
    pub language: Language,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_dir: default_output_dir(),
            theme: Theme::Follow,
            language: Language::Zh,
        }
    }
}

/// Sensible first-run output directory: `~/Downloads` when it
/// exists, otherwise the home directory, otherwise `.`.
pub fn default_output_dir() -> PathBuf {
    if let Some(home) = dirs::home_dir() {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
        return home;
    }
    PathBuf::from(".")
}

/// `<config dir>/dna-plus/settings.toml`, if a config dir exists.
pub fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("dna-plus").join("settings.toml"))
}

/// Best-effort system dark-mode detection used for `Theme::Follow`.
/// Checks common desktop environment variables; defaults to light.
pub fn detect_system_dark() -> bool {
    for key in ["DNA_PLUS_THEME", "GTK_THEME"] {
        if let Ok(v) = std::env::var(key) {
            let lower = v.to_ascii_lowercase();
            if lower.contains("dark") {
                return true;
            }
            if lower.contains("light") {
                return false;
            }
        }
    }
    if let Ok(v) = std::env::var("COLORFGBG") {
        // Format is "fg;bg"; bg colour 0 is black => dark background.
        if let Some(last) = v.rsplit(';').next() {
            if last.trim() == "0" {
                return true;
            }
        }
    }
    false
}

fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_value(raw: &str) -> String {
    let v = raw.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        unescape_toml_string(&v[1..v.len() - 1])
    } else if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        v[1..v.len() - 1].to_string()
    } else {
        // Unquoted value: drop any trailing TOML comment.
        v.split('#').next().unwrap_or(v).trim().to_string()
    }
}

impl Settings {
    /// Effective dark flag for the current theme preference.
    pub fn effective_dark(&self) -> bool {
        match self.theme {
            Theme::Dark => true,
            Theme::Light => false,
            Theme::Follow => detect_system_dark(),
        }
    }

    pub fn to_toml(&self) -> String {
        format!(
            "output_dir = \"{}\"\ntheme = \"{}\"\nlanguage = \"{}\"\n",
            escape_toml_string(&self.output_dir.display().to_string()),
            self.theme.as_str(),
            self.language.as_str()
        )
    }

    /// Parse TOML text, starting from defaults for missing keys.
    pub fn from_toml(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "output_dir" => {
                    settings.output_dir = PathBuf::from(parse_value(value));
                }
                "theme" => {
                    settings.theme = Theme::from_str(&parse_value(value));
                }
                "language" => {
                    settings.language = Language::from_str(&parse_value(value));
                }
                _ => {}
            }
        }
        settings
    }

    pub fn load() -> Self {
        match settings_path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    pub fn load_from(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> std::result::Result<(), String> {
        match settings_path() {
            Some(path) => self.save_to(&path),
            None => Err("platform config directory not found".to_string()),
        }
    }

    pub fn save_to(&self, path: &Path) -> std::result::Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        std::fs::write(path, self.to_toml()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_language_mappings() {
        assert_eq!(Theme::from_str("dark"), Theme::Dark);
        assert_eq!(Theme::from_str("LIGHT"), Theme::Light);
        assert_eq!(Theme::from_str("system"), Theme::Follow);
        assert_eq!(Theme::from_str(""), Theme::Follow);
        assert_eq!(Theme::from_index(0), Theme::Follow);
        assert_eq!(Theme::from_index(1), Theme::Light);
        assert_eq!(Theme::from_index(2), Theme::Dark);
        assert_eq!(Theme::Dark.index(), 2);

        assert_eq!(Language::from_str("en"), Language::En);
        assert_eq!(Language::from_str("en-US"), Language::En);
        assert_eq!(Language::from_str("zh"), Language::Zh);
        assert_eq!(Language::from_str(""), Language::Zh);
        assert_eq!(Language::from_index(1), Language::En);
        assert_eq!(Language::En.index(), 1);
    }

    #[test]
    fn toml_roundtrip() {
        let settings = Settings {
            output_dir: PathBuf::from("/tmp/my out dir"),
            theme: Theme::Dark,
            language: Language::En,
        };
        let parsed = Settings::from_toml(&settings.to_toml());
        assert_eq!(parsed, settings);
    }

    #[test]
    fn toml_partial_keeps_defaults() {
        let parsed = Settings::from_toml("theme = \"light\"\n# comment\nunknown = 1\n");
        assert_eq!(parsed.theme, Theme::Light);
        assert_eq!(parsed.language, Language::Zh);
        assert!(!parsed.output_dir.as_os_str().is_empty());
    }

    #[test]
    fn effective_dark_light_dark() {
        let mut s = Settings::default();
        s.theme = Theme::Light;
        assert!(!s.effective_dark());
        s.theme = Theme::Dark;
        assert!(s.effective_dark());
    }

    #[test]
    fn save_and_load_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dna-plus").join("settings.toml");
        let settings = Settings {
            output_dir: dir.path().to_path_buf(),
            theme: Theme::Light,
            language: Language::En,
        };
        settings.save_to(&path).unwrap();
        assert!(path.exists());
        assert_eq!(Settings::load_from(&path), settings);
        // Missing file falls back to defaults.
        let missing = Settings::load_from(&dir.path().join("nope.toml"));
        assert_eq!(missing.theme, Theme::Follow);
    }
}
