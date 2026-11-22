use crate::log;
use crate::paths::MODS_DIR;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const BACKUP_FOLDER: &str = "content\\keystrap-original-mods";
const CUSTOM_FONT: &str = "KeystrapCustomFont";
const KEEP_FAMILIES: [&str; 1] = ["NotoSansCJKFallback"];

pub const SOUNDS: [(&str, &str); 10] = [
    ("ouch.ogg", "Death"),
    ("action_jump.mp3", "Jump"),
    ("action_jump_land.mp3", "Landing"),
    ("action_footsteps_plastic.mp3", "Footsteps"),
    ("action_falling.ogg", "Falling"),
    ("action_get_up.mp3", "Getting up"),
    ("action_swim.mp3", "Swimming"),
    ("impact_water.mp3", "Splash"),
    ("impact_explosion_03.mp3", "Explosion"),
    ("volume_slider.ogg", "Volume slider"),
];

static MODS_GATE: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

pub struct Mods;

impl Mods {
    fn font_dir() -> PathBuf {
        MODS_DIR.join("Font")
    }

    fn sound_dir() -> PathBuf {
        MODS_DIR.join("Sounds")
    }

    fn font_file() -> Option<PathBuf> {
        let dir = Self::font_dir();
        let entries = fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                    if ext.eq_ignore_ascii_case("ttf") || ext.eq_ignore_ascii_case("otf") {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    pub fn import_font(file: &Path) -> Result<(), String> {
        let bytes = fs::read(file).map_err(|e| e.to_string())?;
        if bytes.len() < 4 {
            return Err("That isn't a .ttf or .otf font Keystrap can use.".to_string());
        }
        let head = &bytes[0..4];
        if head != [0, 1, 0, 0] && head != b"OTTO" && head != b"true" {
            return Err("That isn't a .ttf or .otf font Keystrap can use.".to_string());
        }
        let _guard = MODS_GATE.lock();
        let fdir = Self::font_dir();
        if fdir.exists() {
            let _ = fs::remove_dir_all(&fdir);
        }
        fs::create_dir_all(&fdir).map_err(|e| e.to_string())?;
        let fname = file.file_name().ok_or_else(|| "Invalid font path".to_string())?;
        fs::copy(file, fdir.join(fname)).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn import_sound(id: &str, file: &Path) -> Result<(), String> {
        if !SOUNDS.iter().any(|(sid, _)| *sid == id) {
            return Err("Keystrap doesn't replace that sound.".to_string());
        }
        let meta = fs::metadata(file).map_err(|e| e.to_string())?;
        if meta.len() > 5 * 1024 * 1024 {
            return Err("Use a sound under 5 MB.".to_string());
        }
        let b = fs::read(file).map_err(|e| e.to_string())?;
        let is_audio = (b.len() >= 4 && (&b[0..4] == b"OggS" || &b[0..4] == b"RIFF"))
            || (b.len() >= 3 && &b[0..3] == b"ID3")
            || (b.len() >= 2 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0);
        if !is_audio {
            return Err("Use an .ogg, .mp3 or .wav sound.".to_string());
        }
        let _guard = MODS_GATE.lock();
        let sdir = Self::sound_dir();
        fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
        fs::write(sdir.join(id), &b).map_err(|e| e.to_string())?;
        let fname = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        fs::write(sdir.join(format!("{}.name", id)), fname).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn reset(kind: &str, id: Option<&str>) {
        let _guard = MODS_GATE.lock();
        if kind == "font" {
            let fdir = Self::font_dir();
            if fdir.exists() {
                let _ = fs::remove_dir_all(fdir);
            }
            return;
        }
        let Some(id) = id else { return };
        if !SOUNDS.iter().any(|(sid, _)| *sid == id) {
            return;
        }
        let sdir = Self::sound_dir();
        let _ = fs::remove_file(sdir.join(id));
        let _ = fs::remove_file(sdir.join(format!("{}.name", id)));
    }

    pub fn apply_to(version_dir: &Path) -> Result<(), String> {
        let _guard = MODS_GATE.lock();
        let content = version_dir.join("content");
        let backup = version_dir.join(BACKUP_FOLDER);
        let mut replaced = 0usize;
        let sdir = Self::sound_dir();

        for (sid, _) in SOUNDS {
            let custom = sdir.join(sid);
            let rel = format!("sounds\\{}", sid);
            let bytes = if custom.exists() {
                fs::read(&custom).ok()
            } else {
                None
            };
            replaced += Self::place(&content, &backup, &rel, bytes.as_deref())?;
        }

        let fonts = content.join("fonts");
        if !fonts.exists() {
            return Ok(());
        }
        if let Ok(entries) = fs::read_dir(&fonts) {
            for e in entries.flatten() {
                let p = e.path();
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    if stem.eq_ignore_ascii_case(CUSTOM_FONT) {
                        let _ = fs::remove_file(p);
                    }
                }
            }
        }

        let font = Self::font_file();
        let mut asset: Option<String> = None;
        if let Some(ref f) = font {
            let ext = f
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("ttf")
                .to_ascii_lowercase();
            let name = format!("{}.{}", CUSTOM_FONT, ext);
            fs::copy(f, fonts.join(&name)).map_err(|e| e.to_string())?;
            asset = Some(format!("\"assetId\": \"rbxasset://fonts/{}\"", name));
        }

        let families = fonts.join("families");
        if let Ok(entries) = fs::read_dir(&families) {
            for e in entries.flatten() {
                let json_path = e.path();
                if json_path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let stem = json_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if KEEP_FAMILIES.contains(&stem) {
                    continue;
                }
                let fname = json_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let rel = format!("fonts\\families\\{}", fname);
                let updated = if let Some(ref asset_val) = asset {
                    let original = backup.join(&rel);
                    let src_file = if original.exists() {
                        &original
                    } else {
                        &json_path
                    };
                    let text = fs::read_to_string(src_file).map_err(|e| e.to_string())?;
                    Some(replace_all_asset_ids(&text, asset_val).into_bytes())
                } else {
                    None
                };
                replaced += Self::place(&content, &backup, &rel, updated.as_deref())?;
            }
        }

        if replaced > 0 {
            let font_note = font
                .as_ref()
                .and_then(|f| f.file_name())
                .map(|n| format!(" (font {})", n.to_string_lossy()))
                .unwrap_or_default();
            log::write(format!(
                "Mods: {} Roblox files set in {}{}",
                replaced,
                version_dir.display(),
                font_note
            ));
        }
        Ok(())
    }

    fn place(
        content: &Path,
        backup: &Path,
        rel: &str,
        bytes: Option<&[u8]>,
    ) -> Result<usize, String> {
        let target = content.join(rel);
        let original = backup.join(rel);
        if !target.exists() {
            return Ok(0);
        }
        match bytes {
            None => {
                if !original.exists() {
                    return Ok(0);
                }
                fs::copy(&original, &target).map_err(|e| e.to_string())?;
                let _ = fs::remove_file(&original);
                Ok(1)
            }
            Some(b) => {
                if !original.exists() {
                    if let Some(parent) = original.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::copy(&target, &original).map_err(|e| e.to_string())?;
                }
                fs::write(&target, b).map_err(|e| e.to_string())?;
                Ok(1)
            }
        }
    }

    pub fn describe(version_dir: Option<&Path>) -> Value {
        let font = Self::font_file();
        let sdir = Self::sound_dir();
        let sounds: Vec<Value> = SOUNDS
            .iter()
            .map(|(sid, sname)| {
                let custom = sdir.join(sid);
                let name_file = sdir.join(format!("{}.name", sid));
                let has_custom = custom.exists();
                let source = if has_custom {
                    Some(custom.clone())
                } else {
                    Self::roblox_file(version_dir, &format!("sounds\\{}", sid))
                };
                let custom_label = if has_custom {
                    Some(
                        fs::read_to_string(&name_file)
                            .unwrap_or_else(|_| (*sid).to_string()),
                    )
                } else {
                    None
                };
                let preview = source.and_then(|src| {
                    let bytes = fs::read(&src).ok()?;
                    let mime = Self::audio_mime(&bytes);
                    Some(format!("data:{};base64,{}", mime, BASE64.encode(bytes)))
                });
                json!({
                    "id": sid,
                    "name": sname,
                    "custom": custom_label,
                    "preview": preview,
                })
            })
            .collect();

        let font_json = font.map(|f| {
            let name = f
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let ext = f
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("ttf")
                .to_string();
            let data = fs::metadata(&f)
                .ok()
                .filter(|m| m.len() < 8 * 1024 * 1024)
                .and_then(|_| fs::read(&f).ok())
                .map(|bytes| format!("data:font/{};base64,{}", ext, BASE64.encode(bytes)));
            json!({
                "name": name,
                "data": data,
            })
        });

        json!({
            "type": "mods",
            "font": font_json,
            "sounds": sounds,
        })
    }

    fn audio_mime(b: &[u8]) -> &'static str {
        if b.len() >= 4 && &b[0..4] == b"OggS" {
            "audio/ogg"
        } else if b.len() >= 4 && &b[0..4] == b"RIFF" {
            "audio/wav"
        } else {
            "audio/mpeg"
        }
    }

    fn roblox_file(version_dir: Option<&Path>, rel: &str) -> Option<PathBuf> {
        let vdir = version_dir?;
        let original = vdir.join(BACKUP_FOLDER).join(rel);
        if original.exists() {
            return Some(original);
        }
        let current = vdir.join("content").join(rel);
        if current.exists() {
            return Some(current);
        }
        None
    }
}

fn replace_all_asset_ids(text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("\"assetId\"") {
        out.push_str(&rest[..pos]);
        let after_key = &rest[pos + "\"assetId\"".len()..];
        let trimmed = after_key.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let trimmed2 = after_colon.trim_start();
            if let Some(after_quote) = trimmed2.strip_prefix('"') {
                if let Some(end_quote) = after_quote.find('"') {
                    out.push_str(replacement);
                    rest = &after_quote[end_quote + 1..];
                    continue;
                }
            }
        }
        out.push_str("\"assetId\"");
        rest = after_key;
    }
    out.push_str(rest);
    out
}
