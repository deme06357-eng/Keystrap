use once_cell::sync::Lazy;
use std::env;
use std::path::PathBuf;

pub static DATA_DIR: Lazy<PathBuf> = Lazy::new(|| {
    let local_app_data = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("USERPROFILE")
                .map(|p| PathBuf::from(p).join("AppData").join("Local"))
                .unwrap_or_else(|| PathBuf::from("."))
        });
    local_app_data.join("Keystrap")
});

pub static LOGS_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("Logs"));
pub static VERSIONS_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("Versions"));
pub static STUDIO_VERSIONS_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("StudioVersions"));
pub static DOWNLOADS_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("Downloads"));
pub static STATE_FILE: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("settings.json"));
pub static PLAYTIME_FILE: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("playtime.json"));
pub static SKIES_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("Skies"));
pub static CROSSHAIR_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("Crosshair"));
pub static MODS_DIR: Lazy<PathBuf> = Lazy::new(|| DATA_DIR.join("Mods"));

pub fn roblox_local_appdata() -> PathBuf {
    let local_app_data = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| DATA_DIR.parent().unwrap_or(&DATA_DIR).to_path_buf());
    local_app_data.join("Roblox")
}

pub fn roblox_logs_dir() -> PathBuf {
    roblox_local_appdata().join("logs")
}
