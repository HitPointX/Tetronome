//! Where settings live: XDG on Linux, AppData on Windows, Application
//! Support on macOS.

use std::path::PathBuf;

use tetronome_core::settings::Settings;

pub fn path() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let dir = if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Tetronome"))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support/Tetronome"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".config")))
            .map(|d| d.join("tetronome"))
    };
    dir.map(|d| d.join("settings.conf"))
}

pub fn load() -> Settings {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| Settings::parse(&t)).unwrap_or_default()
}

pub fn save(settings: &Settings) -> Result<(), String> {
    let path = path().ok_or("no config directory")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Write then rename, so a crash never leaves a half-written file.
    let tmp = path.with_extension("conf.tmp");
    std::fs::write(&tmp, settings.serialize()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}
