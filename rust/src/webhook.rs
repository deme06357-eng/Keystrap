use crate::version::{CRASH_WEBHOOK, FAQ_WEBHOOK, NOTIFICATIONS_WEBHOOK};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetSystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    MinorUpdate,
    MajorUpdate,
    MinorFix,
    MajorFix,
    MinorCrash,
    MajorCrash,
    Commits,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub kind: NotificationKind,
    pub title: String,
    pub description: String,
    pub bullets: Vec<String>,
    pub code: Option<String>,
}

impl Notification {
    pub fn new(kind: NotificationKind, title: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            description: description.into(),
            bullets: Vec::new(),
            code: None,
        }
    }

    pub fn field(mut self, name: &str, value: &str) -> Self {
        let v = if value.is_empty() { "-" } else { value };
        self.bullets.push(format!("- **{}**: {}", name, v));
        self
    }

    pub fn block(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }
}

struct Style {
    label: &'static str,
    tag: &'static str,
    header: &'static str,
    footer: &'static str,
}

fn style_for(kind: NotificationKind) -> Style {
    match kind {
        NotificationKind::MinorUpdate => Style {
            label: "Minor update",
            tag: "update",
            header: "Keystrap Changelog",
            footer: "Keystrap Updates",
        },
        NotificationKind::MajorUpdate => Style {
            label: "Major update",
            tag: "update · major",
            header: "Keystrap Changelog",
            footer: "Keystrap Updates",
        },
        NotificationKind::MinorFix => Style {
            label: "Minor fix",
            tag: "fix",
            header: "Keystrap Changelog",
            footer: "Keystrap Fixes",
        },
        NotificationKind::MajorFix => Style {
            label: "Major fix",
            tag: "fix · major",
            header: "Keystrap Changelog",
            footer: "Keystrap Fixes",
        },
        NotificationKind::MinorCrash => Style {
            label: "Minor crash",
            tag: "error",
            header: "Keystrap Status",
            footer: "Keystrap Crashes",
        },
        NotificationKind::MajorCrash => Style {
            label: "Major crash",
            tag: "crash · major",
            header: "Keystrap Status",
            footer: "Keystrap Crashes",
        },
        NotificationKind::Commits => Style {
            label: "Commits",
            tag: "commits",
            header: "Keystrap Changelog",
            footer: "Keystrap Commits",
        },
    }
}

static SOURCE: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new("Keystrap".to_string()));
static LAST_ERROR: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));

pub struct WebhookService;

impl WebhookService {
    pub const ACCENT: u32 = 0xFDE68A;

    pub fn set_source(src: impl Into<String>) {
        *SOURCE.lock() = src.into();
    }

    pub fn last_error() -> Option<String> {
        LAST_ERROR.lock().clone()
    }

    pub fn has_crash_channel() -> bool {
        !CRASH_WEBHOOK.is_empty()
    }

    pub fn label(kind: NotificationKind) -> &'static str {
        style_for(kind).label
    }

    pub fn clip(s: &str, max: usize) -> String {
        if max == 0 {
            return String::new();
        }
        let chars: Vec<char> = s.chars().collect();
        if chars.len() <= max {
            s.to_string()
        } else {
            let mut out: String = chars.into_iter().take(max.saturating_sub(1)).collect();
            out.push('…');
            out
        }
    }

    pub fn user_agent() -> String {
        let s = SOURCE.lock().trim().to_string();
        let s = if s.is_empty() { "Keystrap".to_string() } else { s };
        if let Some(space) = s.rfind(' ') {
            let left = s[..space].replace(' ', "-").replace('/', "-");
            let right = s[space + 1..].replace('/', "-");
            format!("{}/{}", left, right)
        } else {
            s.replace('/', "-")
        }
    }

    fn url_for(kind: NotificationKind) -> &'static str {
        let crash = matches!(kind, NotificationKind::MinorCrash | NotificationKind::MajorCrash);
        if crash && !CRASH_WEBHOOK.is_empty() {
            CRASH_WEBHOOK
        } else {
            NOTIFICATIONS_WEBHOOK
        }
    }

    fn utc_footer_time() -> String {
        let st: SYSTEMTIME = unsafe { GetSystemTime() };
        let yy = st.wYear % 100;
        let am_pm = if st.wHour >= 12 { "PM" } else { "AM" };
        let hour12 = match st.wHour % 12 {
            0 => 12,
            h => h,
        };
        format!(
            "{:02}/{:02}/{:02}, {:02}:{:02} {} UTC",
            st.wMonth, st.wDay, yy, hour12, st.wMinute, am_pm
        )
    }

    pub fn build_payload(n: &Notification) -> Value {
        let style = style_for(n.kind);
        let mut body = format!("`{}`", style.tag);
        if !n.description.is_empty() {
            body.push('\n');
            body.push_str(&n.description);
        }
        if !n.bullets.is_empty() {
            body.push_str("\n\n");
            body.push_str(&n.bullets.join("\n"));
        }
        if let Some(ref code) = n.code {
            if !code.is_empty() {
                let body_chars = body.chars().count();
                let room = 4000usize.saturating_sub(body_chars + 12);
                if room > 200 {
                    let safe_code = code.replace("```", "'''");
                    body.push_str("\n```\n");
                    body.push_str(&Self::clip(&safe_code, room));
                    body.push_str("\n```");
                }
            }
        }

        let embed = json!({
            "author": { "name": style.header },
            "title": Self::clip(&n.title, 256),
            "description": Self::clip(&body, 4096),
            "color": Self::ACCENT,
            "footer": { "text": format!("{} | {}", style.footer, Self::utc_footer_time()) }
        });

        json!({
            "username": "Keystrap",
            "allowed_mentions": { "parse": [] },
            "embeds": [embed]
        })
    }

    pub fn send(n: &Notification, timeout: Duration) -> bool {
        let url = Self::url_for(n.kind);
        if url.is_empty() {
            *LAST_ERROR.lock() = Some("no webhook set up (secrets.json)".to_string());
            return false;
        }
        let payload = Self::build_payload(n);
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        match agent
            .post(url)
            .set("User-Agent", &Self::user_agent())
            .set("Content-Type", "application/json")
            .send_string(&payload.to_string())
        {
            Ok(resp) => {
                let status = resp.status();
                if (200..300).contains(&status) {
                    true
                } else {
                    *LAST_ERROR.lock() = Some(format!("HTTP {}", status));
                    false
                }
            }
            Err(ureq::Error::Status(code, _)) => {
                *LAST_ERROR.lock() = Some(format!("HTTP {}", code));
                false
            }
            Err(e) => {
                *LAST_ERROR.lock() = Some(e.to_string());
                false
            }
        }
    }

    pub fn send_default(n: &Notification) -> bool {
        Self::send(n, Duration::from_secs(15))
    }
}

pub struct FaqPoster;

impl FaqPoster {
    const SPACING_MS: u64 = 600;

    pub fn read_items(raw: Option<&Value>) -> Vec<(String, String)> {
        let mut items = Vec::new();
        if let Some(Value::Array(arr)) = raw {
            for item in arr {
                let q = item.get("q").and_then(|v| v.as_str()).unwrap_or("");
                let a = item.get("a").and_then(|v| v.as_str()).unwrap_or("");
                if !q.is_empty() {
                    items.push((q.to_string(), a.to_string()));
                }
            }
        }
        items
    }

    pub fn post_faq(items: &[(String, String)], id_file: &Path) -> Result<bool, String> {
        if FAQ_WEBHOOK.is_empty() {
            return Err("No FAQ webhook is set up (secrets.json).".to_string());
        }
        if items.is_empty() {
            return Err("There are no FAQ entries to post.".to_string());
        }

        let mut old_ids: Vec<String> = fs::read_to_string(id_file)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();

        let mut ids: Vec<String> = Vec::new();
        let mut edited = false;
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(15))
            .build();

        let res = (|| -> Result<(), String> {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    thread::sleep(Duration::from_millis(Self::SPACING_MS));
                }
                let existing = old_ids.get(i).cloned();
                let payload = Self::item_payload(item);
                let id = Self::post_item(&agent, FAQ_WEBHOOK, existing.as_deref(), &payload)?;
                if existing.as_deref() == Some(id.as_str()) {
                    edited = true;
                }
                ids.push(id);
            }
            while old_ids.len() > ids.len() {
                thread::sleep(Duration::from_millis(Self::SPACING_MS));
                let extra = old_ids.last().unwrap().clone();
                let url = format!("{}/messages/{}", FAQ_WEBHOOK, extra);
                let status = Self::send_with_retry(&agent, "DELETE", &url, None)?;
                if !(200..300).contains(&status.0) && status.0 != 404 {
                    return Err(format!("Discord didn't accept the update (HTTP {}).", status.0));
                }
                old_ids.pop();
            }
            Ok(())
        })();

        let mut saved_lines = ids.clone();
        if old_ids.len() > ids.len() {
            saved_lines.extend_from_slice(&old_ids[ids.len()..]);
        }
        let _ = fs::write(id_file, saved_lines.join("\n"));

        res.map(|_| edited)
    }

    fn post_item(
        agent: &ureq::Agent,
        webhook: &str,
        existing_id: Option<&str>,
        body: &str,
    ) -> Result<String, String> {
        if let Some(id) = existing_id {
            let url = format!("{}/messages/{}", webhook, id);
            let (code, _) = Self::send_with_retry(agent, "PATCH", &url, Some(body))?;
            if (200..300).contains(&code) {
                return Ok(id.to_string());
            }
            if code != 404 {
                return Err(format!("Discord didn't accept the update (HTTP {}).", code));
            }
        }

        let url = format!("{}?wait=true", webhook);
        let (code, text) = Self::send_with_retry(agent, "POST", &url, Some(body))?;
        if !(200..300).contains(&code) {
            return Err(format!("Discord didn't accept the FAQ (HTTP {}).", code));
        }
        let val: Value = serde_json::from_str(&text)
            .map_err(|_| "Couldn't reach Discord. Check your internet connection and try again.".to_string())?;
        let id = val
            .get("id")
            .and_then(|v| {
                v.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        Ok(id)
    }

    fn send_with_retry(
        agent: &ureq::Agent,
        method: &str,
        url: &str,
        body: Option<&str>,
    ) -> Result<(u16, String), String> {
        for attempt in 0..2 {
            let mut req = agent
                .request(method, url)
                .set("User-Agent", &WebhookService::user_agent());
            if body.is_some() {
                req = req.set("Content-Type", "application/json");
            }
            let result = match body {
                Some(b) => req.send_string(b),
                None => req.call(),
            };
            match result {
                Ok(resp) => {
                    let code = resp.status();
                    let text = resp.into_string().unwrap_or_default();
                    return Ok((code, text));
                }
                Err(ureq::Error::Status(429, resp)) if attempt == 0 => {
                    let wait_sec = resp
                        .header("Retry-After")
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(2.0);
                    thread::sleep(Duration::from_secs_f64(wait_sec.max(0.5)));
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    return Ok((code, text));
                }
                Err(_) => {
                    return Err(
                        "Couldn't reach Discord. Check your internet connection and try again."
                            .to_string(),
                    );
                }
            }
        }
        Err("Couldn't reach Discord. Check your internet connection and try again.".to_string())
    }

    fn item_payload(item: &(String, String)) -> String {
        json!({
            "username": "Keystrap",
            "allowed_mentions": { "parse": [] },
            "embeds": [{
                "title": WebhookService::clip(&item.0, 256),
                "description": WebhookService::clip(&item.1, 4000),
                "color": WebhookService::ACCENT
            }]
        })
        .to_string()
    }
}
