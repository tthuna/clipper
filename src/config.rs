use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Length of the replay buffer, in seconds.
    pub buffer_secs: u32,
    /// Video bitrate, in Mb/s.
    pub bitrate_mbps: u32,
    /// Global hotkey that saves a clip, in global-hotkey syntax ("alt+c").
    pub hotkey: String,
    pub autostart: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { buffer_secs: 30, bitrate_mbps: 8, hotkey: "alt+c".into(), autostart: false }
    }
}

fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Clipper").join("config.toml")
}

pub fn clips_dir() -> PathBuf {
    // shortcut: assumes the Videos folder was not moved; use SHGetKnownFolderPath(FOLDERID_Videos) if users relocate it.
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Videos").join("Clipper")
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(config_path()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = config_path();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if let Ok(s) = toml::to_string(self) {
            let _ = std::fs::write(path, s);
        }
    }
}
