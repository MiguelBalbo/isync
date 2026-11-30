use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FormatKind {
    /// AAC (.m4a) — best balance on iPod
    Aac,
    /// MP3 (.mp3)
    Mp3,
    /// Apple Lossless (.m4a)
    Alac,
    /// Keep files the iPod already plays; convert the rest to AAC
    Original,
}

impl FormatKind {
    pub const ALL: [FormatKind; 4] = [FormatKind::Aac, FormatKind::Mp3, FormatKind::Alac, FormatKind::Original];
    pub fn label(self) -> &'static str {
        match self {
            FormatKind::Aac => "AAC (.m4a)",
            FormatKind::Mp3 => "MP3 (.mp3)",
            FormatKind::Alac => "Apple Lossless (ALAC, sem perdas)",
            FormatKind::Original => "Manter original quando compatível",
        }
    }
    pub fn has_bitrate(self) -> bool {
        matches!(self, FormatKind::Aac | FormatKind::Mp3 | FormatKind::Original)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub format: FormatKind,
    pub bitrate_kbps: u32,
    /// Automation: import and sync every audio CD as soon as it is inserted.
    pub auto_import_cd: bool,
    pub eject_cd_after_import: bool,
    pub eject_ipod_after_sync: bool,
    pub fetch_online_metadata: bool,
    pub skip_duplicates: bool,
    pub notifications: bool,
    pub model_override: String,
    /// Ask whether long audio files (>= `podcast_minutes`) are podcasts.
    pub ask_podcast: bool,
    pub podcast_minutes: u32,
    /// AAC bitrate for podcasts (spoken word); 0 = use the music format.
    pub podcast_bitrate: u32,
    pub podcast_mono: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            format: FormatKind::Aac,
            bitrate_kbps: 256,
            auto_import_cd: false,
            eject_cd_after_import: true,
            eject_ipod_after_sync: false,
            fetch_online_metadata: true,
            skip_duplicates: true,
            notifications: true,
            model_override: "auto".into(),
            ask_podcast: true,
            podcast_minutes: 10,
            podcast_bitrate: 64,
            podcast_mono: true,
        }
    }
}

fn path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("iSync")
        .join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(p, json);
        }
    }
}
