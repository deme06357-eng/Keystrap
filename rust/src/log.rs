use crate::paths::LOGS_DIR;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::fs::{self, OpenOptions};
use std::io::Write;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

static LOG_GATE: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new("keystrap".to_string()));

pub fn set_log_prefix(prefix: &str) {
    *LOG_GATE.lock() = prefix.to_string();
}

pub fn local_now() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

pub fn write(message: impl AsRef<str>) {
    let msg = message.as_ref();
    let prefix = LOG_GATE.lock().clone();
    let st = local_now();
    let date_str = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
    let time_str = format!(
        "{:02}:{:02}:{:02}.{:03}",
        st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    );
    let _ = fs::create_dir_all(&*LOGS_DIR);
    let file_path = LOGS_DIR.join(format!("{}-{}.log", prefix, date_str));
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(file_path) {
        let _ = writeln!(file, "{}  {}", time_str, msg);
    }
}
