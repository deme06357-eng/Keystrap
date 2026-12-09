#![windows_subsystem = "windows"]

use http::Response;
use keystrap::bootstrapper::{Bootstrapper, RobloxVersion};
use keystrap::crosshairs::Crosshairs;
use keystrap::discord::DiscordPresence;
use keystrap::log;
use keystrap::mods::Mods;
use keystrap::paths::{
    DATA_DIR, DOWNLOADS_DIR, LOGS_DIR, STATE_FILE, STUDIO_VERSIONS_DIR, VERSIONS_DIR,
};
use keystrap::playtime::{is_process_running, PlaytimeTracker};
use keystrap::protocol::{
    CrashReporter, Display, FileDialog, LinkPipe, Protocol, RobloxSingleton,
};
use keystrap::roblox_api::{ApiError, RateLimitedError, RobloxGames, RobloxLink, UpdateCheck};
use keystrap::skies::{Skies, DEFAULT_SKY};
use keystrap::version::{is_public_build, VERSION};
use keystrap::webhook::{FaqPoster, Notification, NotificationKind, WebhookService};
use parking_lot::Mutex;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, GWL_STYLE, WS_MINIMIZEBOX,
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings8;
use windows::core::Interface;
use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

const KEYSTRAP_HTML_RAW: &str = include_str!("../../keystrap.html");
const KEYSTRAP_ICO_RAW: &[u8] = include_bytes!("../../app/keystrap.ico");

const UNCAPPED_FPS: i32 = 9999;
const MENU_FPS: i32 = 60;
const DEFAULT_FPS: i32 = 60;

const INIT_SHIM_JS: &str = r#"
(function() {
  const listeners = [];
  window.__keystrap_emit = function(msg) {
    const ev = new MessageEvent('message', { data: msg });
    for (const fn of listeners.slice()) {
      try { fn(ev); } catch (e) { console.error(e); }
    }
  };
  window.__keystrap_host = {
    postMessage: function(msg) {
      window.ipc.postMessage(typeof msg === 'string' ? msg : JSON.stringify(msg));
    },
    addEventListener: function(type, fn) {
      if (type === 'message' && typeof fn === 'function') listeners.push(fn);
    },
    removeEventListener: function(type, fn) {
      const idx = listeners.indexOf(fn);
      if (idx >= 0) listeners.splice(idx, 1);
    }
  };
  window.addEventListener('error', function(e) {
    try {
      window.ipc.postMessage(JSON.stringify({ type: 'js-error', message: e.message + ' @ ' + e.lineno }));
    } catch (_) {}
  });
  document.addEventListener('click', function(e) {
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a) return;
    const href = a.getAttribute('href') || '';
    if (/^https?:\/\//i.test(href)) {
      e.preventDefault();
      e.stopPropagation();
      window.__keystrap_emit({ type: 'confirm-url', url: href });
    }
  }, true);
})();
"#;

#[derive(Debug, Clone)]
enum UserEvent {
    PostJson(Value),
    IpcMessage(String),
    LinkHandoff(String),
    PlaytimeChanged,
    UpdatePresence,
    MinimizeAfterLaunch,
    CloseWindow,
}

struct AppShared {
    proxy: EventLoopProxy<UserEvent>,
    hwnd: isize,
    dev_mode: bool,
    update_feed: Option<String>,
    launching: AtomicBool,
    sky_busy: AtomicBool,
    page_ready: AtomicBool,
    playtime_ready: AtomicBool,
    pending_link: Mutex<Option<String>>,
    presence_profile: Mutex<Option<String>>,
    started_unix: i64,
    last_progress: Mutex<(Instant, String)>,
    playtime: Arc<PlaytimeTracker>,
    discord: Arc<DiscordPresence>,
    // Filled while WebView2 is starting, so the first paint doesn't wait on it.
    installed_rx: Mutex<Option<mpsc::Receiver<Value>>>,
}

impl AppShared {
    fn post(&self, msg: Value) {
        let _ = self.proxy.send_event(UserEvent::PostJson(msg));
    }

    fn toast(&self, text: impl Into<String>) {
        self.post(json!({
            "type": "toast",
            "text": text.into(),
        }));
    }

    fn report_progress(&self, text: &str, pct: f64) {
        if !self.launching.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut guard = self.last_progress.lock();
            if guard.1 == text && guard.0.elapsed() < Duration::from_millis(120) {
                return;
            }
            *guard = (Instant::now(), text.to_string());
        }
        self.post(json!({
            "type": "launch-progress",
            "text": text,
            "pct": pct,
        }));
    }

    fn update_presence(self: &Arc<Self>) {
        let mut a = serde_json::Map::new();
        let mut assets = serde_json::Map::new();

        if let Some(game) = self.playtime.current_game() {
            let shared_cb = Arc::clone(self);
            let info = RobloxGames::get(
                game.universe,
                Arc::new(move || {
                    let _ = shared_cb.proxy.send_event(UserEvent::UpdatePresence);
                }),
            );
            let title = game
                .title
                .unwrap_or_else(|| "a Roblox game".to_string());
            if let Some(d) = discord_field(&format!("Playing {}", title)) {
                a.insert("details".to_string(), json!(d));
            }
            let state_str = info
                .as_ref()
                .and_then(|i| i.creator.as_ref())
                .map(|c| format!("by {}", c))
                .unwrap_or_else(|| "Playing Roblox".to_string());
            if let Some(s) = discord_field(&state_str) {
                a.insert("state".to_string(), json!(s));
            }
            a.insert(
                "timestamps".to_string(),
                json!({ "start": game.start_ms / 1000 }),
            );
            let large_img = info
                .as_ref()
                .and_then(|i| i.icon.clone())
                .unwrap_or_else(|| "keystrap".to_string());
            assets.insert("large_image".to_string(), json!(large_img));
            if let Some(lt) = discord_field(&title) {
                assets.insert("large_text".to_string(), json!(lt));
            }
            assets.insert("small_image".to_string(), json!("keystrap"));
            assets.insert(
                "small_text".to_string(),
                json!(format!("Keystrap {}", VERSION)),
            );
            a.insert(
                "buttons".to_string(),
                json!([
                    {
                        "label": "See game page",
                        "url": format!("https://www.roblox.com/games/{}", game.place)
                    }
                ]),
            );
        } else {
            if let Some(d) = discord_field(&format!("Browsing Keystrap ({})", VERSION)) {
                a.insert("details".to_string(), json!(d));
            }
            if let Some(ref prof) = *self.presence_profile.lock() {
                if !prof.is_empty() {
                    if let Some(s) = discord_field(&format!("Profile: {}", prof)) {
                        a.insert("state".to_string(), json!(s));
                    }
                }
            }
            a.insert(
                "timestamps".to_string(),
                json!({ "start": self.started_unix }),
            );
            assets.insert("large_image".to_string(), json!("keystrap"));
            assets.insert(
                "large_text".to_string(),
                json!(format!("Keystrap {}", VERSION)),
            );
        }
        a.insert("assets".to_string(), Value::Object(assets));
        self.discord.set_activity(Value::Object(a));
    }
}

fn discord_field(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let mut out = s.to_string();
    if out.len() < 2 {
        out.push(' ');
    }
    let chars: Vec<char> = out.chars().collect();
    if chars.len() > 128 {
        let mut clipped: String = chars.into_iter().take(127).collect();
        clipped.push('…');
        Some(clipped)
    } else {
        Some(out)
    }
}

fn version_info(v: Option<RobloxVersion>) -> Value {
    match v {
        Some(ver) => ver.to_json(),
        None => Value::Null,
    }
}

fn get_bool(m: &Value, key: &str) -> bool {
    m.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn get_int(m: &Value, key: &str) -> i32 {
    m.get(key)
        .and_then(|v| {
            v.as_i64()
                .map(|n| n as i32)
                .or_else(|| v.as_f64().map(|f| f as i32))
                .or_else(|| v.as_str().and_then(|s| s.parse::<i32>().ok()))
        })
        .unwrap_or(0)
}

fn get_str<'a>(m: &'a Value, key: &str) -> Option<&'a str> {
    m.get(key).and_then(|v| v.as_str())
}

fn launch_fps(msg: &Value, to_app_home: bool) -> i32 {
    if to_app_home && get_bool(msg, "menuCap") {
        let m = get_int(msg, "menuFps");
        return if (10..=240).contains(&m) { m } else { MENU_FPS };
    }
    if get_bool(msg, "unlockFps") {
        UNCAPPED_FPS
    } else {
        0
    }
}

fn main() {
    WebhookService::set_source(format!("Keystrap {}", VERSION));
    CrashReporter::install_panic_hook();

    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a.eq_ignore_ascii_case("--unregister")) {
        if let Err(e) = Protocol::unregister() {
            log::write(format!("Unregister failed: {}", e));
        }
        return;
    }

    let dev_mode = !is_public_build() && args.iter().any(|a| a.eq_ignore_ascii_case("--dev"));
    let mut update_feed: Option<String> = None;
    for i in 0..args.len() {
        if args[i].eq_ignore_ascii_case("--update-feed") && i + 1 < args.len() {
            update_feed = Some(args[i + 1].clone());
        }
    }
    let is_restart = args.iter().any(|a| a.eq_ignore_ascii_case("--restart"));
    let initial_link = args
        .iter()
        .find(|a| RobloxLink::is_link(a) || RobloxLink::is_studio_link(a))
        .cloned();

    let (_mutex_handle, first) = LinkPipe::acquire_single_instance(is_restart);
    if !first {
        let msg = initial_link.as_deref().unwrap_or(LinkPipe::ACTIVATE);
        if LinkPipe::send(msg) {
            return;
        }
        log::write("Couldn't reach the running Keystrap; opening another window");
    }

    log::write(format!(
        "Keystrap {} starting{}",
        VERSION,
        initial_link
            .as_ref()
            .map(|l| format!(" from a Roblox link ({})", RobloxLink::describe(l)))
            .unwrap_or_default()
    ));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut wb = WindowBuilder::new()
        .with_title("Keystrap")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1080.0, 700.0))
        .with_min_inner_size(LogicalSize::new(820.0, 560.0))
        .with_resizable(true);

    if let Some(icon) = load_window_icon() {
        wb = wb.with_window_icon(Some(icon));
    }

    let window = wb.build(&event_loop).expect("Failed to create window");
    center_window(&window);
    let hwnd = get_hwnd(&window);
    configure_win32_window(hwnd);
    paint_client_dark(hwnd);

    let proxy_playtime = proxy.clone();
    let playtime = Arc::new(PlaytimeTracker::new(Arc::new(move || {
        let _ = proxy_playtime.send_event(UserEvent::PlaytimeChanged);
    })));

    let proxy_discord = proxy.clone();
    let discord = Arc::new(DiscordPresence::new(Arc::new(move |state, detail| {
        let _ = proxy_discord.send_event(UserEvent::PostJson(json!({
            "type": "discord-status",
            "state": state,
            "detail": detail,
        })));
    })));

    let started_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    let (installed_tx, installed_rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = installed_tx.send(version_info(Bootstrapper::get_installed()));
    });

    let shared = Arc::new(AppShared {
        proxy: proxy.clone(),
        hwnd,
        dev_mode,
        update_feed,
        launching: AtomicBool::new(false),
        sky_busy: AtomicBool::new(false),
        page_ready: AtomicBool::new(false),
        playtime_ready: AtomicBool::new(false),
        pending_link: Mutex::new(initial_link),
        presence_profile: Mutex::new(None),
        started_unix,
        last_progress: Mutex::new((Instant::now(), String::new())),
        playtime: Arc::clone(&playtime),
        discord: Arc::clone(&discord),
        installed_rx: Mutex::new(Some(installed_rx)),
    });

    // Start single-instance link pipe listener
    let proxy_pipe = proxy.clone();
    LinkPipe::listen(move |msg| {
        let _ = proxy_pipe.send_event(UserEvent::LinkHandoff(msg));
    });

    // Playtime history is a small JSON read. Scanning Roblox's logs and looking up
    // game names waits until the page is on screen, so that disk and network
    // work doesn't compete with WebView2 starting.
    let shared_pt = Arc::clone(&shared);
    thread::spawn(move || {
        shared_pt.playtime.load_from_disk();
        let wait_start = Instant::now();
        while !shared_pt.page_ready.load(Ordering::SeqCst)
            && wait_start.elapsed() < Duration::from_secs(15)
        {
            thread::sleep(Duration::from_millis(40));
        }
        thread::sleep(Duration::from_millis(300));
        shared_pt.playtime.resolve_missing_titles();
        shared_pt.playtime_ready.store(true, Ordering::SeqCst);
        shared_pt.playtime.poll();
        if shared_pt.page_ready.load(Ordering::SeqCst) {
            shared_pt.post(shared_pt.playtime.snapshot());
        }
        loop {
            thread::sleep(Duration::from_secs(3));
            shared_pt.playtime.poll();
        }
    });

    // Prepare HTML page bytes with doctype and inline IPC shim. Leaked for the
    // process lifetime so each page request can answer without copying the file.
    let mut full_html = String::with_capacity(KEYSTRAP_HTML_RAW.len() + INIT_SHIM_JS.len() + 64);
    // Painted before the stylesheet, so the first frame is the app colour instead of white.
    full_html.push_str("<!doctype html>\n<style>html,body{background:#1c1c1f;margin:0}</style>\n<script>");
    full_html.push_str(INIT_SHIM_JS);
    full_html.push_str("</script>\n");
    full_html.push_str(KEYSTRAP_HTML_RAW);
    let page_bytes: &'static [u8] = Box::leak(full_html.into_bytes().into_boxed_slice());

    log::write("Startup: Initializing WebView2…");
    let webview_data_dir = DATA_DIR.join("WebView2");
    let mut web_context = WebContext::new(Some(webview_data_dir));

    let proxy_ipc = proxy.clone();
    let proxy_nav = proxy.clone();
    let proxy_newwin = proxy.clone();

    // with_additional_browser_args replaces wry's defaults, so SmartScreen's
    // feature flag stays in the list. CalculateNativeWinOcclusion is what the
    // C# host turns off: it can hold the first paint until Windows decides the
    // window is visible.
    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color((0x1c, 0x1c, 0x1f, 0xff))
        .with_devtools(dev_mode)
        .with_additional_browser_args(
            "--no-first-run --disable-extensions --disable-sync --disable-component-update --disable-background-networking --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion,TranslateUI",
        )
        .with_custom_protocol("keystrap".to_string(), move |_id, request| {
            let path = request.uri().path();
            if path == "/" || path == "/index.html" {
                Response::builder()
                    .status(200)
                    .header("Content-Type", "text/html; charset=utf-8")
                    .body(Cow::Borrowed(page_bytes))
                    .unwrap()
            } else {
                Response::builder()
                    .status(404)
                    .body(Cow::Borrowed(&b"Not Found"[..]))
                    .unwrap()
            }
        })
        .with_ipc_handler(move |req| {
            let _ = proxy_ipc.send_event(UserEvent::IpcMessage(req.body().to_string()));
        })
        .with_navigation_handler(move |uri| {
            let lower = uri.to_ascii_lowercase();
            if lower.starts_with("http://keystrap.localhost")
                || lower.starts_with("https://keystrap.localhost")
                || lower.starts_with("keystrap://")
                || lower.starts_with("https://keystrap.app")
                || lower.starts_with("about:blank")
            {
                true
            } else {
                let _ = proxy_nav.send_event(UserEvent::PostJson(json!({
                    "type": "confirm-url",
                    "url": uri,
                })));
                false
            }
        })
        .with_new_window_req_handler(move |uri| {
            let _ = proxy_newwin.send_event(UserEvent::PostJson(json!({
                "type": "confirm-url",
                "url": uri,
            })));
            false
        })
        .build(&window)
        .expect("Failed to start WebView2");

    // SmartScreen looked the built-in page up online before showing it: about
    // 2 s on every start. The page is served from inside the exe. Set this
    // before the first navigation.
    disable_reputation_check(&webview);
    if let Err(e) = webview.load_url("http://keystrap.localhost/index.html") {
        log::write(format!("Loading the page failed: {}", e));
    }

    log::write("Startup: Loading UI components…");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                shared.discord.dispose();
                RobloxSingleton::release();
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(ue) => match ue {
                UserEvent::PostJson(val) => {
                    if let Ok(json_str) = serde_json::to_string(&val) {
                        let script = format!("if(window.__keystrap_emit)window.__keystrap_emit({});", json_str);
                        let _ = webview.evaluate_script(&script);
                    }
                }
                UserEvent::PlaytimeChanged => {
                    if shared.page_ready.load(Ordering::SeqCst) {
                        shared.post(shared.playtime.snapshot());
                    }
                    shared.update_presence();
                }
                UserEvent::UpdatePresence => {
                    shared.update_presence();
                }
                UserEvent::MinimizeAfterLaunch => {
                    window.set_minimized(true);
                }
                UserEvent::CloseWindow => {
                    shared.discord.dispose();
                    RobloxSingleton::release();
                    *control_flow = ControlFlow::Exit;
                }
                UserEvent::LinkHandoff(message) => {
                    if window.is_minimized() {
                        window.set_minimized(false);
                    }
                    window.set_focus();
                    if message == LinkPipe::ACTIVATE {
                        return;
                    }
                    if !RobloxLink::is_link(&message) && !RobloxLink::is_studio_link(&message) {
                        return;
                    }
                    log::write(format!(
                        "Received a Roblox link from the website ({})",
                        if RobloxLink::is_studio_link(&message) {
                            "roblox-studio link".to_string()
                        } else {
                            RobloxLink::describe(&message)
                        }
                    ));
                    if shared.page_ready.load(Ordering::SeqCst) {
                        shared.post(json!({
                            "type": "launch-link",
                            "link": message,
                        }));
                    } else {
                        *shared.pending_link.lock() = Some(message);
                    }
                }
                UserEvent::IpcMessage(raw) => {
                    let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                        return;
                    };
                    let Some(msg_type) = get_str(&msg, "type") else {
                        return;
                    };
                    match msg_type {
                        "drag" => {
                            let _ = window.drag_window();
                        }
                        "min" => {
                            window.set_minimized(true);
                        }
                        "max" => {
                            window.set_maximized(!window.is_maximized());
                        }
                        "close" => {
                            shared.discord.dispose();
                            RobloxSingleton::release();
                            *control_flow = ControlFlow::Exit;
                        }
                        other => {
                            handle_ipc_command(&shared, other, &msg);
                        }
                    }
                }
            },
            _ => {}
        }
    });
}

fn handle_ipc_command(shared: &Arc<AppShared>, msg_type: &str, msg: &Value) {
    match msg_type {
        "ready" => {
            let s = Arc::clone(shared);
            thread::spawn(move || {
                log::write("Startup: Reading your settings…");
                let state = load_state();
                log::write("Startup: Checking your display…");
                let refresh = Display::primary_refresh_rate();
                log::write("Startup: Checking your Roblox install…");
                let installed = s
                    .installed_rx
                    .lock()
                    .take()
                    .and_then(|rx| rx.recv().ok())
                    .unwrap_or_else(|| version_info(Bootstrapper::get_installed()));

                s.post(json!({
                    "type": "init",
                    "state": state,
                    "refreshRate": refresh,
                    "dataDir": DATA_DIR.to_string_lossy(),
                    "versionsBytes": Value::Null,
                    "installed": installed,
                    "dev": s.dev_mode,
                }));
                s.page_ready.store(true, Ordering::SeqCst);
                log::write("Startup: Ready");

                let pending = s.pending_link.lock().take();
                let opened_by_link = pending.is_some();
                if let Some(link) = pending {
                    s.post(json!({
                        "type": "launch-link",
                        "link": link,
                    }));
                }
                if !opened_by_link {
                    check_for_update(Arc::clone(&s));
                }
                if s.playtime_ready.load(Ordering::SeqCst) {
                    s.post(s.playtime.snapshot());
                }
                // The version check is a short request. Walking the installed
                // Roblox tree (size, sky preview, cursors, mods) waits until
                // the window has faded in.
                check_roblox(Arc::clone(&s));
                let heavy = Arc::clone(&s);
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(400));
                    send_skies(Arc::clone(&heavy));
                    send_crosshair_default(Arc::clone(&heavy));
                    send_mods(Arc::clone(&heavy));
                    send_versions_size(heavy);
                });
            });
        }
        "webhook-test" => {
            if shared.dev_mode {
                let target = get_str(msg, "target").unwrap_or("crash").to_string();
                let count = get_int(msg, "count").clamp(1, 3);
                let s = Arc::clone(shared);
                thread::spawn(move || {
                    let mut sent = 0;
                    let mut error: Option<String> = None;
                    for i in 1..=count {
                        let n = test_notification(&target, i);
                        if WebhookService::send_default(&n) {
                            sent += 1;
                        } else {
                            let err = WebhookService::last_error()
                                .unwrap_or_else(|| "Send failed".to_string());
                            log::write(format!(
                                "Test notification {} to {} failed: {}",
                                i, target, err
                            ));
                            error = Some(err);
                        }
                        if i < count {
                            thread::sleep(Duration::from_millis(700));
                        }
                    }
                    log::write(format!(
                        "Test notifications to {}: {} of {} sent",
                        target, sent, count
                    ));
                    s.post(json!({
                        "type": "webhook-test-done",
                        "target": target,
                        "sent": sent,
                        "total": count,
                        "error": error,
                        "crashChannel": WebhookService::has_crash_channel(),
                    }));
                });
            }
        }
        "multi-instance" => {
            if !get_bool(msg, "on") {
                RobloxSingleton::release();
            }
        }
        "post-faq" => {
            if shared.dev_mode {
                let items = FaqPoster::read_items(msg.get("items"));
                let s = Arc::clone(shared);
                thread::spawn(move || {
                    let id_file = DATA_DIR.join("faq-message.txt");
                    match FaqPoster::post_faq(&items, &id_file) {
                        Ok(refreshed) => {
                            s.post(json!({
                                "type": "faq-posted",
                                "ok": true,
                                "message": if refreshed {
                                    "Refreshed the FAQ messages in Discord."
                                } else {
                                    "Posted the FAQ to Discord."
                                }
                            }));
                        }
                        Err(e) => {
                            log::write(format!("Posting the FAQ failed: {}", e));
                            s.post(json!({
                                "type": "faq-posted",
                                "ok": false,
                                "message": e,
                            }));
                        }
                    }
                });
            }
        }
        "save" => {
            if let Some(state) = msg.get("state") {
                save_state(shared, state);
            }
        }
        "launch" => {
            launch_player(Arc::clone(shared), msg.clone());
        }
        "launch-studio" => {
            launch_studio(Arc::clone(shared), msg.clone());
        }
        "launch-official" => {
            if let Err(e) = open::that("roblox-player://") {
                log::write(format!("roblox-player:// failed: {}", e));
                shared.toast("The Roblox app isn't installed on this PC.");
            }
        }
        "open-url" => {
            if let Some(url) = get_str(msg, "url") {
                open_website(shared, url);
            }
        }
        "rejoin" => {
            if let Some(srv) = shared.playtime.last_server() {
                let encoded_job: String =
                    url::form_urlencoded::byte_serialize(srv.job_id.as_bytes()).collect();
                let url = format!(
                    "https://www.roblox.com/games/start?placeId={}&gameInstanceId={}",
                    srv.place, encoded_job
                );
                open_website(shared, &url);
                shared.toast("Opening Roblox in your browser to rejoin your last server…");
            } else {
                shared.toast("No Roblox server to rejoin yet — play one first.");
            }
        }
        "open-logs" => {
            let _ = fs::create_dir_all(&*LOGS_DIR);
            if let Err(e) = Command::new("explorer.exe").arg(&*LOGS_DIR).spawn() {
                log::write(format!("Opening logs folder failed: {}", e));
                shared.toast(format!("Couldn't open the logs folder: {}", e));
            }
        }
        "clear-versions" => {
            if shared.launching.load(Ordering::SeqCst) {
                shared.toast("Wait for the launch to finish first.");
                return;
            }
            let s = Arc::clone(shared);
            thread::spawn(move || {
                let mut err = None;
                for dir in [&*VERSIONS_DIR, &*STUDIO_VERSIONS_DIR, &*DOWNLOADS_DIR] {
                    if dir.exists() {
                        if let Err(e) = fs::remove_dir_all(dir) {
                            err = Some(e);
                        }
                    }
                }
                if let Some(e) = err {
                    log::write(format!("Clearing versions failed: {}", e));
                    s.toast("Some files are in use. Close Roblox, then try again.");
                } else {
                    log::write("Cleared downloaded versions");
                    s.toast("Downloaded Roblox versions cleared");
                }
                s.post(json!({
                    "type": "versions-size",
                    "bytes": Bootstrapper::versions_size(),
                    "installed": version_info(Bootstrapper::get_installed()),
                }));
            });
        }
        "skies" => {
            send_skies(Arc::clone(shared));
        }
        "sky-apply" => {
            if let Some(id) = get_str(msg, "id") {
                apply_sky(Arc::clone(shared), id.to_string());
            }
        }
        "sky-import" => {
            let s = Arc::clone(shared);
            thread::spawn(move || {
                let files = FileDialog::open_multiple(
                    s.hwnd,
                    "Choose the six sky images",
                    "Sky images and textures\0*.png;*.jpg;*.jpeg;*.bmp;*.tex;*.dds;*.rbxm;*.rbxmx\0All files\0*.*\0\0",
                );
                if files.is_empty() {
                    return;
                }
                s.post(json!({
                    "type": "sky-progress",
                    "text": "Importing your sky…",
                }));
                match Skies::import(&files) {
                    Ok(id) => {
                        s.post(json!({
                            "type": "sky-imported",
                            "id": id,
                        }));
                        send_skies(s);
                    }
                    Err(e) => {
                        log::write(format!("Importing a sky failed: {}", e));
                        s.post(json!({
                            "type": "sky-import-error",
                            "message": e,
                        }));
                    }
                }
            });
        }
        "sky-delete" => {
            if let Some(id) = get_str(msg, "id") {
                if let Err(e) = Skies::delete(id) {
                    log::write(format!("Deleting a sky failed: {}", e));
                    shared.toast("Couldn't delete that sky. Details are in the log.");
                }
                send_skies(Arc::clone(shared));
            }
        }
        "crosshair-save" => {
            let far = get_str(msg, "far").map(|s| s.to_string());
            let locked = get_str(msg, "locked").map(|s| s.to_string());
            let s = Arc::clone(shared);
            thread::spawn(move || {
                let res = (|| -> Result<(), String> {
                    Crosshairs::save(far.as_deref(), locked.as_deref())?;
                    if let Some(dir) = Bootstrapper::installed_dir() {
                        Crosshairs::apply_to(&dir)?;
                    }
                    Ok(())
                })();
                match res {
                    Ok(()) => {
                        let roblox_open = is_process_running("RobloxPlayerBeta.exe");
                        s.post(json!({
                            "type": "crosshair-saved",
                            "ok": true,
                            "robloxOpen": roblox_open,
                        }));
                    }
                    Err(e) => {
                        log::write(format!("Saving the crosshair failed: {}", e));
                        s.post(json!({
                            "type": "crosshair-saved",
                            "ok": false,
                            "message": e,
                        }));
                    }
                }
            });
        }
        "crosshair-import" => {
            let s = Arc::clone(shared);
            thread::spawn(move || {
                let Some(file) = FileDialog::open_single(
                    s.hwnd,
                    "Choose a crosshair image",
                    "Crosshair images\0*.png;*.cur;*.ico\0All files\0*.*\0\0",
                ) else {
                    return;
                };
                match Crosshairs::import(&file) {
                    Ok(image) => {
                        s.post(json!({
                            "type": "crosshair-imported",
                            "image": image,
                        }));
                    }
                    Err(e) => {
                        log::write(format!("Importing a crosshair failed: {}", e));
                        s.post(json!({
                            "type": "crosshair-import-error",
                            "message": e,
                        }));
                    }
                }
            });
        }
        "mods" => {
            send_mods(Arc::clone(shared));
        }
        "mod-import" => {
            let kind = get_str(msg, "kind").unwrap_or("font").to_string();
            let id = get_str(msg, "id").map(|s| s.to_string());
            let s = Arc::clone(shared);
            thread::spawn(move || {
                let (title, filter) = if kind == "font" {
                    ("Choose a font", "Fonts\0*.ttf;*.otf\0\0")
                } else {
                    ("Choose a sound", "Sounds\0*.ogg;*.mp3;*.wav\0\0")
                };
                let Some(file) = FileDialog::open_single(s.hwnd, title, filter) else {
                    return;
                };
                let res = if kind == "font" {
                    Mods::import_font(&file)
                } else {
                    Mods::import_sound(id.as_deref().unwrap_or(""), &file)
                };
                match res {
                    Ok(()) => {
                        s.post(json!({ "type": "mod-saved" }));
                        send_mods(s);
                    }
                    Err(e) => {
                        log::write(format!("Importing a mod failed: {}", e));
                        s.post(json!({
                            "type": "mod-error",
                            "message": e,
                        }));
                    }
                }
            });
        }
        "mod-reset" => {
            let kind = get_str(msg, "kind").unwrap_or("font");
            let id = get_str(msg, "id");
            Mods::reset(kind, id);
            send_mods(Arc::clone(shared));
        }
        "discord" => {
            let prof = get_str(msg, "profile").map(|s| s.to_string());
            CrashReporter::set_profile(prof.as_deref());
            *shared.presence_profile.lock() = prof;
            if msg.get("crashReports").is_some() {
                CrashReporter::set_enabled(get_bool(msg, "crashReports"));
            }
            let on = get_bool(msg, "on");
            let app_id = get_str(msg, "appId").unwrap_or("").trim();
            shared.discord.configure(on, app_id);
            shared.update_presence();
        }
        "protocol" => {
            let on = get_bool(msg, "on");
            let s = Arc::clone(shared);
            thread::spawn(move || {
                let res = if on {
                    Protocol::register()
                } else {
                    Protocol::unregister()
                };
                if let Err(e) = res {
                    log::write(format!("Updating the Roblox link handler failed: {}", e));
                    s.toast("Keystrap couldn't change which app opens Roblox links. Details are in the log.");
                }
                let registered = Protocol::is_registered();
                s.post(json!({
                    "type": "protocol-status",
                    "registered": registered,
                }));
            });
        }
        _ => {}
    }
}

fn send_skies(shared: Arc<AppShared>) {
    thread::spawn(move || {
        Skies::remove_retired();
        let dir = Bootstrapper::installed_dir();
        let items = Skies::list(dir.as_deref());
        shared.post(json!({
            "type": "skies",
            "items": items,
        }));
    });
}

fn apply_sky(shared: Arc<AppShared>, id: String) {
    if id.is_empty() {
        return;
    }
    if shared.sky_busy.load(Ordering::SeqCst) || shared.launching.load(Ordering::SeqCst) {
        shared.post(json!({
            "type": "sky-applied",
            "id": id,
            "ok": false,
            "message": "Wait for the current launch or sky change to finish.",
        }));
        return;
    }
    shared.sky_busy.store(true, Ordering::SeqCst);
    thread::spawn(move || {
        let dir = Bootstrapper::installed_dir();
        let s_prog = Arc::clone(&shared);
        let progress = move |text: &str| {
            s_prog.post(json!({
                "type": "sky-progress",
                "text": text,
            }));
        };
        let res = (|| -> Result<(), String> {
            Skies::prepare(&id, &progress)?;
            if let Some(ref d) = dir {
                Skies::apply_to(d, &id, &progress)?;
            }
            Ok(())
        })();

        match res {
            Ok(()) => {
                let roblox_open = is_process_running("RobloxPlayerBeta.exe");
                let note = if dir.is_none() {
                    Some("It's applied when Keystrap installs Roblox on your next launch.")
                } else if roblox_open {
                    Some("Restart Roblox to see it.")
                } else {
                    None
                };
                shared.post(json!({
                    "type": "sky-applied",
                    "id": id,
                    "ok": true,
                    "note": note,
                }));
                send_skies(Arc::clone(&shared));
            }
            Err(e) => {
                log::write(format!("Applying sky {} failed: {}", id, e));
                shared.post(json!({
                    "type": "sky-applied",
                    "id": id,
                    "ok": false,
                    "message": e,
                }));
            }
        }
        shared.sky_busy.store(false, Ordering::SeqCst);
    });
}

fn send_crosshair_default(shared: Arc<AppShared>) {
    thread::spawn(move || {
        let dir = Bootstrapper::installed_dir();
        let image = Crosshairs::default_image(dir.as_deref());
        shared.post(json!({
            "type": "crosshair-default",
            "image": image,
        }));
    });
}

fn send_mods(shared: Arc<AppShared>) {
    thread::spawn(move || {
        let dir = Bootstrapper::installed_dir();
        shared.post(Mods::describe(dir.as_deref()));
    });
}

fn send_versions_size(shared: Arc<AppShared>) {
    thread::spawn(move || {
        shared.post(json!({
            "type": "versions-size",
            "bytes": Bootstrapper::versions_size(),
            "installed": version_info(Bootstrapper::get_installed()),
        }));
    });
}

fn check_roblox(shared: Arc<AppShared>) {
    thread::spawn(move || {
        let (latest, error) = match Bootstrapper::get_latest() {
            Ok(v) => (Some(v), None),
            Err(e) => {
                log::write(format!("Version check failed: {}", e.message()));
                (
                    None,
                    Some("Couldn't reach Roblox to check for updates.".to_string()),
                )
            }
        };
        shared.post(json!({
            "type": "roblox-status",
            "installed": version_info(Bootstrapper::get_installed()),
            "latest": version_info(latest),
            "error": error,
        }));
    });
}

fn check_for_update(shared: Arc<AppShared>) {
    if shared.dev_mode {
        return;
    }
    thread::spawn(move || {
        match UpdateCheck::newer_version(shared.update_feed.as_deref()) {
            Ok(Some(ver)) => {
                log::write(format!("Update available: {} - updating automatically", ver));
                shared.toast(format!("Updating Keystrap to {}…", ver));
                start_updater(&shared);
            }
            Ok(None) => log::write("Keystrap is up to date"),
            Err(e) => log::write(format!("Update check failed: {}", e)),
        }
    });
}

fn start_updater(shared: &AppShared) {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let updater_exe = exe_dir.join("Keystrap.Updater.exe");
    if let Err(e) = Command::new(&updater_exe).current_dir(&exe_dir).spawn() {
        log::write(format!("Couldn't start the updater: {}", e));
        shared.toast("Couldn't start the updater.");
    }
}

fn launch_player(shared: Arc<AppShared>, msg: Value) {
    if shared
        .launching
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    thread::spawn(move || {
        let res = (|| -> Result<(), (String, Option<i64>)> {
            let link = get_str(&msg, "link").map(|s| s.to_string());
            let to_app_home = !link.as_deref().map(RobloxLink::is_link).unwrap_or(false);

            apply_frame_rate(&msg, to_app_home);

            let version = pick_version(&shared)?;
            let s_prog = Arc::clone(&shared);
            let dir = Bootstrapper::install(&version, move |text, pct| {
                s_prog.report_progress(text, pct);
            })
            .map_err(|e| (e, None))?;

            apply_customisations(&shared, &dir, &msg);
            Bootstrapper::apply_client_settings(&dir, get_bool(&msg, "fastTerrain"));
            Bootstrapper::enforce_clean_environment();

            if !get_bool(&msg, "multiInstance") {
                RobloxSingleton::release();
            } else if !RobloxSingleton::hold() {
                shared.toast("Multi-instance starts working once every Roblox window is closed and you launch again from Keystrap.");
            }

            shared.report_progress("Starting Roblox…", 0.99);
            let pass_link = if to_app_home {
                None
            } else {
                link.as_deref()
            };
            Bootstrapper::start_player(&dir, pass_link).map_err(|e| (e, None))?;

            shared.post(json!({ "type": "launch-done" }));
            shared.post(json!({
                "type": "versions-size",
                "bytes": Bootstrapper::versions_size(),
                "installed": version_info(Bootstrapper::get_installed()),
            }));

            if get_bool(&msg, "closeAfterLaunch") {
                if RobloxSingleton::is_held() {
                    let _ = shared.proxy.send_event(UserEvent::MinimizeAfterLaunch);
                } else {
                    let _ = shared.proxy.send_event(UserEvent::CloseWindow);
                }
            }
            Ok(())
        })();

        if let Err((err_msg, retry_after)) = res {
            log::write(format!("Launch failed: {}", err_msg));
            let mut err_obj = json!({
                "type": "launch-error",
                "message": err_msg,
            });
            if let Some(secs) = retry_after {
                err_obj["retryAfter"] = json!(secs);
            }
            shared.post(err_obj);
        }

        shared.launching.store(false, Ordering::SeqCst);
    });
}

fn launch_studio(shared: Arc<AppShared>, msg: Value) {
    if shared
        .launching
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    thread::spawn(move || {
        let res = (|| -> Result<(), (String, Option<i64>)> {
            let link = get_str(&msg, "link").map(|s| s.to_string());
            let version = pick_studio_version(&shared)?;
            let s_prog = Arc::clone(&shared);
            let dir = Bootstrapper::install_studio(&version, move |text, pct| {
                s_prog.report_progress(text, pct);
            })
            .map_err(|e| (e, None))?;

            Bootstrapper::remove_old_client_settings(&dir);

            shared.report_progress("Starting Roblox Studio…", 0.99);
            Bootstrapper::start_studio(&dir, link.as_deref()).map_err(|e| (e, None))?;

            shared.post(json!({ "type": "launch-done" }));
            shared.post(json!({
                "type": "versions-size",
                "bytes": Bootstrapper::versions_size(),
                "installed": version_info(Bootstrapper::get_installed()),
            }));
            Ok(())
        })();

        if let Err((err_msg, retry_after)) = res {
            log::write(format!("Studio launch failed: {}", err_msg));
            let mut err_obj = json!({
                "type": "launch-error",
                "message": err_msg,
            });
            if let Some(secs) = retry_after {
                err_obj["retryAfter"] = json!(secs);
            }
            shared.post(err_obj);
        }

        shared.launching.store(false, Ordering::SeqCst);
    });
}

fn apply_frame_rate(msg: &Value, to_app_home: bool) {
    let fps = launch_fps(msg, to_app_home);
    if fps <= 0 {
        Bootstrapper::set_framerate_cap(DEFAULT_FPS);
        log::write(format!(
            "Unlock FPS: off — Roblox's Maximum Frame Rate set back to {}",
            DEFAULT_FPS
        ));
        return;
    }
    if to_app_home && get_bool(msg, "menuCap") {
        log::write(format!(
            "Cap menu: opening the Roblox app home at {} FPS",
            fps
        ));
    } else if fps == UNCAPPED_FPS {
        log::write("Unlock FPS: uncapped");
    } else {
        log::write(format!("Unlock FPS: capped at {}", fps));
    }
    Bootstrapper::set_framerate_cap(fps);
}

fn pick_version(shared: &AppShared) -> Result<RobloxVersion, (String, Option<i64>)> {
    shared.report_progress("Checking for Roblox updates…", 0.02);
    let mut limited: Option<RateLimitedError> = None;
    let latest = match Bootstrapper::get_latest() {
        Ok(v) => Some(v),
        Err(e) => {
            log::write(format!(
                "Version check failed, using the installed copy: {}",
                e.message()
            ));
            if let ApiError::RateLimited(r) = e {
                limited = Some(r);
            }
            None
        }
    };
    let version = latest.or_else(Bootstrapper::get_installed);
    let Some(v) = version else {
        if let Some(r) = limited {
            return Err((r.message.clone(), Some(r.retry_after_secs())));
        }
        return Err((
            "Couldn't reach Roblox to download it. Check your internet connection and try again."
                .to_string(),
            None,
        ));
    };
    if limited.is_some() {
        shared.toast(
            "Roblox is limiting update checks right now, so Keystrap started the Roblox you already have.",
        );
    }
    Ok(v)
}

fn pick_studio_version(shared: &AppShared) -> Result<RobloxVersion, (String, Option<i64>)> {
    shared.report_progress("Checking for Roblox Studio updates…", 0.02);
    let mut limited: Option<RateLimitedError> = None;
    let latest = match Bootstrapper::get_latest_studio() {
        Ok(v) => Some(v),
        Err(e) => {
            log::write(format!(
                "Studio version check failed, using the installed copy: {}",
                e.message()
            ));
            if let ApiError::RateLimited(r) = e {
                limited = Some(r);
            }
            None
        }
    };
    let version = latest.or_else(Bootstrapper::get_installed_studio);
    let Some(v) = version else {
        if let Some(r) = limited {
            return Err((r.message.clone(), Some(r.retry_after_secs())));
        }
        return Err((
            "Couldn't reach Roblox to download Studio. Check your internet connection and try again."
                .to_string(),
            None,
        ));
    };
    if limited.is_some() {
        shared.toast(
            "Roblox is limiting update checks right now, so Keystrap started the Studio you already have.",
        );
    }
    Ok(v)
}

fn apply_customisations(shared: &Arc<AppShared>, dir: &std::path::Path, msg: &Value) {
    if let Some(raw_sky) = get_str(msg, "sky") {
        if !raw_sky.is_empty() {
            let sky = Skies::resolve(Some(raw_sky));
            shared.report_progress(
                if sky == DEFAULT_SKY {
                    "Checking Roblox's sky…"
                } else {
                    "Applying your sky…"
                },
                0.95,
            );
            let s_prog = Arc::clone(shared);
            if let Err(e) = Skies::apply_to(dir, &sky, |t| s_prog.report_progress(t, 0.95)) {
                log::write(format!("Applying the sky failed: {}", e));
                shared.toast(
                    "Keystrap couldn't apply your custom sky, so Roblox starts with its usual sky.",
                );
            }
        }
    }
    if let Err(e) = Crosshairs::apply_to(dir) {
        log::write(format!("Applying the crosshair failed: {}", e));
        shared.toast(
            "Keystrap couldn't apply your crosshair, so Roblox starts with its usual one.",
        );
    }
    if let Err(e) = Mods::apply_to(dir) {
        log::write(format!("Applying mods failed: {}", e));
        shared.toast(
            "Keystrap couldn't apply your mods, so Roblox starts with its own font and sounds.",
        );
    }
}

fn load_state() -> Value {
    if !STATE_FILE.exists() {
        return Value::Null;
    }
    match fs::read_to_string(&*STATE_FILE)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(v) => v,
        None => {
            log::write("settings.json couldn't be read, starting fresh");
            let _ = fs::copy(&*STATE_FILE, STATE_FILE.with_extension("json.bad"));
            Value::Null
        }
    }
}

fn save_state(shared: &AppShared, state: &Value) {
    if state.is_null() {
        return;
    }
    let _ = fs::create_dir_all(&*DATA_DIR);
    let tmp = STATE_FILE.with_extension("json.tmp");
    match serde_json::to_string(state).and_then(|s| fs::write(&tmp, s).map_err(serde_json::Error::io))
    {
        Ok(()) => {
            if let Err(e) = fs::rename(&tmp, &*STATE_FILE) {
                log::write(format!("Saving settings failed: {}", e));
                shared.toast("Keystrap couldn't save your settings. Details are in the log.");
            }
        }
        Err(e) => {
            log::write(format!("Saving settings failed: {}", e));
            shared.toast("Keystrap couldn't save your settings. Details are in the log.");
        }
    }
}

fn open_website(shared: &AppShared, url_str: &str) {
    let Ok(parsed) = url::Url::parse(url_str) else {
        log::write(format!(
            "Refused to open a link that isn't a web address: {}",
            url_str
        ));
        return;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        log::write(format!(
            "Refused to open a link that isn't a web address: {}",
            url_str
        ));
        return;
    }
    if let Err(e) = open::that(parsed.as_str()) {
        log::write(format!(
            "Opening {} failed: {}",
            parsed.host_str().unwrap_or(""),
            e
        ));
        shared.toast("Keystrap couldn't open your browser.");
    }
}

fn test_notification(target: &str, number: i32) -> Notification {
    if target == "commits" {
        Notification::new(
            NotificationKind::Commits,
            format!("Keystrap {} (test)", VERSION.trim_start_matches('v')),
            "1 new commit, 1 file changed",
        )
        .field(
            &format!("Test commit {}", number),
            "Developer mode test from Settings → Test notifications.",
        )
    } else {
        let msg = format!(
            "Test crash {} from Settings → Test notifications.",
            number
        );
        let trace = format!("System.InvalidOperationException: {}\n   at Keystrap.MainForm.TestNotification()", msg);
        CrashReporter::build_notification(
            "InvalidOperationException",
            &msg,
            &trace,
            "Test notification",
            number % 2 == 0,
        )
    }
}

fn disable_reputation_check(webview: &wry::WebView) {
    unsafe {
        let core = match webview.controller().CoreWebView2() {
            Ok(core) => core,
            Err(e) => {
                log::write(format!("WebView2 core unavailable: {}", e));
                return;
            }
        };
        let settings = match core.Settings() {
            Ok(settings) => settings,
            Err(e) => {
                log::write(format!("WebView2 settings unavailable: {}", e));
                return;
            }
        };
        let Ok(settings8) = settings.cast::<ICoreWebView2Settings8>() else {
            log::write("This WebView2 runtime has no reputation-check switch; continuing");
            return;
        };
        if let Err(e) = settings8.SetIsReputationCheckingRequired(false) {
            log::write(format!("Couldn't turn off WebView2 reputation checks: {}", e));
        }
    }
}

fn get_hwnd(window: &Window) -> isize {
    if let Ok(handle) = window.window_handle() {
        if let RawWindowHandle::Win32(h) = handle.as_raw() {
            return h.hwnd.get();
        }
    }
    0
}

fn paint_client_dark(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        use windows::Win32::Foundation::{COLORREF, RECT};
        use windows::Win32::Graphics::Gdi::{CreateSolidBrush, FillRect, GetDC, ReleaseDC};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, SetClassLongPtrW, GCLP_HBRBACKGROUND,
        };
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        // The window class erases with a white brush until WebView2 is up. Keep that erase dark.
        // The brush stays with the class for the process lifetime.
        let brush = CreateSolidBrush(COLORREF(0x001f1c1c));
        SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush.0 as _);
        let dc = GetDC(hwnd);
        if !dc.is_invalid() {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let _ = FillRect(dc, &rc, brush);
            ReleaseDC(hwnd, dc);
        }
    }
}

fn configure_win32_window(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        let round: i32 = 2; // DWMWCP_ROUND
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let _ = SetWindowLongW(hwnd, GWL_STYLE, style | (WS_MINIMIZEBOX.0 as i32));
    }
}

fn center_window(window: &Window) {
    if let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) {
        let screen_size = monitor.size();
        let win_size = window.outer_size();
        let x = (screen_size.width as i32 - win_size.width as i32) / 2;
        let y = (screen_size.height as i32 - win_size.height as i32) / 2;
        window.set_outer_position(PhysicalPosition::new(x.max(0), y.max(0)));
    }
}

fn load_window_icon() -> Option<Icon> {
    let (w, h, rgba) = keystrap::crypto_zip::decode_ico_or_cur_rgba(KEYSTRAP_ICO_RAW).ok()?;
    Icon::from_rgba(rgba, w, h).ok()
}
