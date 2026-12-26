use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::controls::Controls;
use crate::hotkey::Hotkey;

/// Screen rectangle in the OS's native global coordinates:
/// physical pixels on Windows, points on macOS.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Region {
    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.split(',').map(|p| p.trim().parse::<i64>().ok());
        let (x, y, w, h) = (it.next()??, it.next()??, it.next()??, it.next()??);
        (w > 0 && h > 0).then_some(Self {
            x: x as i32,
            y: y as i32,
            w: w as u32,
            h: h as u32,
        })
    }

    pub fn to_arg(self) -> String {
        format!("{},{},{},{}", self.x, self.y, self.w, self.h)
    }
}

/// What a bind's hotkey captures.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BindKind {
    /// The saved area, at once.
    #[default]
    Fixed,
    /// Freezes the screen and lets the user drag an area each time.
    Free,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Bind {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub kind: BindKind,
    pub hotkey: Option<Hotkey>,
    /// Unused by [`BindKind::Free`].
    pub region: Option<Region>,
    pub folder: Option<PathBuf>,
    /// A disabled bind keeps its settings but registers no hotkeys.
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    /// Opens area editing for this bind from anywhere.
    #[serde(default)]
    pub edit_hotkey: Option<Hotkey>,
}

fn enabled_default() -> bool {
    true
}

impl Bind {
    /// Everything its hotkey needs is set.
    pub fn is_ready(&self) -> bool {
        self.hotkey.is_some()
            && self.folder.is_some()
            && (self.region.is_some() || self.kind == BindKind::Free)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PngLevel {
    None,
    #[default]
    Fast,
    Balanced,
    Best,
}

impl PngLevel {
    pub const ALL: [PngLevel; 4] = [Self::None, Self::Fast, Self::Balanced, Self::Best];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No compression",
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::Best => "Best",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::None => "About as fast as Fast, but huge files",
            Self::Fast => "Fast save, medium files (recommended)",
            Self::Balanced => "Slower save, files slightly smaller than Fast",
            Self::Best => "Much slower, files only a bit smaller than Balanced",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ImageFormat {
    #[default]
    Png,
    Jpg,
}

/// JPG quality offered in the settings.
pub const JPG_QUALITY: std::ops::RangeInclusive<u8> = 50..=100;

/// How to write a screenshot: the format with its settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Png(PngLevel),
    /// Quality, 1–100.
    Jpg(u8),
}

impl Encoding {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png(_) => "png",
            Self::Jpg(_) => "jpg",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub binds: Vec<Bind>,
    pub format: ImageFormat,
    pub png_level: PngLevel,
    pub jpg_quality: u8,
    /// Mouse buttons and keys of the area picker.
    pub controls: Controls,
    pub autostart: bool,
    /// Keep the settings window process loaded (opens instantly) instead of
    /// unloading it when closed (saves memory).
    pub keep_settings_open: bool,
    pub next_id: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            binds: Vec::new(),
            format: ImageFormat::default(),
            png_level: PngLevel::default(),
            jpg_quality: 90,
            controls: Controls::default(),
            autostart: true,
            keep_settings_open: true,
            next_id: 0,
        }
    }
}

/// Where settings live. `SCR8_DATA_DIR` points a development build at a
/// separate folder so it never touches the real settings.
pub fn data_dir() -> Option<PathBuf> {
    match std::env::var_os("SCR8_DATA_DIR") {
        Some(dir) => Some(dir.into()),
        None => Some(dirs::config_dir()?.join("scr8")),
    }
}

pub fn is_dev() -> bool {
    std::env::var_os("SCR8_DATA_DIR").is_some()
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        Some(data_dir()?.join("config.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or("no config directory")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        // Write-then-rename so a crash never leaves a truncated config.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    pub fn encoding(&self) -> Encoding {
        match self.format {
            ImageFormat::Png => Encoding::Png(self.png_level),
            ImageFormat::Jpg => Encoding::Jpg(self.jpg_quality()),
        }
    }

    /// The quality within the offered range, whatever the file says.
    pub fn jpg_quality(&self) -> u8 {
        self.jpg_quality
            .clamp(*JPG_QUALITY.start(), *JPG_QUALITY.end())
    }

    pub fn new_bind(&mut self, kind: BindKind) -> &mut Bind {
        self.next_id = self
            .next_id
            .max(self.binds.iter().map(|b| b.id).max().unwrap_or(0))
            + 1;
        let n = self.binds.len() + 1;
        self.binds.push(Bind {
            id: self.next_id,
            name: format!("Bind {n}"),
            kind,
            hotkey: None,
            region: None,
            folder: None,
            enabled: true,
            edit_hotkey: None,
        });
        self.binds.last_mut().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_older_versions_still_load() {
        let old = r#"{"binds":[{"id":3,"name":"A","hotkey":null,
            "region":{"x":1,"y":2,"w":3,"h":4},"folder":"x"}],
            "png_level":"Best","autostart":false,"next_id":3}"#;
        let cfg: Config = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.binds[0].kind, BindKind::Fixed);
        assert_eq!(cfg.encoding(), Encoding::Png(PngLevel::Best));
        assert_eq!(cfg.controls, Controls::default());
    }

    #[test]
    fn jpg_quality_is_kept_in_range() {
        for (stored, used) in [(0, 50), (90, 90), (255, 100)] {
            let cfg = Config {
                format: ImageFormat::Jpg,
                jpg_quality: stored,
                ..Default::default()
            };
            assert_eq!(cfg.encoding(), Encoding::Jpg(used));
        }
    }
}
