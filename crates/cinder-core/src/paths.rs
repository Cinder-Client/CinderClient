//! cinder's own files, all under %LocalAppData%\Cinder, never in discord's folder

use std::path::PathBuf;

pub fn root() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Cinder"))
}

pub fn settings_file() -> Option<PathBuf> {
    root().map(|r| r.join("settings.json"))
}

pub fn themes_dir() -> Option<PathBuf> {
    root().map(|r| r.join("themes"))
}

pub fn plugins_dir() -> Option<PathBuf> {
    root().map(|r| r.join("plugins"))
}

pub fn logs_dir() -> Option<PathBuf> {
    root().map(|r| r.join("logs"))
}

pub fn plugin_data_dir() -> Option<PathBuf> {
    root().map(|r| r.join("plugin-data"))
}
