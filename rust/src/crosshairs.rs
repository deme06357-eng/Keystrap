use crate::crypto_zip::{
    decode_any_image_rgba, decode_png_rgba, encode_png_rgba, resize_rgba_centered,
};
use crate::log;
use crate::paths::CROSSHAIR_DIR;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::fs;
use std::path::{Path, PathBuf};

const BACKUP_FOLDER: &str = "content\\textures\\keystrap-original-cursors";
const FAR_FILE: &str = "ArrowFarCursor.png";
const LOCKED_FILE: &str = "MouseLockedCursor.png";

const CURSORS: [&str; 9] = [
    "content\\textures\\Cursors\\KeyboardMouse\\ArrowFarCursor.png",
    "content\\textures\\Cursors\\KeyboardMouse\\ArrowCursor.png",
    "content\\textures\\Cursors\\KeyboardMouse\\IBeamCursor.png",
    "content\\textures\\ArrowFarCursor.png",
    "content\\textures\\ArrowCursor.png",
    "content\\textures\\IBeamCursor.png",
    "content\\textures\\MouseLockedCursor.png",
    "content\\textures\\Cursors\\DragDetector\\HoverCursor.png",
    "content\\textures\\Cursors\\DragDetector\\ActivatedCursor.png",
];

const FLAT_BACKUPS: [&str; 2] = [CURSORS[0], CURSORS[6]];

static CROSSHAIR_GATE: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

pub struct Crosshairs;

impl Crosshairs {
    fn is_custom() -> bool {
        CROSSHAIR_DIR.join(FAR_FILE).exists() && CROSSHAIR_DIR.join(LOCKED_FILE).exists()
    }

    pub fn save(far: Option<&str>, locked: Option<&str>) -> Result<(), String> {
        let _guard = CROSSHAIR_GATE.lock();
        let (Some(far_b64), Some(locked_b64)) = (far, locked) else {
            if CROSSHAIR_DIR.exists() {
                let _ = fs::remove_dir_all(&*CROSSHAIR_DIR);
            }
            return Ok(());
        };
        fs::create_dir_all(&*CROSSHAIR_DIR).map_err(|e| e.to_string())?;
        Self::write_png(FAR_FILE, far_b64, 64)?;
        Self::write_png(LOCKED_FILE, locked_b64, 32)?;
        Ok(())
    }

    fn write_png(name: &str, b64: &str, size: u32) -> Result<(), String> {
        let clean = b64
            .strip_prefix("data:image/png;base64,")
            .unwrap_or(b64);
        let bytes = BASE64
            .decode(clean.trim())
            .map_err(|_| format!("{} isn't valid base64 PNG data.", name))?;
        let (w, h, _) = decode_png_rgba(&bytes)?;
        if w != size || h != size {
            return Err(format!("{} should be {}px square.", name, size));
        }
        let path = CROSSHAIR_DIR.join(name);
        let temp = CROSSHAIR_DIR.join(format!("{}.tmp", name));
        fs::write(&temp, &bytes).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&path);
        fs::rename(&temp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn apply_to(version_dir: &Path) -> Result<(), String> {
        let _guard = CROSSHAIR_GATE.lock();
        let backup = version_dir.join(BACKUP_FOLDER);
        let custom = Self::is_custom();
        if !custom && !backup.exists() {
            return Ok(());
        }
        let mut done = 0usize;
        let mut far_size: Option<(u32, u32)> = None;

        for cursor in CURSORS {
            let target = version_dir.join(cursor);
            if !target.exists() {
                continue;
            }
            let original = Self::original_of(&backup, cursor);
            if custom && !original.exists() {
                if let Some(parent) = original.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::copy(&target, &original).map_err(|e| e.to_string())?;
            }
            if !original.exists() {
                continue;
            }
            if custom {
                let name = Path::new(cursor)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                let own = Self::size_of(&original)?;
                if name == FAR_FILE && far_size.is_none() {
                    far_size = Some(own);
                }
                let size = if name == LOCKED_FILE {
                    far_size.unwrap_or(own)
                } else {
                    own
                };
                let src_file = if size.0 <= 32 && size.1 <= 32 {
                    CROSSHAIR_DIR.join(LOCKED_FILE)
                } else {
                    CROSSHAIR_DIR.join(FAR_FILE)
                };
                let png_bytes = Self::sized(&src_file, size)?;
                fs::write(&target, png_bytes).map_err(|_| {
                    "Roblox is using its cursor files. Close Roblox, then try again.".to_string()
                })?;
            } else {
                fs::copy(&original, &target).map_err(|_| {
                    "Roblox is using its cursor files. Close Roblox, then try again.".to_string()
                })?;
            }
            done += 1;
        }
        if !custom && done > 0 {
            let _ = fs::remove_dir_all(&backup);
        }
        log::write(format!(
            "{}{} cursors in {}",
            if custom {
                "Applied the custom crosshair to "
            } else {
                "Put Roblox's own cursors back in "
            },
            done,
            version_dir.display()
        ));
        Ok(())
    }

    fn original_of(backup: &Path, cursor: &str) -> PathBuf {
        let original = backup.join(cursor);
        let fname = Path::new(cursor).file_name().unwrap_or_default();
        let flat = backup.join(fname);
        if !original.exists() && FLAT_BACKUPS.contains(&cursor) && flat.exists() {
            if let Some(parent) = original.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::rename(&flat, &original);
        }
        original
    }

    fn size_of(file: &Path) -> Result<(u32, u32), String> {
        let bytes = fs::read(file).map_err(|e| e.to_string())?;
        let (w, h, _) = decode_png_rgba(&bytes)?;
        Ok((w, h))
    }

    fn sized(source: &Path, size: (u32, u32)) -> Result<Vec<u8>, String> {
        let bytes = fs::read(source).map_err(|e| e.to_string())?;
        let (sw, sh, rgba) = decode_png_rgba(&bytes)?;
        if (sw, sh) == size {
            return Ok(bytes);
        }
        let canvas = resize_rgba_centered(&rgba, sw, sh, size.0, size.1, false);
        Ok(encode_png_rgba(size.0, size.1, &canvas))
    }

    pub fn default_image(version_dir: Option<&Path>) -> Option<String> {
        let vdir = version_dir?;
        let backup = vdir.join(BACKUP_FOLDER);
        let mut file = backup.join(CURSORS[0]);
        if !file.exists() {
            file = backup.join(Path::new(CURSORS[0]).file_name()?);
        }
        if !file.exists() {
            file = vdir.join(CURSORS[0]);
        }
        let bytes = fs::read(file).ok()?;
        Some(format!("data:image/png;base64,{}", BASE64.encode(bytes)))
    }

    pub fn import(file: &Path) -> Result<String, String> {
        let bytes = fs::read(file).map_err(|e| e.to_string())?;
        let (sw, sh, rgba) = decode_any_image_rgba(&bytes)?;
        let canvas = resize_rgba_centered(&rgba, sw, sh, 64, 64, true);
        let png = encode_png_rgba(64, 64, &canvas);
        Ok(format!("data:image/png;base64,{}", BASE64.encode(png)))
    }
}
