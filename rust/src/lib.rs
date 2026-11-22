pub mod bootstrapper;
pub mod crosshairs;
pub mod crypto_zip;
pub mod discord;
pub mod log;
pub mod mods;
pub mod paths;
pub mod playtime;
pub mod protocol;
pub mod roblox_api;
pub mod skies;
pub mod version;
pub mod webhook;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn test_md5_rfc1321_vectors() {
        let mut md5 = crypto_zip::Md5::new();
        md5.update(b"The quick brown fox jumps over the lazy dog");
        let hex: String = md5.finalize().iter().map(|b| format!("{:02x}", b)).collect();
        assert_eq!(hex, "9e107d9d372bb6826bd81d3542a419d6");
    }

    #[test]
    fn test_png_roundtrip_and_resize() {
        let mut rgba = vec![0u8; 16 * 16 * 4];
        for i in 0..(16 * 16) {
            rgba[i * 4] = 255;
            rgba[i * 4 + 1] = 128;
            rgba[i * 4 + 2] = 64;
            rgba[i * 4 + 3] = 255;
        }
        let png = crypto_zip::encode_png_rgba(16, 16, &rgba);
        let (w, h, decoded) = crypto_zip::decode_png_rgba(&png).expect("decode png");
        assert_eq!((w, h), (16, 16));
        assert_eq!(decoded, rgba);

        let resized = crypto_zip::resize_rgba_centered(&decoded, 16, 16, 64, 64, true);
        assert_eq!(resized.len(), 64 * 64 * 4);
    }

    #[test]
    fn test_version_compare() {
        assert_eq!(version::compare_versions("v1.5.7", "1.5.7"), Ordering::Equal);
        assert_eq!(version::compare_versions("v1.5.10", "v1.5.9"), Ordering::Greater);
        assert_eq!(version::compare_versions("v1.4.9", "v1.5.0"), Ordering::Less);
        assert!(version::is_valid_version_tag("v1.5.7"));
        assert!(!version::is_valid_version_tag("Key"));
    }

    #[test]
    fn test_playtime_clean_title() {
        assert_eq!(
            playtime::PlaytimeTracker::clean_title("[UPDATE 5] Blade Ball!"),
            Some("Blade Ball".to_string())
        );
    }

    #[test]
    fn test_roblox_link_parse() {
        let link = "roblox-player:1+launchmode:play+gameinfo:SECRET_TOKEN+placelauncherurl:https%3A%2F%2Fwww.roblox.com%2FGame%2FPlaceLauncher.ashx%3FplaceId%3D123456";
        assert!(roblox_api::RobloxLink::is_link(link));
        let desc = roblox_api::RobloxLink::describe(link);
        assert!(desc.contains("mode play"));
        assert!(desc.contains("place 123456"));
        assert!(desc.contains("gameinfo (hidden)"));
        assert!(!desc.contains("SECRET_TOKEN"));
    }
}

