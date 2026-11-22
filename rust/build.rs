use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=../version.txt");
    println!("cargo:rerun-if-changed=../secrets.json");
    println!("cargo:rerun-if-changed=../keystrap.html");
    println!("cargo:rerun-if-changed=../app/keystrap.ico");
    println!("cargo:rerun-if-env-changed=KEYSTRAP_PUBLIC_BUILD");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root_dir = manifest_dir.parent().unwrap();

    // 1. Read version.txt
    let version_path = root_dir.join("version.txt");
    let raw_version = fs::read_to_string(&version_path)
        .unwrap_or_else(|_| "1.5.7".to_string())
        .lines()
        .next()
        .unwrap_or("1.5.7")
        .trim()
        .trim_start_matches('v')
        .to_string();

    let display_version = format!("v{}", raw_version);
    println!("cargo:rustc-env=KEYSTRAP_RAW_VERSION={}", raw_version);
    println!("cargo:rustc-env=KEYSTRAP_VERSION={}", display_version);

    // 2. Read secrets.json
    let public_build = env::var("KEYSTRAP_PUBLIC_BUILD")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let secrets_path = root_dir.join("secrets.json");
    let (mut notif_wh, mut crash_wh, mut faq_wh) = (String::new(), String::new(), String::new());
    if let Ok(content) = fs::read_to_string(&secrets_path) {
        let trimmed = content.trim_start_matches('\u{feff}');
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            notif_wh = val
                .get("notificationsWebhook")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            crash_wh = val
                .get("crashWebhook")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !public_build {
                faq_wh = val
                    .get("faqWebhook")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
            }
        }
    }

    println!("cargo:rustc-env=KEYSTRAP_NOTIFICATIONS_WEBHOOK={}", notif_wh);
    println!("cargo:rustc-env=KEYSTRAP_CRASH_WEBHOOK={}", crash_wh);
    println!("cargo:rustc-env=KEYSTRAP_FAQ_WEBHOOK={}", faq_wh);
    println!(
        "cargo:rustc-env=KEYSTRAP_PUBLIC_BUILD={}",
        if public_build { "true" } else { "false" }
    );

    // 3. Embed Windows icon and version metadata (Updater checks ProductName == "Keystrap" and ProductVersion)
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() == "windows" {
        let mut res = winres::WindowsResource::new();
        let ico_path = root_dir.join("app").join("keystrap.ico");
        if ico_path.exists() {
            res.set_icon(ico_path.to_str().unwrap());
        }
        let parts: Vec<u64> = raw_version
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect();
        let major = *parts.first().unwrap_or(&1);
        let minor = *parts.get(1).unwrap_or(&0);
        let patch = *parts.get(2).unwrap_or(&0);
        let ver_u64 = (major << 48) | (minor << 32) | (patch << 16);

        res.set_version_info(winres::VersionInfo::FILEVERSION, ver_u64);
        res.set_version_info(winres::VersionInfo::PRODUCTVERSION, ver_u64);
        res.set("ProductName", "Keystrap");
        res.set("FileDescription", "Keystrap");
        res.set("FileVersion", &format!("{}.0", raw_version));
        res.set("ProductVersion", &display_version);
        let _ = res.compile();
    }
}
