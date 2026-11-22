use crate::log;
use crate::version::VERSION;
use crate::webhook::{Notification, NotificationKind, WebhookService};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::env;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, INVALID_HANDLE_VALUE,
    WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    CreateMutexW, ReleaseMutex, WaitForSingleObject,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

const SCHEMES: [&str; 4] = [
    "roblox-player",
    "roblox",
    "roblox-studio",
    "roblox-studio-auth",
];
const BACKUP_KEY: &str = "Software\\Keystrap\\ProtocolBackup";

pub struct Protocol;

impl Protocol {
    fn our_exe() -> String {
        env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("Keystrap.exe"))
            .to_string_lossy()
            .to_string()
    }

    fn our_command() -> String {
        format!("\"{}\" \"%1\"", Self::our_exe())
    }

    pub fn register() -> Result<(), String> {
        let ours = Self::our_command();
        let exe = Self::our_exe();
        for scheme in SCHEMES {
            let scheme_key_path = format!("Software\\Classes\\{}", scheme);
            let cmd_key_path = format!("{}\\shell\\open\\command", scheme_key_path);
            let icon_key_path = format!("{}\\DefaultIcon", scheme_key_path);

            let current = reg_read_sz(HKEY_CURRENT_USER, &cmd_key_path, "");
            if current.as_deref() == Some(ours.as_str()) {
                continue;
            }
            if let Some(ref cur) = current {
                if !cur.is_empty() && !cur.to_ascii_lowercase().contains("keystrap.exe") {
                    let _ = reg_write_sz(HKEY_CURRENT_USER, BACKUP_KEY, scheme, cur);
                }
            }

            let desc = if scheme == "roblox" {
                "URL: Roblox Protocol"
            } else {
                "URL: Roblox Player Protocol"
            };
            reg_write_sz(HKEY_CURRENT_USER, &scheme_key_path, "", desc)?;
            reg_write_sz(HKEY_CURRENT_USER, &scheme_key_path, "URL Protocol", "")?;
            reg_write_sz(HKEY_CURRENT_USER, &icon_key_path, "", &format!("{},0", exe))?;
            reg_write_sz(HKEY_CURRENT_USER, &cmd_key_path, "", &ours)?;
            log::write(format!(
                "Registered Keystrap for {}: links (was: {})",
                scheme,
                current.as_deref().unwrap_or("nothing")
            ));
        }
        Ok(())
    }

    pub fn unregister() -> Result<(), String> {
        for scheme in SCHEMES {
            let scheme_key_path = format!("Software\\Classes\\{}", scheme);
            let cmd_key_path = format!("{}\\shell\\open\\command", scheme_key_path);
            let icon_key_path = format!("{}\\DefaultIcon", scheme_key_path);

            let Some(current) = reg_read_sz(HKEY_CURRENT_USER, &cmd_key_path, "") else {
                continue;
            };
            if !current.to_ascii_lowercase().contains("keystrap.exe") {
                continue;
            }
            if let Some(previous) = reg_read_sz(HKEY_CURRENT_USER, BACKUP_KEY, scheme) {
                let _ = reg_write_sz(HKEY_CURRENT_USER, &cmd_key_path, "", &previous);
                if let Some(prev_exe) = previous
                    .split('"')
                    .find(|s| s.to_ascii_lowercase().ends_with(".exe"))
                {
                    let _ = reg_write_sz(HKEY_CURRENT_USER, &icon_key_path, "", prev_exe);
                }
                log::write(format!("Gave {}: links back to {}", scheme, previous));
            } else {
                reg_delete_tree(HKEY_CURRENT_USER, &scheme_key_path);
                log::write(format!("Removed Keystrap's {}: link handler", scheme));
            }
        }
        Ok(())
    }

    pub fn is_registered() -> bool {
        let cmd_key_path = "Software\\Classes\\roblox-player\\shell\\open\\command";
        reg_read_sz(HKEY_CURRENT_USER, cmd_key_path, "").as_deref()
            == Some(Self::our_command().as_str())
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

fn reg_read_sz(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    unsafe {
        let subkey_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(subkey_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let name_w = to_wide(name);
        let mut buf = vec![0u16; 1024];
        let mut byte_len = (buf.len() * 2) as u32;
        let mut reg_type = REG_VALUE_TYPE::default();
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() {
            return None;
        }
        let u16_len = (byte_len as usize / 2).saturating_sub(1);
        let actual_len = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        Some(String::from_utf16_lossy(&buf[..actual_len]))
    }
}

fn reg_write_sz(root: HKEY, subkey: &str, name: &str, value: &str) -> Result<(), String> {
    unsafe {
        let subkey_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .ok()
        .map_err(|e| e.to_string())?;
        let name_w = to_wide(name);
        let val_w = to_wide(value);
        let bytes = std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2);
        let res = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), 0, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
        res.ok().map_err(|e| e.to_string())
    }
}

fn reg_delete_tree(root: HKEY, subkey: &str) {
    unsafe {
        let subkey_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR::null(), 0, KEY_ALL_ACCESS, &mut hkey).is_ok() {
            let _ = RegDeleteTreeW(hkey, PCWSTR(subkey_w.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

// ==================== LINK PIPE & SINGLE INSTANCE ====================

pub struct LinkPipe;

impl LinkPipe {
    pub const ACTIVATE: &'static str = "activate";

    pub fn name() -> String {
        let user = env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
        format!("Keystrap.Link.{}", user)
    }

    pub fn pipe_path() -> String {
        format!(r"\\.\pipe\{}", Self::name())
    }

    pub fn acquire_single_instance(wait_for_restart: bool) -> (Option<isize>, bool) {
        unsafe {
            let name_w = to_wide(&Self::name());
            let Ok(h) = CreateMutexW(None, true, PCWSTR(name_w.as_ptr())) else {
                return (None, true);
            };
            let err = GetLastError();
            let mut first = err != ERROR_ALREADY_EXISTS;
            if !first && wait_for_restart {
                let wait_res = WaitForSingleObject(h, 15000);
                if wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED {
                    first = true;
                }
            }
            (Some(h.0 as isize), first)
        }
    }

    pub fn send(message: &str) -> bool {
        let path = Self::pipe_path();
        for _ in 0..15 {
            if let Ok(mut f) = OpenOptions::new().write(true).open(&path) {
                if f.write_all(message.as_bytes()).is_ok() {
                    let _ = f.flush();
                    return true;
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
        log::write("Link handoff failed: pipe not available");
        false
    }

    pub fn listen(on_message: impl Fn(String) + Send + 'static) {
        thread::spawn(move || {
            let pipe_w = to_wide(&Self::pipe_path());
            loop {
                unsafe {
                    let h = CreateNamedPipeW(
                        PCWSTR(pipe_w.as_ptr()),
                        PIPE_ACCESS_INBOUND,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                        1,
                        4096,
                        4096,
                        0,
                        None,
                    );
                    if h == INVALID_HANDLE_VALUE {
                        thread::sleep(Duration::from_secs(1));
                        continue;
                    }
                    let connected =
                        ConnectNamedPipe(h, None).is_ok() || GetLastError().0 == 535; // ERROR_PIPE_CONNECTED
                    if connected {
                        let mut file = std::os::windows::io::FromRawHandle::from_raw_handle(
                            h.0 as *mut std::ffi::c_void,
                        );
                        let f: &mut std::fs::File = &mut file;
                        let mut msg = String::new();
                        let _ = f.read_to_string(&mut msg);
                        std::mem::forget(file); // don't let File close handle before DisconnectNamedPipe
                        let _ = DisconnectNamedPipe(h);
                        let _ = CloseHandle(h);
                        if !msg.is_empty() {
                            on_message(msg);
                        }
                    } else {
                        let _ = CloseHandle(h);
                    }
                }
            }
        });
    }
}

// ==================== DISPLAY REFRESH RATE ====================

pub struct Display;

impl Display {
    pub fn primary_refresh_rate() -> i32 {
        unsafe {
            let mut mode = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() {
                if mode.dmDisplayFrequency > 1 {
                    return mode.dmDisplayFrequency as i32;
                }
            }
            0
        }
    }
}

// ==================== MULTI-INSTANCE ROBLOX SINGLETON ====================

static ROBLOX_MUTEX: Lazy<Mutex<Option<isize>>> = Lazy::new(|| Mutex::new(None));

pub struct RobloxSingleton;

impl RobloxSingleton {
    pub fn is_held() -> bool {
        ROBLOX_MUTEX.lock().is_some()
    }

    pub fn hold() -> bool {
        let mut guard = ROBLOX_MUTEX.lock();
        if guard.is_some() {
            return true;
        }
        unsafe {
            let name_w = to_wide("ROBLOX_singletonMutex");
            let Ok(h) = CreateMutexW(None, true, PCWSTR(name_w.as_ptr())) else {
                return false;
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let res = WaitForSingleObject(h, 0);
                if res != WAIT_OBJECT_0 && res != WAIT_ABANDONED {
                    let _ = CloseHandle(h);
                    log::write("Multi-instance: Roblox already holds its window lock; it works after every Roblox window closes");
                    return false;
                }
            }
            *guard = Some(h.0 as isize);
            log::write("Multi-instance: holding Roblox's window lock");
            true
        }
    }

    pub fn release() {
        let mut guard = ROBLOX_MUTEX.lock();
        if let Some(raw) = guard.take() {
            unsafe {
                let h = HANDLE(raw as *mut std::ffi::c_void);
                let _ = ReleaseMutex(h);
                let _ = CloseHandle(h);
            }
            log::write("Multi-instance: released Roblox's window lock");
        }
    }
}

// ==================== NATIVE WIN32 FILE DIALOGS ====================

pub struct FileDialog;

impl FileDialog {
    /// `filter` is pairs separated by `\0` and ending with `\0\0`, e.g. `"Fonts\0*.ttf;*.otf\0\0"`.
    pub fn open_single(hwnd: isize, title: &str, filter: &str) -> Option<PathBuf> {
        unsafe {
            let title_w = to_wide(title);
            let filter_w: Vec<u16> = filter.encode_utf16().collect();
            let mut file_buf = vec![0u16; 4096];
            let mut ofn = OPENFILENAMEW {
                lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: HWND(hwnd as *mut std::ffi::c_void),
                lpstrFilter: PCWSTR(filter_w.as_ptr()),
                lpstrFile: PWSTR(file_buf.as_mut_ptr()),
                nMaxFile: file_buf.len() as u32,
                lpstrTitle: PCWSTR(title_w.as_ptr()),
                Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            if GetOpenFileNameW(&mut ofn).as_bool() {
                let len = file_buf
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(file_buf.len());
                if len > 0 {
                    return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])));
                }
            }
            None
        }
    }

    pub fn open_multiple(hwnd: isize, title: &str, filter: &str) -> Vec<PathBuf> {
        unsafe {
            let title_w = to_wide(title);
            let filter_w: Vec<u16> = filter.encode_utf16().collect();
            let mut file_buf = vec![0u16; 32768];
            let mut ofn = OPENFILENAMEW {
                lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                hwndOwner: HWND(hwnd as *mut std::ffi::c_void),
                lpstrFilter: PCWSTR(filter_w.as_ptr()),
                lpstrFile: PWSTR(file_buf.as_mut_ptr()),
                nMaxFile: file_buf.len() as u32,
                lpstrTitle: PCWSTR(title_w.as_ptr()),
                Flags: OFN_EXPLORER
                    | OFN_FILEMUSTEXIST
                    | OFN_PATHMUSTEXIST
                    | OFN_ALLOWMULTISELECT
                    | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            let mut out = Vec::new();
            if !GetOpenFileNameW(&mut ofn).as_bool() {
                return out;
            }
            // Parse double-null terminated list: either [single_full_path\0\0] or [dir\0file1\0file2\0\0]
            let mut parts = Vec::new();
            let mut start = 0;
            while start < file_buf.len() {
                if file_buf[start] == 0 {
                    break;
                }
                let end = file_buf[start..]
                    .iter()
                    .position(|&c| c == 0)
                    .map(|p| start + p)
                    .unwrap_or(file_buf.len());
                parts.push(String::from_utf16_lossy(&file_buf[start..end]));
                start = end + 1;
            }
            if parts.len() == 1 {
                out.push(PathBuf::from(&parts[0]));
            } else if parts.len() > 1 {
                let dir = PathBuf::from(&parts[0]);
                for name in &parts[1..] {
                    out.push(dir.join(name));
                }
            }
            out
        }
    }
}

// ==================== CRASH REPORTER ====================

static CRASH_ENABLED: AtomicBool = AtomicBool::new(true);
static CRASH_PROFILE: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new(String::new()));

pub struct CrashReporter;

impl CrashReporter {
    pub fn set_enabled(on: bool) {
        CRASH_ENABLED.store(on, Ordering::SeqCst);
    }

    pub fn is_enabled() -> bool {
        CRASH_ENABLED.load(Ordering::SeqCst)
    }

    pub fn set_profile(profile: Option<&str>) {
        *CRASH_PROFILE.lock() = profile.unwrap_or("").to_string();
    }

    pub fn mask(text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut out = text.to_string();
        if let Ok(home) = env::var("USERPROFILE") {
            if !home.is_empty() {
                out = replace_case_insensitive(&out, &home, "%USERPROFILE%");
            }
        }
        if let Ok(user) = env::var("USERNAME") {
            if user.len() > 2 {
                out = replace_case_insensitive(&out, &user, "<user>");
            }
        }
        out
    }

    pub fn build_notification(
        err_type: &str,
        message: &str,
        trace: &str,
        where_str: &str,
        fatal: bool,
    ) -> Notification {
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let profile = CRASH_PROFILE.lock().clone();
        let profile_str = if profile.is_empty() {
            "unknown".to_string()
        } else {
            WebhookService::clip(&Self::mask(&profile), 100)
        };
        let desc = WebhookService::clip(&Self::mask(message).replace('*', "\\*"), 500);
        Notification::new(
            if fatal {
                NotificationKind::MajorCrash
            } else {
                NotificationKind::MinorCrash
            },
            format!(
                "{} in {}: {}",
                if fatal { "Crash" } else { "Error" },
                VERSION,
                err_type
            ),
            desc,
        )
        .field(
            "Where",
            &format!(
                "{}{}",
                where_str,
                if fatal {
                    ", Keystrap closed"
                } else {
                    ", Keystrap kept running"
                }
            ),
        )
        .field("Profile", &profile_str)
        .field("Windows", "Windows 10/11 64-bit")
        .field("Time", &format!("<t:{}:f>", unix))
        .block(Self::mask(trace))
    }

    pub fn install_panic_hook() {
        std::panic::set_hook(Box::new(|info| {
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "Unexpected panic".to_string()
            };
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());
            let full = format!("Panic at {}: {}", loc, msg);
            log::write(format!("Crash (Panic): {}", full));
            if Self::is_enabled() {
                let n = Self::build_notification("Panic", &msg, &full, "Main thread", true);
                let _ = WebhookService::send(&n, Duration::from_secs(6));
            }
        }));
    }
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0;
    while let Some(pos) = lower_h[last..].find(&lower_n) {
        let idx = last + pos;
        out.push_str(&haystack[last..idx]);
        out.push_str(replacement);
        last = idx + needle.len();
    }
    out.push_str(&haystack[last..]);
    out
}
