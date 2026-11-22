use crate::log;
use crate::paths::{roblox_logs_dir, DATA_DIR, PLAYTIME_FILE};
use crate::roblox_api::RobloxApi;
use crate::version::VERSION;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MIN_SESSION_MS: i64 = 10_000;
const CATCH_UP_SECS: u64 = 30 * 60;
pub const TOP_GAMES: usize = 10;

const LEAVE_MARKERS: [&str; 3] = [
    "[flog::network] time to disconnect replication data",
    "[flog::singlesurfaceapp] leaveugcgameinternal",
    "[flog::network] connection lost",
];

#[derive(Debug, Clone)]
pub struct Session {
    pub universe: i64,
    pub place: i64,
    pub job_id: String,
    pub server: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Debug, Clone)]
pub struct LiveGame {
    pub title: Option<String>,
    pub place: i64,
    pub universe: i64,
    pub start_ms: i64,
}

#[derive(Debug, Clone)]
pub struct ServerRef {
    pub place: i64,
    pub job_id: String,
    pub title: Option<String>,
}

struct LogState {
    pos: u64,
    open: Option<Session>,
    last_stamp_ms: i64,
    live: bool,
}

struct Inner {
    sessions: Vec<Session>,
    recorded: HashSet<String>,
    titles: HashMap<String, String>,
    place_universe: HashMap<i64, i64>,
    logs: HashMap<String, LogState>,
    resolving: HashSet<i64>,
    regions: HashMap<String, String>,
    resolving_regions: HashSet<String>,
    started_sys: SystemTime,
    was_playing: bool,
    last_title_retry: Instant,
}

pub struct PlaytimeTracker {
    inner: Arc<Mutex<Inner>>,
    changed: Arc<dyn Fn() + Send + Sync + 'static>,
}

impl PlaytimeTracker {
    pub fn new(changed: Arc<dyn Fn() + Send + Sync + 'static>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                sessions: Vec::new(),
                recorded: HashSet::new(),
                titles: HashMap::new(),
                place_universe: HashMap::new(),
                logs: HashMap::new(),
                resolving: HashSet::new(),
                regions: HashMap::new(),
                resolving_regions: HashSet::new(),
                started_sys: SystemTime::now(),
                was_playing: false,
                last_title_retry: Instant::now(),
            })),
            changed,
        }
    }

    pub fn load_from_disk(&self) {
        let mut guard = self.inner.lock();
        if !PLAYTIME_FILE.exists() {
            log::write(format!(
                "Playtime: no history file yet at {}",
                PLAYTIME_FILE.display()
            ));
            return;
        }
        match Self::read_from_disk_inner(&mut guard) {
            Ok(()) => {
                log::write(format!(
                    "Playtime: loaded {} sessions, {} titles",
                    guard.sessions.len(),
                    guard.titles.len()
                ));
            }
            Err(e) => {
                log::write(format!("playtime.json couldn't be read, starting fresh: {}", e));
                let bad = PLAYTIME_FILE.with_extension("json.bad");
                let _ = fs::copy(&*PLAYTIME_FILE, bad);
            }
        }
    }

    pub fn resolve_missing_titles(&self) {
        let places: Vec<i64> = {
            let guard = self.inner.lock();
            let mut set = Vec::new();
            for s in &guard.sessions {
                if Self::title_of(&guard, s).is_none() && !set.contains(&s.place) {
                    set.push(s.place);
                }
            }
            set
        };
        for place in places {
            self.resolve_title(place);
        }
    }

    pub fn clean_title(raw: &str) -> Option<String> {
        if raw.trim().is_empty() {
            return None;
        }
        // Strip bracketed tags like [UPDATE 5] or (NEW!) up to 40 chars
        let mut s = strip_bracketed_tags(raw);
        // Replace non-standard symbols / emoji with spaces
        s = s
            .chars()
            .map(|c| {
                if c.is_control()
                    || matches!(c as u32, 0x20E3 | 0xFE0E | 0xFE0F | 0x2000..=0x33FF | 0x1F000..=0x1FFFF)
                {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        // Trim stray edge punctuation
        let is_edge_punct = |c: char| -> bool {
            c.is_whitespace()
                || matches!(
                    c,
                    '-' | '–' | '—' | '|' | '•' | '·' | '~' | ':' | '!' | '*' | '_' | '.' | ',' | '/' | '\\' | '+'
                )
        };
        let trimmed = s.trim_matches(is_edge_punct);
        let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            Some(raw.trim().to_string())
        } else {
            Some(collapsed)
        }
    }

    pub fn poll(&self) {
        let running = is_process_running("RobloxPlayerBeta.exe");
        let logs_dir = roblox_logs_dir();

        let mut any = false;
        let mut to_resolve_titles = Vec::new();
        let mut to_resolve_regions = Vec::new();

        {
            let mut guard = self.inner.lock();
            let cutoff = guard
                .started_sys
                .checked_sub(Duration::from_secs(CATCH_UP_SECS))
                .unwrap_or(SystemTime::UNIX_EPOCH);

            if logs_dir.exists() {
                if let Ok(entries) = fs::read_dir(&logs_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let fname = match path.file_name().and_then(|n| n.to_str()) {
                            Some(n) => n.to_string(),
                            None => continue,
                        };
                        let lower = fname.to_ascii_lowercase();
                        if !lower.contains("_player_")
                            || !lower.ends_with(".log")
                            || lower.contains("crashhandler")
                        {
                            continue;
                        }
                        let meta = match fs::metadata(&path) {
                            Ok(m) => m,
                            Err(_) => continue,
                        };
                        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        let key = path.to_string_lossy().to_ascii_lowercase();

                        if !guard.logs.contains_key(&key) {
                            if mtime < cutoff {
                                continue;
                            }
                            guard.logs.insert(
                                key.clone(),
                                LogState {
                                    pos: 0,
                                    open: None,
                                    last_stamp_ms: 0,
                                    live: false,
                                },
                            );
                        }

                        let file_len = meta.len();
                        let (read_any, new_titles, new_regions) =
                            Self::read_new_lines(&mut guard, &path, &key, file_len);
                        any |= read_any;
                        to_resolve_titles.extend(new_titles);
                        to_resolve_regions.extend(new_regions);

                        let has_open = guard.logs.get(&key).and_then(|s| s.open.as_ref()).is_some();
                        if has_open {
                            if is_held_open(&path) {
                                if let Some(st) = guard.logs.get_mut(&key) {
                                    st.live = true;
                                }
                            } else {
                                let end_ms = Self::end_time_ms(&guard, &path, &key);
                                any |= Self::close_session(&mut guard, &key, end_ms);
                            }
                        }
                    }
                }
            }

            if !running {
                let open_keys: Vec<String> = guard
                    .logs
                    .iter()
                    .filter_map(|(k, v)| if v.open.is_some() { Some(k.clone()) } else { None })
                    .collect();
                for k in open_keys {
                    let p = PathBuf::from(&k);
                    let end_ms = Self::end_time_ms(&guard, &p, &k);
                    any |= Self::close_session(&mut guard, &k, end_ms);
                }
            }

            if guard.last_title_retry.elapsed() > Duration::from_secs(60) {
                guard.last_title_retry = Instant::now();
                for s in &guard.sessions {
                    if Self::title_of(&guard, s).is_none() && !to_resolve_titles.contains(&s.place)
                    {
                        to_resolve_titles.push(s.place);
                    }
                }
            }

            let playing = guard.logs.values().any(|s| s.open.is_some());
            if any || playing != guard.was_playing {
                guard.was_playing = playing;
                any = true;
            }
        }

        for place in to_resolve_titles {
            self.resolve_title(place);
        }
        for ip in to_resolve_regions {
            self.resolve_region(ip);
        }
        if any {
            (self.changed)();
        }
    }

    fn end_time_ms(guard: &Inner, path: &Path, key: &str) -> i64 {
        let Some(st) = guard.logs.get(key) else {
            return now_utc_ms();
        };
        let end = if st.live {
            now_utc_ms()
        } else {
            fs::metadata(path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
        };
        end.max(st.last_stamp_ms)
    }

    fn read_new_lines(
        guard: &mut Inner,
        path: &Path,
        key: &str,
        file_len: u64,
    ) -> (bool, Vec<i64>, Vec<String>) {
        let mut new_titles = Vec::new();
        let mut new_regions = Vec::new();

        let pos = {
            let st = guard.logs.get_mut(key).unwrap();
            if file_len < st.pos {
                st.pos = 0;
            }
            if file_len <= st.pos {
                return (false, new_titles, new_regions);
            }
            st.pos
        };

        let text = {
            // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE = 1 | 2 | 4 = 7
            let mut file = match fs::OpenOptions::new()
                .read(true)
                .share_mode(7)
                .open(path)
            {
                Ok(f) => f,
                Err(_) => return (false, new_titles, new_regions),
            };
            if file.seek(SeekFrom::Start(pos)).is_err() {
                return (false, new_titles, new_regions);
            }
            let to_read = (file_len - pos) as usize;
            let mut buf = vec![0u8; to_read];
            let mut got = 0;
            while got < to_read {
                match file.read(&mut buf[got..]) {
                    Ok(0) => break,
                    Ok(n) => got += n,
                    Err(_) => break,
                }
            }
            if got == 0 {
                return (false, new_titles, new_regions);
            }
            let Some(last_nl) = buf[..got].iter().rposition(|&b| b == b'\n') else {
                return (false, new_titles, new_regions);
            };
            if let Some(st) = guard.logs.get_mut(key) {
                st.pos += (last_nl + 1) as u64;
            }
            String::from_utf8_lossy(&buf[..=last_nl]).to_string()
        };

        let mut any = false;
        for raw in text.split('\n') {
            let line = raw.trim_start_matches('\u{feff}').trim_end_matches('\r');
            let Some(when_ms) = parse_iso_timestamp_ms(line) else {
                continue;
            };
            if let Some(st) = guard.logs.get_mut(key) {
                st.last_stamp_ms = when_ms;
            }

            if let Some((job_id, place)) = parse_join_line(line) {
                if guard.logs.get(key).and_then(|s| s.open.as_ref()).is_some() {
                    Self::close_session(guard, key, when_ms);
                }
                let universe = guard.place_universe.get(&place).copied().unwrap_or(0);
                let sess = Session {
                    universe,
                    place,
                    job_id,
                    server: None,
                    start_ms: when_ms,
                    end_ms: when_ms,
                };
                if let Some(st) = guard.logs.get_mut(key) {
                    st.open = Some(sess);
                }
                new_titles.push(place);
                any = true;
                continue;
            }

            if let Some((place, universe)) = parse_universe_line(line) {
                guard.place_universe.insert(place, universe);
                if let Some(st) = guard.logs.get_mut(key) {
                    if let Some(ref mut open) = st.open {
                        if open.place == place && open.universe != universe {
                            open.universe = universe;
                            new_titles.push(place);
                            any = true;
                        }
                    }
                }
                continue;
            }

            if let Some(ip) = parse_server_line(line) {
                if let Some(st) = guard.logs.get_mut(key) {
                    if let Some(ref mut open) = st.open {
                        open.server = Some(ip.clone());
                        new_regions.push(ip);
                        any = true;
                    }
                }
                continue;
            }

            let lower = line.to_ascii_lowercase();
            if LEAVE_MARKERS.iter().any(|m| lower.contains(m)) {
                if guard.logs.get(key).and_then(|s| s.open.as_ref()).is_some() {
                    any |= Self::close_session(guard, key, when_ms);
                }
            }
        }

        (any, new_titles, new_regions)
    }

    fn close_session(guard: &mut Inner, key: &str, end_ms: i64) -> bool {
        let sess = match guard.logs.get_mut(key).and_then(|st| st.open.take()) {
            Some(s) => s,
            None => return false,
        };
        let mut s = sess;
        s.end_ms = end_ms;
        if s.end_ms - s.start_ms < MIN_SESSION_MS {
            return true;
        }
        let rec_key = format!("{}|{}", s.job_id, s.start_ms);
        if !guard.recorded.insert(rec_key) {
            return true;
        }
        if s.universe == 0 {
            if let Some(&u) = guard.place_universe.get(&s.place) {
                s.universe = u;
            }
        }
        let title_str = Self::title_of(guard, &s).unwrap_or_else(|| format!("place {}", s.place));
        let mins = (s.end_ms - s.start_ms) / 60_000;
        log::write(format!("Playtime: {} for {} min", title_str, mins));
        guard.sessions.push(s);
        Self::save_inner(guard);
        true
    }

    fn universe_of(guard: &Inner, s: &Session) -> i64 {
        if s.universe > 0 {
            s.universe
        } else {
            guard.place_universe.get(&s.place).copied().unwrap_or(0)
        }
    }

    fn game_key(guard: &Inner, s: &Session) -> String {
        let u = Self::universe_of(guard, s);
        if u > 0 {
            format!("u{}", u)
        } else {
            format!("p{}", s.place)
        }
    }

    fn title_of(guard: &Inner, s: &Session) -> Option<String> {
        let u = Self::universe_of(guard, s);
        if u > 0 {
            guard.titles.get(&format!("u{}", u)).cloned()
        } else {
            None
        }
    }

    fn resolve_title(&self, place: i64) {
        let mut universe = {
            let mut guard = self.inner.lock();
            let u = guard.place_universe.get(&place).copied().unwrap_or(0);
            if u > 0 && guard.titles.contains_key(&format!("u{}", u)) {
                return;
            }
            if !guard.resolving.insert(place) {
                return;
            }
            u
        };

        let inner = Arc::clone(&self.inner);
        let changed = Arc::clone(&self.changed);
        thread::spawn(move || {
            let res = (|| -> Result<bool, String> {
                if universe == 0 {
                    let url = format!(
                        "https://apis.roblox.com/universes/v1/places/{}/universe",
                        place
                    );
                    let body = RobloxApi::get_string(&url, Duration::from_secs(15))
                        .map_err(|e| e.message())?;
                    let val: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
                    universe = val
                        .get("universeId")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if universe <= 0 {
                        return Ok(false);
                    }
                    inner.lock().place_universe.insert(place, universe);
                }

                let has_title = inner.lock().titles.contains_key(&format!("u{}", universe));
                if !has_title {
                    let url = format!("https://games.roblox.com/v1/games?universeIds={}", universe);
                    let body = RobloxApi::get_string(&url, Duration::from_secs(15))
                        .map_err(|e| e.message())?;
                    let val: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
                    let name = val
                        .get("data")
                        .and_then(|d| d.as_array())
                        .and_then(|a| a.first())
                        .and_then(|g| g.get("name"))
                        .and_then(|n| n.as_str());
                    if let Some(n) = name {
                        if let Some(clean) = Self::clean_title(n) {
                            inner.lock().titles.insert(format!("u{}", universe), clean);
                        }
                    } else {
                        return Ok(false);
                    }
                }
                Ok(true)
            })();

            {
                let mut guard = inner.lock();
                guard.resolving.remove(&place);
                if matches!(res, Ok(true)) {
                    Self::save_inner(&mut guard);
                } else if let Err(ref e) = res {
                    log::write(format!(
                        "Playtime: couldn't look up the name of place {}: {}",
                        place, e
                    ));
                }
            }
            if matches!(res, Ok(true)) {
                changed();
            }
        });
    }

    fn resolve_region(&self, ip: String) {
        {
            let mut guard = self.inner.lock();
            if guard.regions.contains_key(&ip) || !guard.resolving_regions.insert(ip.clone()) {
                return;
            }
        }
        let inner = Arc::clone(&self.inner);
        let changed = Arc::clone(&self.changed);
        thread::spawn(move || {
            let url = format!("https://ipinfo.io/{}/json", ip);
            match RobloxApi::get_string(&url, Duration::from_secs(15)) {
                Ok(body) => {
                    if let Ok(val) = serde_json::from_str::<Value>(&body) {
                        let mut parts = Vec::new();
                        for k in ["city", "region", "country"] {
                            if let Some(s) = val.get(k).and_then(|v| v.as_str()) {
                                if !s.is_empty() && !parts.contains(&s.to_string()) {
                                    parts.push(s.to_string());
                                }
                            }
                        }
                        if !parts.is_empty() {
                            let place = parts.join(", ");
                            log::write(format!("Roblox server {} is in {}", ip, place));
                            inner.lock().regions.insert(ip.clone(), place);
                            changed();
                        }
                    }
                }
                Err(e) => {
                    log::write(format!(
                        "Couldn't look up where Roblox server {} is: {}",
                        ip,
                        e.message()
                    ));
                }
            }
            inner.lock().resolving_regions.remove(&ip);
        });
    }

    pub fn current_game(&self) -> Option<LiveGame> {
        let guard = self.inner.lock();
        let best = guard
            .logs
            .values()
            .filter_map(|st| st.open.as_ref())
            .max_by_key(|s| s.start_ms)?;
        Some(LiveGame {
            title: Self::title_of(&guard, best),
            place: best.place,
            universe: Self::universe_of(&guard, best),
            start_ms: best.start_ms,
        })
    }

    pub fn last_server(&self) -> Option<ServerRef> {
        let guard = self.inner.lock();
        let s = guard
            .logs
            .values()
            .filter_map(|st| st.open.as_ref())
            .max_by_key(|s| s.start_ms)
            .or_else(|| guard.sessions.iter().max_by_key(|s| s.end_ms))?;
        if s.job_id.is_empty() || s.place <= 0 {
            return None;
        }
        Some(ServerRef {
            place: s.place,
            job_id: s.job_id.clone(),
            title: Self::title_of(&guard, s),
        })
    }

    pub fn snapshot(&self) -> Value {
        let guard = self.inner.lock();
        let mut grouped: HashMap<String, Vec<&Session>> = HashMap::new();
        for s in &guard.sessions {
            grouped
                .entry(Self::game_key(&guard, s))
                .or_default()
                .push(s);
        }

        struct GameSummary {
            id: String,
            title: String,
            place_id: i64,
            seconds: i64,
            sessions: usize,
            last_played: i64,
        }

        let mut all: Vec<GameSummary> = grouped
            .into_iter()
            .map(|(k, list)| {
                let last = list.iter().max_by_key(|s| s.end_ms).unwrap();
                let secs: i64 = list
                    .iter()
                    .map(|s| ((s.end_ms - s.start_ms) / 1000).max(0))
                    .sum();
                GameSummary {
                    id: k,
                    title: Self::title_of(&guard, last)
                        .unwrap_or_else(|| format!("Place {}", last.place)),
                    place_id: last.place,
                    seconds: secs,
                    sessions: list.len(),
                    last_played: last.end_ms,
                }
            })
            .collect();

        all.sort_by(|a, b| b.seconds.cmp(&a.seconds));

        let total_seconds: i64 = all.iter().map(|g| g.seconds).sum();
        let game_count = all.len();
        let session_count: usize = all.iter().map(|g| g.sessions).sum();

        let games: Vec<Value> = all
            .into_iter()
            .take(TOP_GAMES)
            .map(|g| {
                json!({
                    "id": g.id,
                    "title": g.title,
                    "placeId": g.place_id,
                    "seconds": g.seconds,
                    "sessions": g.sessions,
                    "lastPlayed": g.last_played,
                })
            })
            .collect();

        let current: Vec<Value> = guard
            .logs
            .values()
            .filter_map(|st| st.open.as_ref())
            .map(|open| {
                let region = open
                    .server
                    .as_ref()
                    .and_then(|ip| guard.regions.get(ip).cloned());
                json!({
                    "title": Self::title_of(&guard, open).unwrap_or_else(|| format!("Place {}", open.place)),
                    "placeId": open.place,
                    "start": open.start_ms,
                    "server": open.server,
                    "region": region,
                })
            })
            .collect();

        let recent = guard
            .logs
            .values()
            .filter_map(|st| st.open.as_ref())
            .max_by_key(|s| s.start_ms)
            .or_else(|| guard.sessions.iter().max_by_key(|s| s.end_ms))
            .filter(|s| !s.job_id.is_empty() && s.place > 0)
            .map(|s| {
                json!({
                    "placeId": s.place,
                    "title": Self::title_of(&guard, s),
                })
            });

        json!({
            "type": "playtime",
            "games": games,
            "current": current,
            "totalSeconds": total_seconds,
            "gameCount": game_count,
            "sessionCount": session_count,
            "lastServer": recent,
        })
    }

    fn read_from_disk_inner(guard: &mut Inner) -> Result<(), String> {
        if !PLAYTIME_FILE.exists() {
            return Ok(());
        }
        let text = fs::read_to_string(&*PLAYTIME_FILE).map_err(|e| e.to_string())?;
        let val: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;

        if let Some(titles) = val.get("titles").and_then(|v| v.as_object()) {
            for (k, v) in titles {
                if let Some(s) = v.as_str() {
                    guard.titles.insert(k.clone(), s.to_string());
                }
            }
        }
        if let Some(places) = val.get("places").and_then(|v| v.as_object()) {
            for (k, v) in places {
                if let (Ok(p), Some(u)) = (k.parse::<i64>(), v.as_i64()) {
                    guard.place_universe.insert(p, u);
                }
            }
        }
        if let Some(sessions) = val.get("sessions").and_then(|v| v.as_array()) {
            for r in sessions {
                let u = r.get("u").and_then(|v| v.as_i64()).unwrap_or(0);
                let p = r.get("p").and_then(|v| v.as_i64()).unwrap_or(0);
                let job = r
                    .get("job")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let start_ms = r
                    .get("start")
                    .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                    .unwrap_or(0);
                let end_ms = r
                    .get("end")
                    .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                    .unwrap_or(0);
                let rec_key = format!("{}|{}", job, start_ms);
                if guard.recorded.insert(rec_key) {
                    guard.sessions.push(Session {
                        universe: u,
                        place: p,
                        job_id: job,
                        server: None,
                        start_ms,
                        end_ms,
                    });
                }
            }
        }
        Ok(())
    }

    fn save_inner(guard: &mut Inner) {
        let _ = Self::read_from_disk_inner(guard);
        let places_map: serde_json::Map<String, Value> = guard
            .place_universe
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        let sessions_arr: Vec<Value> = guard
            .sessions
            .iter()
            .map(|s| {
                json!({
                    "u": s.universe,
                    "p": s.place,
                    "job": s.job_id,
                    "start": s.start_ms,
                    "end": s.end_ms,
                })
            })
            .collect();

        let data = json!({
            "version": 1,
            "appVersion": VERSION,
            "titles": guard.titles,
            "places": places_map,
            "sessions": sessions_arr,
        });

        let _ = fs::create_dir_all(&*DATA_DIR);
        let tmp = PLAYTIME_FILE.with_extension("json.tmp");
        if let Ok(s) = serde_json::to_string(&data) {
            if fs::write(&tmp, s).is_ok() {
                let _ = fs::rename(&tmp, &*PLAYTIME_FILE);
            }
        }
    }
}

fn is_held_open(path: &Path) -> bool {
    // Open with FILE_SHARE_READ (1) only; fails with sharing violation if Roblox holds it open for writing
    match fs::OpenOptions::new().read(true).share_mode(1).open(path) {
        Ok(_) => false,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

pub fn is_process_running(exe_name: &str) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case(exe_name) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn now_utc_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn parse_iso_timestamp_ms(line: &str) -> Option<i64> {
    // Example: 2026-11-16T22:44:05.123Z
    if line.len() < 20 {
        return None;
    }
    let bytes = line.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let z_pos = line[..line.len().min(32)].find('Z')?;
    let year: i32 = line[0..4].parse().ok()?;
    let month: u32 = line[5..7].parse().ok()?;
    let day: u32 = line[8..10].parse().ok()?;
    let hour: u32 = line[11..13].parse().ok()?;
    let min: u32 = line[14..16].parse().ok()?;
    let sec: u32 = line[17..19].parse().ok()?;
    let mut ms: i64 = 0;
    if z_pos > 20 && bytes[19] == b'.' {
        let frac = &line[20..z_pos];
        let mut digits = [b'0'; 3];
        for (i, b) in frac.bytes().take(3).enumerate() {
            if b.is_ascii_digit() {
                digits[i] = b;
            }
        }
        ms = std::str::from_utf8(&digits).ok()?.parse().unwrap_or(0);
    }
    let days = days_from_civil(year, month, day);
    let total_secs = days * 86400 + (hour as i64) * 3600 + (min as i64) * 60 + (sec as i64);
    Some(total_secs * 1000 + ms)
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + (doe as i64) - 719468
}

fn parse_join_line(line: &str) -> Option<(String, i64)> {
    // [FLog::Output] ! Joining game '([0-9a-fA-F\-]+)' place (\d+)
    let marker = "[FLog::Output] ! Joining game '";
    let pos = line.find(marker)?;
    let rest = &line[pos + marker.len()..];
    let end_quote = rest.find('\'')?;
    let job_id = rest[..end_quote].to_string();
    let after_quote = &rest[end_quote + 1..];
    let place_marker = " place ";
    let p_pos = after_quote.find(place_marker)?;
    let digits: String = after_quote[p_pos + place_marker.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let place = digits.parse::<i64>().ok()?;
    Some((job_id, place))
}

fn parse_universe_line(line: &str) -> Option<(i64, i64)> {
    // [FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:(\d+).*?universeid:(\d+)
    if !line.contains("[FLog::GameJoinLoadTime]") || !line.contains("Report game_join_loadtime:") {
        return None;
    }
    let p_pos = line.find("placeid:")?;
    let p_digits: String = line[p_pos + "placeid:".len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let u_pos = line.find("universeid:")?;
    let u_digits: String = line[u_pos + "universeid:".len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    Some((p_digits.parse().ok()?, u_digits.parse().ok()?))
}

fn parse_server_line(line: &str) -> Option<String> {
    // [FLog::Network] UDMUX Address = (\d{1,3}(?:\.\d{1,3}){3})
    let marker = "[FLog::Network] UDMUX Address = ";
    let pos = line.find(marker)?;
    let rest = &line[pos + marker.len()..];
    let ip: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if ip.split('.').count() == 4 {
        Some(ip)
    } else {
        None
    }
}

fn strip_bracketed_tags(raw: &str) -> String {
    let open_brackets = ['[', '(', '【', '〔', '「', '『', '{', '<', '（', '［'];
    let close_brackets = [']', ')', '】', '〕', '」', '』', '}', '>', '）', '］'];
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < chars.len() {
        if open_brackets.contains(&chars[i]) {
            let mut found_close = None;
            for j in (i + 1)..chars.len().min(i + 42) {
                if open_brackets.contains(&chars[j]) {
                    break;
                }
                if close_brackets.contains(&chars[j]) {
                    found_close = Some(j);
                    break;
                }
            }
            if let Some(end_idx) = found_close {
                out.push(' ');
                i = end_idx + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}
