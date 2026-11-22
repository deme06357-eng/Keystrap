use std::cmp::Ordering;

pub const VERSION: &str = env!("KEYSTRAP_VERSION");
pub const RAW_VERSION: &str = env!("KEYSTRAP_RAW_VERSION");

pub const NOTIFICATIONS_WEBHOOK: &str = env!("KEYSTRAP_NOTIFICATIONS_WEBHOOK");
pub const CRASH_WEBHOOK: &str = env!("KEYSTRAP_CRASH_WEBHOOK");
pub const FAQ_WEBHOOK: &str = env!("KEYSTRAP_FAQ_WEBHOOK");

pub fn is_public_build() -> bool {
    env!("KEYSTRAP_PUBLIC_BUILD") == "true"
}

pub fn user_agent() -> String {
    format!("Keystrap/{}", VERSION)
}

pub fn updater_user_agent() -> String {
    format!("Keystrap-Updater/{}", VERSION)
}

pub fn parse_parts(v: &str) -> Vec<i32> {
    let trimmed = v.trim().trim_start_matches(['v', 'V']);
    trimmed
        .split('.')
        .map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<i32>().unwrap_or(0)
        })
        .collect()
}

pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let x = parse_parts(a);
    let y = parse_parts(b);
    let len = x.len().max(y.len());
    for i in 0..len {
        let p = *x.get(i).unwrap_or(&0);
        let q = *y.get(i).unwrap_or(&0);
        match p.cmp(&q) {
            Ordering::Equal => continue,
            ord => return ord,
        }
    }
    Ordering::Equal
}

pub fn is_valid_version_tag(tag: &str) -> bool {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    if t.is_empty() {
        return false;
    }
    let parts: Vec<&str> = t.split('.').collect();
    parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}
