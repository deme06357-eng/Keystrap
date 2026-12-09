use crate::crypto_zip::{extract_zip, md5_hex_of_file};
use crate::log;
use crate::paths::{
    roblox_local_appdata, DOWNLOADS_DIR, STUDIO_VERSIONS_DIR, VERSIONS_DIR,
};
use crate::roblox_api::{ApiError, RobloxApi, RobloxLink};
use crate::version::user_agent;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_SET_VALUE, REG_VALUE_TYPE,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobloxVersion {
    pub version: Option<String>,
    pub guid: String,
}

impl RobloxVersion {
    pub fn to_json(&self) -> Value {
        json!({
            "version": self.version,
            "guid": self.guid
        })
    }
}

struct Package {
    name: String,
    md5: String,
    packed_size: i64,
}

struct DownloadJob {
    pkg: Package,
    file: PathBuf,
    url: String,
    target: String,
}

pub struct Bootstrapper;

impl Bootstrapper {
    pub const PLAYER_EXE: &'static str = "RobloxPlayerBeta.exe";
    pub const STUDIO_EXE: &'static str = "RobloxStudioBeta.exe";
    const CDN: &'static str = "https://setup.rbxcdn.com/";
    const MARKER: &'static str = "keystrap.installed";
    const APP_SETTINGS_XML: &'static str =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<Settings>\r\n\t<ContentFolder>content</ContentFolder>\r\n\t<BaseUrl>http://www.roblox.com</BaseUrl>\r\n</Settings>\r\n";

    fn package_dir(pkg_name: &str) -> Option<&'static str> {
        let lower = pkg_name.to_ascii_lowercase();
        match lower.as_str() {
            "robloxapp.zip" => Some(""),
            "robloxstudio.zip" => Some(""),
            "redist.zip" => Some(""),
            "webview2.zip" => Some(""),
            "libraries.zip" => Some(""),
            "librariesqt5.zip" => Some(""),
            "applicationconfig.zip" => Some("ApplicationConfig\\"),
            "builtinplugins.zip" => Some("BuiltInPlugins\\"),
            "builtinstandaloneplugins.zip" => Some("BuiltInStandalonePlugins\\"),
            "plugins.zip" => Some("Plugins\\"),
            "studiofonts.zip" => Some("StudioFonts\\"),
            "shaders.zip" => Some("shaders\\"),
            "ssl.zip" => Some("ssl\\"),
            "webview2runtimeinstaller.zip" => Some("WebView2RuntimeInstaller\\"),
            "content-avatar.zip" => Some("content\\avatar\\"),
            "content-configs.zip" => Some("content\\configs\\"),
            "content-fonts.zip" => Some("content\\fonts\\"),
            "content-sky.zip" => Some("content\\sky\\"),
            "content-sounds.zip" => Some("content\\sounds\\"),
            "content-textures2.zip" => Some("content\\textures\\"),
            "content-models.zip" => Some("content\\models\\"),
            "content-qt_translations.zip" => Some("content\\qt_translations\\"),
            "content-studio_svg_textures.zip" => Some("content\\studio_svg_textures\\"),
            "content-platform-fonts.zip" => Some("PlatformContent\\pc\\fonts\\"),
            "content-platform-dictionaries.zip" => {
                Some("PlatformContent\\pc\\shared_compression_dictionaries\\")
            }
            "content-terrain.zip" => Some("PlatformContent\\pc\\terrain\\"),
            "content-textures3.zip" => Some("PlatformContent\\pc\\textures\\"),
            "content-api-docs.zip" => Some("content\\api_docs\\"),
            "extracontent-scripts.zip" => Some("ExtraContent\\scripts\\"),
            "extracontent-luapackages.zip" => Some("ExtraContent\\LuaPackages\\"),
            "extracontent-translations.zip" => Some("ExtraContent\\translations\\"),
            "extracontent-models.zip" => Some("ExtraContent\\models\\"),
            "extracontent-textures.zip" => Some("ExtraContent\\textures\\"),
            "extracontent-places.zip" => Some("ExtraContent\\places\\"),
            "studiocontent-models.zip" => Some("StudioContent\\models\\"),
            "studiocontent-textures.zip" => Some("StudioContent\\textures\\"),
            _ => None,
        }
    }

    pub fn get_latest() -> Result<RobloxVersion, ApiError> {
        let url = "https://clientsettings.roblox.com/v2/client-version/WindowsPlayer";
        match RobloxApi::get_string(url, Duration::from_secs(20)) {
            Ok(json_str) => {
                if let Ok(val) = serde_json::from_str::<Value>(&json_str) {
                    if let Some(guid) = val.get("clientVersionUpload").and_then(|v| v.as_str()) {
                        let ver = val
                            .get("version")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        return Ok(RobloxVersion {
                            version: ver,
                            guid: guid.to_string(),
                        });
                    }
                }
            }
            Err(ApiError::RateLimited(r)) => return Err(ApiError::RateLimited(r)),
            Err(e) => {
                log::write(format!(
                    "clientsettings.roblox.com lookup failed ({}), trying setup.rbxcdn.com/versionGuid",
                    e.message()
                ));
            }
        }

        let guid = RobloxApi::get_string(
            &format!("{}versionGuid", Self::CDN),
            Duration::from_secs(20),
        )?
        .trim()
        .to_string();
        if !guid.starts_with("version-") {
            return Err(ApiError::Network(format!(
                "Roblox returned an unexpected version: {}",
                guid
            )));
        }
        Ok(RobloxVersion {
            version: None,
            guid,
        })
    }

    pub fn get_installed() -> Option<RobloxVersion> {
        Self::get_installed_in(&VERSIONS_DIR, Self::PLAYER_EXE)
    }

    pub fn get_latest_studio() -> Result<RobloxVersion, ApiError> {
        let url = "https://clientsettings.roblox.com/v2/client-version/WindowsStudio64";
        match RobloxApi::get_string(url, Duration::from_secs(20)) {
            Ok(json_str) => {
                if let Ok(val) = serde_json::from_str::<Value>(&json_str) {
                    if let Some(guid) = val.get("clientVersionUpload").and_then(|v| v.as_str()) {
                        let ver = val
                            .get("version")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                        return Ok(RobloxVersion {
                            version: ver,
                            guid: guid.to_string(),
                        });
                    }
                }
            }
            Err(ApiError::RateLimited(r)) => return Err(ApiError::RateLimited(r)),
            Err(e) => {
                log::write(format!(
                    "Studio clientsettings lookup failed ({}), trying setup.rbxcdn.com/versionQTStudio",
                    e.message()
                ));
            }
        }

        let guid = RobloxApi::get_string(
            &format!("{}versionQTStudio", Self::CDN),
            Duration::from_secs(20),
        )?
        .trim()
        .to_string();
        if !guid.starts_with("version-") {
            return Err(ApiError::Network(format!(
                "Roblox Studio returned an unexpected version: {}",
                guid
            )));
        }
        Ok(RobloxVersion {
            version: None,
            guid,
        })
    }

    pub fn get_installed_studio() -> Option<RobloxVersion> {
        Self::get_installed_in(&STUDIO_VERSIONS_DIR, Self::STUDIO_EXE)
    }

    fn get_installed_in(root: &Path, exe_name: &str) -> Option<RobloxVersion> {
        let entries = fs::read_dir(root).ok()?;
        let mut best: Option<RobloxVersion> = None;
        let mut best_time = SystemTime::UNIX_EPOCH;

        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let marker = dir.join(Self::MARKER);
            let exe = dir.join(exe_name);
            if !marker.exists() || !exe.exists() {
                continue;
            }
            let mtime = fs::metadata(&marker)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if mtime <= best_time {
                continue;
            }
            best_time = mtime;
            let guid = dir.file_name()?.to_string_lossy().to_string();
            let content = fs::read_to_string(&marker).unwrap_or_default();
            let ver_str = content.split('|').next().unwrap_or("").trim();
            best = Some(RobloxVersion {
                version: if ver_str.is_empty() {
                    None
                } else {
                    Some(ver_str.to_string())
                },
                guid,
            });
        }
        best
    }

    pub fn installed_dir() -> Option<PathBuf> {
        Self::get_installed().map(|v| VERSIONS_DIR.join(v.guid))
    }

    pub fn versions_size() -> u64 {
        let mut total = 0u64;
        for root in [&*VERSIONS_DIR, &*STUDIO_VERSIONS_DIR] {
            if root.exists() {
                total += dir_size(root);
            }
        }
        total
    }

    pub fn install(
        v: &RobloxVersion,
        mut progress: impl FnMut(&str, f64) + Send + 'static,
    ) -> Result<PathBuf, String> {
        let dir = VERSIONS_DIR.join(&v.guid);
        if dir.join(Self::MARKER).exists() && dir.join(Self::PLAYER_EXE).exists() {
            log::write(format!("Roblox {} is already installed", v.guid));
            return Ok(dir);
        }

        log::write(format!(
            "Installing Roblox {} {}",
            v.version.as_deref().unwrap_or(""),
            v.guid
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        fs::create_dir_all(&*DOWNLOADS_DIR).map_err(|e| e.to_string())?;

        progress("Reading Roblox's package list…", 0.03);
        let manifest_url = format!("{}{}-rbxPkgManifest.txt", Self::CDN, v.guid);
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(600))
            .max_idle_connections(8)
            .build();
        let manifest_text = agent
            .get(&manifest_url)
            .set("User-Agent", &user_agent())
            .call()
            .map_err(|_| "Couldn't download Roblox. Check your internet connection and try again.".to_string())?
            .into_string()
            .map_err(|_| "Couldn't download Roblox. Check your internet connection and try again.".to_string())?;

        let packages = Self::parse_manifest(&manifest_text)?;
        Self::install_packages(&agent, &dir, &v.guid, packages, "Downloading Roblox", progress)?;

        fs::write(dir.join("AppSettings.xml"), Self::APP_SETTINGS_XML).map_err(|e| e.to_string())?;
        if !dir.join(Self::PLAYER_EXE).exists() {
            return Err(format!(
                "The download finished, but {} is missing from it.",
                Self::PLAYER_EXE
            ));
        }

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        fs::write(
            dir.join(Self::MARKER),
            format!("{}|{}", v.version.as_deref().unwrap_or(""), now_secs),
        )
        .map_err(|e| e.to_string())?;

        log::write(format!("Installed Roblox to {}", dir.display()));
        Self::remove_old_versions(&VERSIONS_DIR, &v.guid);
        let _ = fs::remove_dir_all(&*DOWNLOADS_DIR);
        Ok(dir)
    }

    pub fn install_studio(
        v: &RobloxVersion,
        mut progress: impl FnMut(&str, f64) + Send + 'static,
    ) -> Result<PathBuf, String> {
        let dir = STUDIO_VERSIONS_DIR.join(&v.guid);
        if dir.join(Self::MARKER).exists() && dir.join(Self::STUDIO_EXE).exists() {
            log::write(format!("Roblox Studio {} is already installed", v.guid));
            return Ok(dir);
        }

        log::write(format!(
            "Installing Roblox Studio {} {}",
            v.version.as_deref().unwrap_or(""),
            v.guid
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        fs::create_dir_all(&*DOWNLOADS_DIR).map_err(|e| e.to_string())?;

        progress("Reading Roblox Studio package list…", 0.03);
        let manifest_url = format!("{}{}-rbxPkgManifest.txt", Self::CDN, v.guid);
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(600))
            .max_idle_connections(8)
            .build();
        let manifest_text = agent
            .get(&manifest_url)
            .set("User-Agent", &user_agent())
            .call()
            .map_err(|_| "Couldn't download Roblox. Check your internet connection and try again.".to_string())?
            .into_string()
            .map_err(|_| "Couldn't download Roblox. Check your internet connection and try again.".to_string())?;

        let packages = Self::parse_manifest(&manifest_text)?;
        Self::install_packages(
            &agent,
            &dir,
            &v.guid,
            packages,
            "Downloading Roblox Studio",
            progress,
        )?;

        fs::write(dir.join("AppSettings.xml"), Self::APP_SETTINGS_XML).map_err(|e| e.to_string())?;
        if !dir.join(Self::STUDIO_EXE).exists() {
            return Err(format!(
                "The download finished, but {} is missing from it.",
                Self::STUDIO_EXE
            ));
        }

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        fs::write(
            dir.join(Self::MARKER),
            format!("{}|{}", v.version.as_deref().unwrap_or(""), now_secs),
        )
        .map_err(|e| e.to_string())?;

        log::write(format!("Installed Roblox Studio to {}", dir.display()));
        Self::remove_old_versions(&STUDIO_VERSIONS_DIR, &v.guid);
        let _ = fs::remove_dir_all(&*DOWNLOADS_DIR);
        Ok(dir)
    }

    fn parse_manifest(text: &str) -> Result<Vec<Package>, String> {
        let lines: Vec<&str> = text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() || lines[0] != "v0" {
            return Err("Roblox's package list is in an unknown format.".to_string());
        }
        let mut list = Vec::new();
        let mut i = 1;
        while i + 3 < lines.len() {
            let name = lines[i].to_string();
            let md5 = lines[i + 1].to_ascii_lowercase();
            let packed_size = lines[i + 2].parse::<i64>().unwrap_or(0);
            list.push(Package {
                name,
                md5,
                packed_size,
            });
            i += 4;
        }
        Ok(list)
    }

    /// Downloads known packages four at a time, then extracts them in order.
    fn install_packages(
        agent: &ureq::Agent,
        dir: &Path,
        guid: &str,
        packages: Vec<Package>,
        downloading: &str,
        progress: impl FnMut(&str, f64) + Send + 'static,
    ) -> Result<(), String> {
        let total: i64 = packages.iter().map(|p| p.packed_size).sum::<i64>().max(1);
        let mut skipped = 0i64;
        let mut jobs = Vec::new();
        for pkg in packages {
            let target = match Self::package_dir(&pkg.name) {
                Some(t) => t.to_string(),
                None => {
                    if pkg.name.to_ascii_lowercase().ends_with(".zip") {
                        log::write(format!("Skipping unknown package {}", pkg.name));
                    }
                    skipped += pkg.packed_size;
                    continue;
                }
            };
            jobs.push(DownloadJob {
                file: DOWNLOADS_DIR.join(format!("{}-{}", guid, pkg.name)),
                url: format!("{}{}-{}", Self::CDN, guid, pkg.name),
                target,
                pkg,
            });
        }
        let plan: Vec<(String, PathBuf, String, i64)> = jobs
            .iter()
            .map(|j| {
                (
                    j.pkg.name.clone(),
                    j.file.clone(),
                    j.target.clone(),
                    j.pkg.packed_size,
                )
            })
            .collect();

        let bytes_done = Arc::new(AtomicI64::new(skipped));
        let failed = Arc::new(AtomicBool::new(false));
        let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let progress = Arc::new(Mutex::new(progress));
        let queue = Arc::new(Mutex::new(jobs));
        let workers = 4.min(queue.lock().map(|q| q.len()).unwrap_or(0));
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let queue = Arc::clone(&queue);
            let agent = agent.clone();
            let bytes_done = Arc::clone(&bytes_done);
            let failed = Arc::clone(&failed);
            let error = Arc::clone(&error);
            let progress = Arc::clone(&progress);
            let downloading = downloading.to_string();
            handles.push(thread::spawn(move || {
                loop {
                    if failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let job = match queue.lock() {
                        Ok(mut q) => q.pop(),
                        Err(_) => None,
                    };
                    let Some(job) = job else { break };
                    let mut last = 0i64;
                    let res = Self::download_verified(&agent, &job.url, &job.file, &job.pkg, |bytes| {
                        let delta = if bytes >= last { bytes - last } else { bytes };
                        last = bytes;
                        if delta <= 0 {
                            return;
                        }
                        let so_far = bytes_done.fetch_add(delta, Ordering::Relaxed) + delta;
                        if let Ok(mut p) = progress.lock() {
                            let pct = (0.05 + 0.85 * (so_far as f64 / total as f64)).min(0.9);
                            p(&format!("{downloading} ({})…", job.pkg.name), pct);
                        }
                    });
                    if let Err(e) = res {
                        failed.store(true, Ordering::Relaxed);
                        if let Ok(mut slot) = error.lock() {
                            if slot.is_none() {
                                *slot = Some(e);
                            }
                        }
                        break;
                    }
                }
            }));
        }
        for handle in handles {
            let _ = handle.join();
        }
        if let Some(e) = error.lock().ok().and_then(|mut g| g.take()) {
            return Err(e);
        }

        let mut extracted = skipped;
        for (name, file, target, size) in plan {
            extracted += size;
            let pct = 0.05 + 0.85 * (extracted as f64 / total as f64);
            if let Ok(mut p) = progress.lock() {
                p(&format!("Extracting {name}…"), pct);
            }
            let dest = if target.is_empty() {
                dir.to_path_buf()
            } else {
                dir.join(target)
            };
            extract_zip(&file, &dest)?;
            let _ = fs::remove_file(&file);
        }
        Ok(())
    }

    fn download_verified(
        agent: &ureq::Agent,
        url: &str,
        file: &Path,
        pkg: &Package,
        mut on_bytes: impl FnMut(i64),
    ) -> Result<(), String> {
        if file.exists() {
            if let Ok(md5) = md5_hex_of_file(file) {
                if md5 == pkg.md5 {
                    on_bytes(pkg.packed_size);
                    return Ok(());
                }
            }
        }
        for attempt in 1..=3 {
            let res = (|| -> Result<(), String> {
                let resp = agent
                    .get(url)
                    .set("User-Agent", &user_agent())
                    .call()
                    .map_err(|_| {
                        "Couldn't download Roblox. Check your internet connection and try again."
                            .to_string()
                    })?;
                let mut reader = resp.into_reader();
                let mut dst = BufWriter::with_capacity(
                    1024 * 1024,
                    File::create(file).map_err(|e| e.to_string())?,
                );
                let mut buf = [0u8; 256 * 1024];
                let mut read_total = 0i64;
                loop {
                    let n = reader.read(&mut buf).map_err(|_| {
                        "Couldn't download Roblox. Check your internet connection and try again."
                            .to_string()
                    })?;
                    if n == 0 {
                        break;
                    }
                    dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    read_total += n as i64;
                    on_bytes(read_total);
                }
                dst.flush().map_err(|e| e.to_string())?;
                drop(dst);

                let actual_md5 = md5_hex_of_file(file).map_err(|e| e.to_string())?;
                if actual_md5 == pkg.md5 {
                    Ok(())
                } else {
                    Err(format!("{} failed its checksum check.", pkg.name))
                }
            })();

            match res {
                Ok(()) => return Ok(()),
                Err(e) => {
                    log::write(format!(
                        "Download of {} failed (attempt {}): {}",
                        pkg.name, attempt, e
                    ));
                    if attempt >= 3 {
                        return Err(e);
                    }
                }
            }
        }
        Err(format!("Failed to download {}", pkg.name))
    }

    fn remove_old_versions(root: &Path, keep_guid: &str) {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if name.eq_ignore_ascii_case(keep_guid) {
                        continue;
                    }
                }
                match fs::remove_dir_all(&path) {
                    Ok(()) => log::write(format!("Removed old version {}", path.display())),
                    Err(e) => log::write(format!(
                        "Couldn't remove old version {}: {}",
                        path.display(),
                        e
                    )),
                }
            }
        }
    }

    pub fn apply_client_settings(dir: &Path, fast_terrain: bool) {
        if !fast_terrain {
            Self::remove_old_client_settings(dir);
            return;
        }
        let settings_dir = dir.join("ClientSettings");
        if let Err(e) = fs::create_dir_all(&settings_dir) {
            log::write(format!("Couldn't create ClientSettings folder: {}", e));
            return;
        }
        let payload = json!({
            "FIntTerrainArraySliceSize": "4",
            "DFIntDesiredStreamJobTimeMSPerThread": "12",
            "DFIntDesiredStreamJobTimeMSPerThread2": "12",
            "DFIntStreamingLodWorkMaxPercent": "50",
            "FFlagParallelTerrainBroadphase2": "True",
            "FFlagTerrainProcessTPAsync": "True",
            "FFlagUseHashMapForPendingTerrain": "True"
        });
        let file = settings_dir.join("ClientAppSettings.json");
        match serde_json::to_string_pretty(&payload)
            .and_then(|s| fs::write(&file, s).map_err(serde_json::Error::io))
        {
            Ok(()) => log::write("Faster terrain loading: applied ClientAppSettings.json"),
            Err(e) => log::write(format!("Couldn't write ClientAppSettings.json: {}", e)),
        }
    }

    pub fn remove_old_client_settings(dir: &Path) {
        let file = dir.join("ClientSettings").join("ClientAppSettings.json");
        if !file.exists() {
            return;
        }
        match fs::remove_file(&file) {
            Ok(()) => log::write("Removed the old ClientAppSettings.json"),
            Err(e) => log::write(format!("Couldn't remove the old ClientAppSettings.json: {}", e)),
        }
    }

    pub fn set_framerate_cap(fps: i32) {
        let folder = roblox_local_appdata();
        let entries = match fs::read_dir(&folder) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };
            if !name.starts_with("GlobalBasicSettings_") || !name.ends_with(".xml") {
                continue;
            }
            if let Ok(xml) = fs::read_to_string(&path) {
                if let Some(updated) = replace_xml_tag_value(&xml, "<int name=\"FramerateCap\">", "</int>", &fps.to_string()) {
                    if updated != xml {
                        if fs::write(&path, &updated).is_ok() {
                            log::write(format!(
                                "Set Roblox's Maximum Frame Rate to {} in {}",
                                fps, name
                            ));
                        }
                    }
                }
            }
        }
    }

    pub fn enforce_clean_environment() {
        // 1. Check HKCU\Software\ROBLOX Corporation\Environments\RobloxPlayer\Channel
        unsafe {
            let subkey: Vec<u16> = "Software\\ROBLOX Corporation\\Environments\\RobloxPlayer\\Channel\0"
                .encode_utf16()
                .collect();
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_READ | KEY_SET_VALUE,
                &mut hkey,
            )
            .is_ok()
            {
                let val_name: Vec<u16> = "www.roblox.com\0".encode_utf16().collect();
                let mut buf = [0u16; 256];
                let mut byte_len = (buf.len() * 2) as u32;
                let mut reg_type = REG_VALUE_TYPE::default();
                if RegQueryValueExW(
                    hkey,
                    PCWSTR(val_name.as_ptr()),
                    None,
                    Some(&mut reg_type),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut byte_len),
                )
                .is_ok()
                {
                    let len = (byte_len as usize / 2).saturating_sub(1);
                    let ch = String::from_utf16_lossy(&buf[..len]);
                    let lower = ch.to_ascii_lowercase();
                    if lower.contains("zadprewarm") || lower.contains("control") {
                        let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
                        log::write(format!("Removed experimental Roblox channel: {}", ch));
                    }
                }
                let _ = RegCloseKey(hkey);
            }
        }

        // 2. Disable UiNavigationKeyBindEnabled in GlobalBasicSettings_*.xml
        let folder = roblox_local_appdata();
        if let Ok(entries) = fs::read_dir(&folder) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = match path.file_name().and_then(|n| n.to_str()) {
                    Some(n) => n.to_string(),
                    None => continue,
                };
                if !name.starts_with("GlobalBasicSettings_") || !name.ends_with(".xml") {
                    continue;
                }
                if let Ok(xml) = fs::read_to_string(&path) {
                    let needle = "<bool name=\"UiNavigationKeyBindEnabled\">true</bool>";
                    if xml.to_ascii_lowercase().contains(&needle.to_ascii_lowercase()) {
                        let updated = xml.replace(
                            needle,
                            "<bool name=\"UiNavigationKeyBindEnabled\">false</bool>",
                        );
                        if updated != xml && fs::write(&path, &updated).is_ok() {
                            log::write(format!("Disabled UiNavigationKeyBindEnabled in {}", name));
                        }
                    }
                }
            }
        }
    }

    pub fn start_player(dir: &Path, link: Option<&str>) -> Result<Child, String> {
        let exe = dir.join(Self::PLAYER_EXE);
        let mut cmd = Command::new(&exe);
        cmd.current_dir(dir);
        if let Some(l) = link {
            let clean = l.replace('"', "");
            cmd.arg(clean);
            log::write(format!(
                "Starting {} with a Roblox link ({})",
                exe.display(),
                RobloxLink::describe(l)
            ));
        } else {
            cmd.arg("--app");
            log::write(format!("Starting {} --app", exe.display()));
        }
        cmd.spawn().map_err(|e| e.to_string())
    }

    pub fn start_studio(dir: &Path, link: Option<&str>) -> Result<Child, String> {
        let exe = dir.join(Self::STUDIO_EXE);
        let mut cmd = Command::new(&exe);
        cmd.current_dir(dir);
        if let Some(l) = link.filter(|s| !s.is_empty()) {
            let clean = l.replace('"', "");
            cmd.arg(clean);
            log::write(format!("Starting Roblox Studio {} with a Studio link", exe.display()));
        } else {
            cmd.arg("-ide");
            log::write(format!("Starting Roblox Studio {} -ide", exe.display()));
        }
        cmd.spawn().map_err(|e| e.to_string())
    }
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() {
                    total += dir_size(&p);
                } else {
                    total += meta.len();
                }
            }
        }
    }
    total
}

fn replace_xml_tag_value(xml: &str, open_tag: &str, close_tag: &str, new_val: &str) -> Option<String> {
    let start = xml.find(open_tag)?;
    let val_start = start + open_tag.len();
    let end_rel = xml[val_start..].find(close_tag)?;
    let val_end = val_start + end_rel;
    let mut out = String::with_capacity(xml.len() + new_val.len());
    out.push_str(&xml[..val_start]);
    out.push_str(new_val);
    out.push_str(&xml[val_end..]);
    Some(out)
}
