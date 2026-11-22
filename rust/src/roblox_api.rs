use crate::log;
use crate::version::{self, compare_versions, is_valid_version_tag, user_agent};
use crate::webhook::WebhookService;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct RateLimitedError {
    pub host: String,
    pub wait: Duration,
    pub message: String,
}

impl RateLimitedError {
    pub fn new(host: impl Into<String>, wait: Duration) -> Self {
        let host = host.into();
        let msg = format!(
            "Roblox is getting too many requests from this PC. Wait {}, then try again.",
            RobloxApi::describe(wait)
        );
        Self {
            host,
            wait,
            message: msg,
        }
    }

    pub fn retry_after_secs(&self) -> i64 {
        (self.wait.as_secs_f64().ceil() as i64).max(1)
    }
}

#[derive(Debug, Clone)]
pub enum ApiError {
    RateLimited(RateLimitedError),
    Network(String),
}

impl ApiError {
    pub fn message(&self) -> String {
        match self {
            ApiError::RateLimited(r) => r.message.clone(),
            ApiError::Network(s) => s.clone(),
        }
    }
}

static BLOCKED_UNTIL: Lazy<Mutex<HashMap<String, Instant>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub struct RobloxApi;

impl RobloxApi {
    const ATTEMPTS: u32 = 4;
    const MAX_WAIT: Duration = Duration::from_secs(30);

    pub fn describe(wait: Duration) -> String {
        let s = (wait.as_secs_f64().ceil() as i64).max(1);
        if s < 120 {
            format!("{} {}", s, if s == 1 { "second" } else { "seconds" })
        } else {
            let mins = ((s as f64) / 60.0).ceil() as i64;
            format!("{} minutes", mins)
        }
    }

    fn blocked_for(host: &str) -> Option<Duration> {
        let map = BLOCKED_UNTIL.lock();
        let key = host.to_ascii_lowercase();
        if let Some(&until) = map.get(&key) {
            let now = Instant::now();
            if until > now {
                return Some(until.duration_since(now));
            }
        }
        None
    }

    pub fn get_string(url_str: &str, timeout: Duration) -> Result<String, ApiError> {
        let parsed = url::Url::parse(url_str).map_err(|e| ApiError::Network(e.to_string()))?;
        let host = parsed.host_str().unwrap_or("roblox.com").to_string();

        if let Some(left) = Self::blocked_for(&host) {
            return Err(ApiError::RateLimited(RateLimitedError::new(host, left)));
        }

        let agent = ureq::AgentBuilder::new().timeout(timeout).build();

        for attempt in 1..=Self::ATTEMPTS {
            let resp = agent.get(url_str).set("User-Agent", &user_agent()).call();
            let wait = match resp {
                Ok(r) => {
                    return r.into_string().map_err(|e| ApiError::Network(e.to_string()));
                }
                Err(ureq::Error::Status(429, r)) => {
                    r.header("Retry-After")
                        .and_then(|h| h.parse::<u64>().ok())
                        .map(Duration::from_secs)
                        .unwrap_or_else(|| Duration::from_secs(1u64 << (attempt - 1)))
                }
                Err(e) => return Err(ApiError::Network(e.to_string())),
            };

            BLOCKED_UNTIL
                .lock()
                .insert(host.to_ascii_lowercase(), Instant::now() + wait);

            let retry = attempt < Self::ATTEMPTS && wait <= Self::MAX_WAIT;
            log::write(format!(
                "{} is rate limiting Keystrap (429){}",
                host,
                if retry {
                    format!("; retrying in {}", Self::describe(wait))
                } else {
                    format!("; giving up for {}", Self::describe(wait))
                }
            ));
            if !retry {
                return Err(ApiError::RateLimited(RateLimitedError::new(host, wait)));
            }
            thread::sleep(wait);
        }

        Err(ApiError::Network("Request failed".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct GameCreatorIcon {
    pub creator: Option<String>,
    pub icon: Option<String>,
}

struct GamesState {
    cache: HashMap<i64, GameCreatorIcon>,
    retry_after: HashMap<i64, Instant>,
    loading: HashSet<i64>,
}

static GAMES_STATE: Lazy<Mutex<GamesState>> = Lazy::new(|| {
    Mutex::new(GamesState {
        cache: HashMap::new(),
        retry_after: HashMap::new(),
        loading: HashSet::new(),
    })
});

pub struct RobloxGames;

impl RobloxGames {
    pub fn get(universe: i64, on_loaded: Arc<dyn Fn() + Send + Sync + 'static>) -> Option<GameCreatorIcon> {
        if universe <= 0 {
            return None;
        }
        {
            let mut st = GAMES_STATE.lock();
            if let Some(info) = st.cache.get(&universe) {
                return Some(info.clone());
            }
            if let Some(&until) = st.retry_after.get(&universe) {
                if Instant::now() < until {
                    return None;
                }
            }
            if !st.loading.insert(universe) {
                return None;
            }
        }

        thread::spawn(move || {
            let mut info = GameCreatorIcon::default();
            let games_url = format!("https://games.roblox.com/v1/games?universeIds={}", universe);
            match RobloxApi::get_string(&games_url, Duration::from_secs(15)) {
                Ok(body) => {
                    if let Ok(val) = serde_json::from_str::<Value>(&body) {
                        if let Some(creator) = val
                            .get("data")
                            .and_then(|d| d.as_array())
                            .and_then(|a| a.first())
                            .and_then(|g| g.get("creator"))
                            .and_then(|c| c.get("name"))
                            .and_then(|n| n.as_str())
                        {
                            info.creator = Some(creator.to_string());
                        }
                    }
                }
                Err(e) => log::write(format!(
                    "Couldn't look up the creator of universe {}: {}",
                    universe,
                    e.message()
                )),
            }

            let thumb_url = format!(
                "https://thumbnails.roblox.com/v1/games/icons?universeIds={}&size=512x512&format=Png&isCircular=false",
                universe
            );
            match RobloxApi::get_string(&thumb_url, Duration::from_secs(15)) {
                Ok(body) => {
                    if let Ok(val) = serde_json::from_str::<Value>(&body) {
                        if let Some(icon) = val
                            .get("data")
                            .and_then(|d| d.as_array())
                            .and_then(|a| a.first())
                            .and_then(|g| g.get("imageUrl"))
                            .and_then(|n| n.as_str())
                        {
                            info.icon = Some(icon.to_string());
                        }
                    }
                }
                Err(e) => log::write(format!(
                    "Couldn't look up the icon of universe {}: {}",
                    universe,
                    e.message()
                )),
            }

            {
                let mut st = GAMES_STATE.lock();
                st.loading.remove(&universe);
                if info.icon.is_some() {
                    st.cache.insert(universe, info);
                    st.retry_after.remove(&universe);
                } else {
                    st.retry_after
                        .insert(universe, Instant::now() + Duration::from_secs(60));
                }
            }
            on_loaded();
        });

        None
    }
}

pub struct RobloxLink;

impl RobloxLink {
    pub fn is_link(arg: &str) -> bool {
        let lower = arg.to_ascii_lowercase();
        lower.starts_with("roblox-player:") || lower.starts_with("roblox:")
    }

    pub fn is_studio_link(arg: &str) -> bool {
        let lower = arg.to_ascii_lowercase();
        lower.starts_with("roblox-studio:") || lower.starts_with("roblox-studio-auth:")
    }

    pub fn parse(link: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if !link.to_ascii_lowercase().starts_with("roblox-player:") {
            return out;
        }
        let body = &link["roblox-player:".len()..];
        for part in body.split('+') {
            if let Some(colon) = part.find(':') {
                if colon > 0 {
                    out.push((part[..colon].to_string(), part[colon + 1..].to_string()));
                }
            }
        }
        out
    }

    pub fn describe(link: &str) -> String {
        if link.to_ascii_lowercase().starts_with("roblox:") {
            return "roblox: deep link".to_string();
        }
        let pairs = Self::parse(link);
        let mut parts = Vec::new();
        for (k, v) in &pairs {
            if k.eq_ignore_ascii_case("launchmode") {
                parts.push(format!("mode {}", v));
            } else if k.eq_ignore_ascii_case("placelauncherurl") {
                let decoded = url::form_urlencoded::parse(v.as_bytes())
                    .map(|(k, val)| format!("{}={}", k, val))
                    .collect::<Vec<_>>()
                    .join("&");
                let unescaped = percent_decode(v);
                for candidate in [&unescaped, &decoded] {
                    if let Some(pid) = extract_place_id(candidate) {
                        parts.push(format!("place {}", pid));
                        break;
                    }
                }
            }
        }
        let keys: Vec<String> = pairs
            .iter()
            .map(|(k, _)| {
                if k.eq_ignore_ascii_case("gameinfo") {
                    format!("{} (hidden)", k)
                } else {
                    k.clone()
                }
            })
            .collect();
        parts.push(format!("parameters: {}", keys.join(", ")));
        parts.join("; ")
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn extract_place_id(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    for pat in ["?placeid=", "&placeid="] {
        if let Some(pos) = lower.find(pat) {
            let start = pos + pat.len();
            let digits: String = s[start..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                return Some(digits);
            }
        }
    }
    None
}

pub struct UpdateCheck;

impl UpdateCheck {
    const RELEASES_URL: &'static str =
        "https://api.github.com/repos/deme06357-eng/Keystrap/releases?per_page=30";

    pub fn newer_version(feed_file: Option<&str>) -> Result<Option<String>, String> {
        let text = if let Some(file) = feed_file {
            fs::read_to_string(file).map_err(|e| e.to_string())?
        } else {
            let agent = ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(10))
                .build();
            agent
                .get(Self::RELEASES_URL)
                .set("User-Agent", &WebhookService::user_agent())
                .call()
                .map_err(|e| e.to_string())?
                .into_string()
                .map_err(|e| e.to_string())?
        };

        let val: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let arr = match val.as_array() {
            Some(a) => a,
            None => return Ok(None),
        };

        let mut best_ver = version::VERSION.to_string();
        let mut newest: Option<String> = None;

        for rel in arr {
            if !Self::is_installable(rel) {
                continue;
            }
            if let Some(tag) = rel.get("tag_name").and_then(|v| v.as_str()) {
                let tag = tag.trim();
                if compare_versions(tag, &best_ver).is_gt() {
                    best_ver = tag.to_string();
                    newest = Some(tag.to_string());
                }
            }
        }

        Ok(newest)
    }

    fn is_installable(rel: &Value) -> bool {
        let tag = match rel.get("tag_name").and_then(|v| v.as_str()) {
            Some(t) if is_valid_version_tag(t) => t,
            _ => return false,
        };
        let _ = tag;
        if rel.get("draft").and_then(|v| v.as_bool()) == Some(true) {
            return false;
        }
        if rel.get("prerelease").and_then(|v| v.as_bool()) == Some(true) {
            return false;
        }
        if let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) {
            assets.iter().any(|a| {
                if let Some(name) = a.get("name").and_then(|v| v.as_str()) {
                    name.eq_ignore_ascii_case("Keystrap.zip")
                        || name.eq_ignore_ascii_case("Keystrap.exe")
                } else {
                    false
                }
            })
        } else {
            false
        }
    }
}
