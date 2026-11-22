#![windows_subsystem = "windows"]

use http::Response;
use keystrap::crypto_zip::extract_zip;
use keystrap::log;
use keystrap::paths::STATE_FILE;
use keystrap::version::{compare_versions, is_valid_version_tag, updater_user_agent, VERSION};
use keystrap::webhook::{Notification, NotificationKind, WebhookService};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};
use wry::{WebContext, WebViewBuilder};

const RELEASE_REPO: &str = "deme06357-eng/Keystrap";
const KEYSTRAP_ICO_RAW: &[u8] = include_bytes!("../../../app/keystrap.ico");

const UPDATER_HTML: &str = r##"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  * { box-sizing: border-box; user-select: none; -webkit-user-select: none; margin: 0; padding: 0; }
  html, body {
    width: 100%; height: 100%; overflow: hidden;
    background: #1c1c1f; color: #f2f2f4;
    font-family: "Segoe UI Variable Text", "Segoe UI", sans-serif;
  }
  .card {
    position: relative; width: 100%; height: 100%;
    padding: 24px; display: flex; flex-direction: column;
    align-items: center; justify-content: center;
    border: 1px solid #34343a; border-radius: 12px;
  }
  .close-btn {
    position: absolute; top: 10px; right: 10px;
    width: 30px; height: 30px; border-radius: 6px;
    border: none; background: transparent; color: #b4b4bc;
    display: flex; align-items: center; justify-content: center;
    cursor: pointer;
  }
  .close-btn:hover { background: rgba(255,255,255,0.1); }
  .logo-wrap {
    margin-bottom: 20px; transition: transform 0.18s ease, margin 0.18s ease;
    display: flex; align-items: center; justify-content: center;
  }
  .logo-wrap.compact {
    margin-bottom: 12px;
  }
  .logo-wrap svg { width: 84px; height: 84px; transition: width 0.18s ease, height 0.18s ease; }
  .logo-wrap.compact svg { width: 56px; height: 56px; }
  .title {
    font-family: "Segoe UI Variable Display", "Segoe UI", sans-serif;
    font-size: 21px; font-weight: 600; color: #f2f2f4; text-align: center;
  }
  .ver {
    font-family: "Cascadia Mono", Consolas, monospace;
    font-size: 12px; color: #7c7c86; margin-top: 6px; text-align: center;
  }
  .notes-box {
    width: 280px; max-height: 150px; overflow-y: auto;
    margin-top: 16px; padding: 10px 14px;
    background: #26262a; border: 1px solid #34343a; border-radius: 8px;
    display: none;
  }
  .notes-box::-webkit-scrollbar { width: 0; height: 0; }
  .notes-hdr {
    font-size: 10.5px; font-weight: 600; color: #7c7c86; margin-bottom: 6px;
  }
  .note-line {
    font-size: 12px; color: #b4b4bc; margin-bottom: 3px; line-height: 1.35;
  }
  .note-line.heading {
    color: #f2f2f4; font-weight: 600; margin-top: 6px;
  }
  .note-bullet {
    display: flex; align-items: flex-start; font-size: 12px; color: #b4b4bc; margin-bottom: 3px; line-height: 1.35;
  }
  .note-bullet .dot { color: #7c7c86; margin-right: 7px; flex-shrink: 0; }
  .status {
    font-size: 13.5px; color: #b4b4bc; text-align: center;
    margin: 16px 0 22px 0; max-width: 280px; max-height: 80px;
    overflow: hidden; line-height: 1.4;
  }
  .track {
    width: 240px; height: 6px; border-radius: 3px;
    background: #2e2e33; overflow: hidden; position: relative;
  }
  .fill {
    height: 100%; width: 100%; border-radius: 3px;
    background: linear-gradient(90deg, #fffcc7, #fffba6);
    transform-origin: 0 50%; transform: scaleX(0);
    transition: transform 0.18s ease;
  }
  .fill.indeterminate {
    transition: none; width: 28%;
    animation: slide 1.1s ease-in-out infinite;
  }
  @keyframes slide {
    0% { transform: translateX(-110%); }
    100% { transform: translateX(360%); }
  }
  .err-btns {
    width: 240px; display: none; flex-direction: column; gap: 8px;
  }
  .btn {
    height: 36px; border-radius: 6px; border: none;
    font-size: 12.5px; font-weight: 600; cursor: pointer;
    width: 100%; font-family: inherit;
  }
  .btn-secondary { background: #26262a; color: #f2f2f4; }
  .btn-secondary:hover { background: #2e2e33; }
  .btn-primary { background: #fffba6; color: #1f1d10; }
  .btn-primary:hover { background: #fffcc7; }
</style>
</head>
<body>
  <div class="card" id="card">
    <button class="close-btn" id="closeBtn" title="Close">
      <svg width="9" height="9" viewBox="0 0 9 9"><path d="M0,0 L9,9 M9,0 L0,9" stroke="#b4b4bc" stroke-width="1.4"/></svg>
    </button>
    <div class="logo-wrap" id="logoWrap">
      <svg viewBox="0 0 1024 1024">
        <defs>
          <linearGradient id="lg" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="#fffdd0"/>
            <stop offset="100%" stop-color="#fff799"/>
          </linearGradient>
        </defs>
        <path fill="url(#lg)" fill-rule="evenodd" transform="rotate(15 512 512)"
          d="M128,128 H896 V896 H128 Z M422,402 H602 A20,20 0 0 1 622,422 V602 A20,20 0 0 1 602,622 H422 A20,20 0 0 1 402,602 V422 A20,20 0 0 1 422,402 Z"/>
      </svg>
    </div>
    <div class="title" id="title">Updating Keystrap</div>
    <div class="ver" id="ver"></div>
    <div class="notes-box" id="notesBox"></div>
    <div class="status" id="status">Starting…</div>
    <div class="track" id="track"><div class="fill indeterminate" id="fill"></div></div>
    <div class="err-btns" id="errBtns">
      <button class="btn btn-secondary" id="dismissBtn">Close</button>
      <button class="btn btn-primary" id="retryBtn">Try again</button>
    </div>
  </div>
  <script>
    const post = obj => window.ipc.postMessage(JSON.stringify(obj));
    document.getElementById('card').addEventListener('mousedown', e => {
      if (e.button === 0 && !e.target.closest('button') && !e.target.closest('.notes-box')) {
        post({ type: 'drag' });
      }
    });
    document.getElementById('closeBtn').addEventListener('click', () => post({ type: 'close' }));
    document.getElementById('dismissBtn').addEventListener('click', () => post({ type: 'close' }));
    document.getElementById('retryBtn').addEventListener('click', () => post({ type: 'retry' }));

    window.__updater_update = function(st) {
      if (st.title !== undefined) document.getElementById('title').textContent = st.title;
      if (st.ver !== undefined) document.getElementById('ver').textContent = st.ver;
      if (st.status !== undefined) {
        const el = document.getElementById('status');
        el.textContent = st.status;
        el.style.color = st.color || '#b4b4bc';
      }
      if (st.progress !== undefined) {
        const fill = document.getElementById('fill');
        if (st.progress === null) {
          fill.classList.add('indeterminate');
          fill.style.transform = '';
        } else {
          fill.classList.remove('indeterminate');
          const p = Math.max(0, Math.min(1, st.progress));
          fill.style.transform = 'scaleX(' + p + ')';
        }
      }
      if (st.notes !== undefined) {
        const box = document.getElementById('notesBox');
        const logo = document.getElementById('logoWrap');
        if (!st.notes || !st.notes.lines || st.notes.lines.length === 0) {
          box.style.display = 'none';
          logo.classList.remove('compact');
        } else {
          box.innerHTML = '';
          const hdr = document.createElement('div');
          hdr.className = 'notes-hdr';
          hdr.textContent = "WHAT'S NEW IN " + (st.notes.version || '').toUpperCase();
          box.appendChild(hdr);
          for (const l of st.notes.lines) {
            if (l.bullet) {
              const row = document.createElement('div');
              row.className = 'note-bullet';
              const dot = document.createElement('span');
              dot.className = 'dot';
              dot.textContent = '•';
              const txt = document.createElement('span');
              txt.textContent = l.text;
              row.appendChild(dot);
              row.appendChild(txt);
              box.appendChild(row);
            } else {
              const div = document.createElement('div');
              div.className = 'note-line' + (l.heading ? ' heading' : '');
              div.textContent = l.text;
              box.appendChild(div);
            }
          }
          box.style.display = 'block';
          logo.classList.add('compact');
        }
      }
      if (st.errorMode !== undefined) {
        document.getElementById('track').style.display = st.errorMode ? 'none' : 'block';
        document.getElementById('errBtns').style.display = st.errorMode ? 'flex' : 'none';
      }
    };
    window.addEventListener('DOMContentLoaded', () => post({ type: 'ready' }));
  </script>
</body>
</html>
"##;

#[derive(Clone)]
struct Options {
    dir: PathBuf,
    repo: String,
    manifest: Option<String>,
    no_launch: bool,
}

impl Options {
    fn parse() -> Self {
        let default_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let mut opts = Self {
            dir: default_dir,
            repo: RELEASE_REPO.to_string(),
            manifest: None,
            no_launch: false,
        };
        let args: Vec<String> = env::args().skip(1).collect();
        let mut i = 0;
        while i < args.len() {
            let a = args[i].to_ascii_lowercase();
            let next = args.get(i + 1).cloned();
            if a == "--dir" && next.is_some() {
                let p = PathBuf::from(next.unwrap());
                opts.dir = fs::canonicalize(&p).unwrap_or(p);
                i += 2;
            } else if a == "--repo" && next.is_some() {
                opts.repo = next.unwrap();
                i += 2;
            } else if a == "--manifest" && next.is_some() {
                opts.manifest = next;
                i += 2;
            } else if a == "--no-launch" {
                opts.no_launch = true;
                i += 1;
            } else {
                i += 1;
            }
        }
        opts
    }
}

#[derive(Clone)]
struct Release {
    version: String,
    asset_name: String,
    asset_source: String,
    size: u64,
    notes: Option<String>,
}

#[derive(Clone)]
struct NoteLine {
    text: String,
    heading: bool,
    bullet: bool,
}

fn parse_release_notes(markdown: Option<&str>) -> Vec<NoteLine> {
    let mut lines = Vec::new();
    let Some(md) = markdown else { return lines };
    if md.trim().is_empty() {
        return lines;
    }
    let mut skipping = false;
    for raw in md.replace("\r\n", "\n").split('\n') {
        let mut s = raw.trim().to_string();
        if s.is_empty() || s.starts_with("<!--") || s.starts_with("---") {
            continue;
        }
        let mut heading = false;
        let mut bullet = false;
        if s.starts_with('#') {
            heading = true;
            s = s.trim_start_matches('#').trim().to_string();
            skipping = false;
        } else if s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ") {
            bullet = true;
            s = s[2..].trim().to_string();
        }
        if heading && s.eq_ignore_ascii_case("New Contributors") {
            skipping = true;
            continue;
        }
        if skipping || s.to_ascii_lowercase().contains("full changelog") {
            continue;
        }
        if heading && s.eq_ignore_ascii_case("What's Changed") {
            continue;
        }
        s = strip_markdown_links(&s);
        s = strip_by_credit(&s);
        s = strip_urls(&s);
        s = s
            .replace("**", "")
            .replace("__", "")
            .replace('`', "")
            .trim()
            .to_string();
        if s.is_empty() {
            continue;
        }
        lines.push(NoteLine {
            text: s,
            heading,
            bullet,
        });
    }
    // Remove headings that have no non-heading after them
    let mut filtered = Vec::new();
    for i in 0..lines.len() {
        if !lines[i].heading || (i + 1 < lines.len() && !lines[i + 1].heading) {
            filtered.push(lines[i].clone());
        }
    }
    if filtered.len() > 9 {
        filtered.truncate(8);
        filtered.push(NoteLine {
            text: "More on the releases page.".to_string(),
            heading: false,
            bullet: false,
        });
    }
    filtered
}

fn strip_markdown_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open_b) = rest.find('[') {
        out.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                out.push_str(label);
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn strip_by_credit(s: &str) -> String {
    if let Some(pos) = s.rfind(" by @") {
        s[..pos].to_string()
    } else {
        s.to_string()
    }
}

fn strip_urls(s: &str) -> String {
    s.split_whitespace()
        .filter(|w| {
            let clean = w.trim_matches(['<', '>']);
            !clean.starts_with("http://") && !clean.starts_with("https://")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_old_files(dir: &Path) {
    if !dir.join("Keystrap.exe").exists() {
        return;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.ends_with(".old") || name.contains(".old-") {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum UpdaterEvent {
    UiUpdate(Value),
    Ipc(String),
    CloseNow,
}

struct UpdaterShared {
    options: Options,
    proxy: EventLoopProxy<UpdaterEvent>,
    busy: AtomicBool,
    keystrap_was_running: AtomicBool,
}

impl UpdaterShared {
    fn ui(&self, patch: Value) {
        let _ = self.proxy.send_event(UpdaterEvent::UiUpdate(patch));
    }

    fn status(&self, text: &str, color: Option<&str>) {
        log::write(text);
        self.ui(json!({
            "status": text,
            "color": color.unwrap_or("#b4b4bc"),
        }));
    }

    fn show_error(&self, message: &str) {
        self.busy.store(false, Ordering::SeqCst);
        log::write(message);
        self.ui(json!({
            "title": "Update didn't finish",
            "status": message,
            "color": "#ff7a7a",
            "progress": 0.0,
            "notes": Value::Null,
            "errorMode": true,
        }));
    }

    fn keystrap_exe(&self) -> PathBuf {
        self.options.dir.join("Keystrap.exe")
    }
}

fn main() {
    log::set_log_prefix("updater");
    let options = Options::parse();
    log::write(format!(
        "Updater {} starting for {}",
        VERSION,
        options.dir.display()
    ));
    clean_old_files(&options.dir);
    WebhookService::set_source(format!("Keystrap Updater {}", VERSION));

    let event_loop = EventLoopBuilder::<UpdaterEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut wb = WindowBuilder::new()
        .with_title("Keystrap Updater")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(350.0, 470.0))
        .with_resizable(false);

    if let Some(icon) = load_window_icon() {
        wb = wb.with_window_icon(Some(icon));
    }

    let window = wb.build(&event_loop).expect("Failed to create updater window");
    center_window(&window);
    configure_win32_window(&window);

    let shared = Arc::new(UpdaterShared {
        options,
        proxy: proxy.clone(),
        busy: AtomicBool::new(false),
        keystrap_was_running: AtomicBool::new(false),
    });

    let temp_wv2 = env::temp_dir().join("KeystrapUpdate").join("WebView2");
    let mut web_context = WebContext::new(Some(temp_wv2));
    let proxy_ipc = proxy.clone();

    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color((0x1c, 0x1c, 0x1f, 0xff))
        .with_devtools(false)
        .with_custom_protocol("updater".to_string(), move |_id, _req| {
            Response::builder()
                .status(200)
                .header("Content-Type", "text/html; charset=utf-8")
                .body(Cow::Borrowed(UPDATER_HTML.as_bytes()))
                .unwrap()
        })
        .with_ipc_handler(move |req| {
            let _ = proxy_ipc.send_event(UpdaterEvent::Ipc(req.body().to_string()));
        })
        .with_url("http://updater.localhost/index.html")
        .build(&window)
        .expect("Failed to build updater WebView");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !shared.busy.load(Ordering::SeqCst) {
                    if shared.keystrap_was_running.load(Ordering::SeqCst)
                        && !shared.options.no_launch
                        && find_keystrap_pids(&shared.keystrap_exe()).is_empty()
                    {
                        launch_keystrap(&shared);
                    }
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(ue) => match ue {
                UpdaterEvent::UiUpdate(patch) => {
                    if let Ok(s) = serde_json::to_string(&patch) {
                        let script = format!(
                            "if(window.__updater_update)window.__updater_update({});",
                            s
                        );
                        let _ = webview.evaluate_script(&script);
                    }
                }
                UpdaterEvent::CloseNow => {
                    *control_flow = ControlFlow::Exit;
                }
                UpdaterEvent::Ipc(raw) => {
                    let Ok(msg) = serde_json::from_str::<Value>(&raw) else {
                        return;
                    };
                    let Some(t) = msg.get("type").and_then(|v| v.as_str()) else {
                        return;
                    };
                    match t {
                        "drag" => {
                            let _ = window.drag_window();
                        }
                        "close" => {
                            if !shared.busy.load(Ordering::SeqCst) {
                                if shared.keystrap_was_running.load(Ordering::SeqCst)
                                    && !shared.options.no_launch
                                    && find_keystrap_pids(&shared.keystrap_exe()).is_empty()
                                {
                                    launch_keystrap(&shared);
                                }
                                *control_flow = ControlFlow::Exit;
                            }
                        }
                        "ready" | "retry" => {
                            let s = Arc::clone(&shared);
                            thread::spawn(move || {
                                run_update(s);
                            });
                        }
                        _ => {}
                    }
                }
            },
            _ => {}
        }
    });
}

fn run_update(shared: Arc<UpdaterShared>) {
    shared.ui(json!({
        "title": "Updating Keystrap",
        "notes": Value::Null,
        "errorMode": false,
        "progress": Value::Null,
    }));

    let res = (|| -> Result<(), String> {
        let current = current_version(&shared.keystrap_exe());
        shared.ui(json!({ "ver": current }));
        shared.status("Checking for updates…", None);

        let release = get_latest_release(&shared.options)?;
        if compare_versions(&release.version, &current).is_le() {
            shared.ui(json!({
                "title": "Keystrap is up to date",
                "progress": 1.0,
            }));
            shared.status(
                &format!("You have the latest version, {}.", current),
                Some("#4cc38a"),
            );
            finish_update(&shared, 800);
            return Ok(());
        }

        let notes_lines: Vec<Value> = parse_release_notes(release.notes.as_deref())
            .into_iter()
            .map(|l| {
                json!({
                    "text": l.text,
                    "heading": l.heading,
                    "bullet": l.bullet,
                })
            })
            .collect();

        shared.ui(json!({
            "ver": format!("{}  →  {}", current, release.version),
            "notes": {
                "version": release.version,
                "lines": notes_lines,
            }
        }));

        let staged = download_release(&shared, &release)?;

        shared.busy.store(true, Ordering::SeqCst);
        shared.status("Closing Keystrap…", None);
        shared.ui(json!({ "progress": Value::Null }));
        close_keystrap(&shared);

        shared.status(&format!("Installing {}…", release.version), None);
        shared.ui(json!({ "progress": 0.97 }));
        install_release(&shared, &staged, &release)?;

        shared.ui(json!({
            "title": "Keystrap is updated",
            "progress": 1.0,
        }));
        shared.status(
            &format!("Installed {}. Starting Keystrap…", release.version),
            Some("#4cc38a"),
        );

        let cur_clone = current.clone();
        let rel_clone = release.clone();
        let notice_handle = thread::spawn(move || {
            notify_updated(&cur_clone, &rel_clone);
        });
        thread::sleep(Duration::from_millis(900));
        let _ = notice_handle.join();

        finish_update(&shared, 0);
        Ok(())
    })();

    if let Err(e) = res {
        log::write(format!("Update failed: {}", e));
        shared.show_error(&e);
    }
}

fn current_version(exe: &Path) -> String {
    if !exe.exists() {
        return "v0".to_string();
    }
    // Check version.txt in parent or sibling if present, or PE ProductVersion
    if let Some(ver) = read_pe_product_version(exe) {
        if !ver.trim().is_empty() {
            return ver.trim().to_string();
        }
    }
    VERSION.to_string()
}

fn read_pe_product_version(exe: &Path) -> Option<String> {
    // Search UTF-16LE "ProductVersion\0" in the binary resource section
    let bytes = fs::read(exe).ok()?;
    let pattern: Vec<u8> = "ProductVersion\0"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let pos = bytes
        .windows(pattern.len())
        .position(|w| w == pattern.as_slice())?;
    let mut after = pos + pattern.len();
    while after + 2 <= bytes.len() && bytes[after] == 0 && bytes[after + 1] == 0 {
        after += 2;
    }
    let mut chars = Vec::new();
    while after + 2 <= bytes.len() {
        let u = u16::from_le_bytes([bytes[after], bytes[after + 1]]);
        if u == 0 {
            break;
        }
        chars.push(u);
        after += 2;
        if chars.len() > 32 {
            break;
        }
    }
    let s = String::from_utf16_lossy(&chars);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn is_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn get_latest_release(options: &Options) -> Result<Release, String> {
    let source = match options.manifest {
        Some(ref m) if !m.is_empty() => m.clone(),
        _ => {
            if options.repo.trim().is_empty() {
                return Err("No update source is set up yet. Updates arrive once Keystrap has a releases page.".to_string());
            }
            format!(
                "https://api.github.com/repos/{}/releases?per_page=30",
                options.repo.trim_matches('/')
            )
        }
    };

    let text = if is_url(&source) {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(60))
            .build();
        match agent
            .get(&source)
            .set("User-Agent", &updater_user_agent())
            .set("Accept", "application/vnd.github+json")
            .call()
        {
            Ok(resp) => resp
                .into_string()
                .map_err(|_| "Couldn't reach the update server. Check your internet connection.".to_string())?,
            Err(ureq::Error::Status(404, _)) => {
                return Err("No Keystrap release has been published yet.".to_string());
            }
            Err(_) => {
                return Err(
                    "Couldn't reach the update server. Check your internet connection.".to_string(),
                );
            }
        }
    } else {
        fs::read_to_string(&source).map_err(|e| format!("The update failed: {}", e))?
    };

    let parsed: Value =
        serde_json::from_str(&text).map_err(|e| format!("The update failed: {}", e))?;
    let entries: Vec<&Value> = if let Some(arr) = parsed.as_array() {
        arr.iter().collect()
    } else if parsed.is_object() {
        vec![&parsed]
    } else {
        Vec::new()
    };

    let mut best: Option<Release> = None;
    for json in entries {
        if let Some(r) = read_release(json, &source) {
            let is_newer = match best {
                None => true,
                Some(ref b) => compare_versions(&r.version, &b.version).is_gt(),
            };
            if is_newer {
                best = Some(r);
            }
        }
    }

    let Some(best_rel) = best else {
        return Err("No Keystrap release has been published yet.".to_string());
    };
    log::write(format!(
        "Latest release {} ({})",
        best_rel.version, best_rel.asset_name
    ));
    Ok(best_rel)
}

fn read_release(json: &Value, source: &str) -> Option<Release> {
    let version = json.get("tag_name")?.as_str()?.trim().to_string();
    if version.is_empty() || !is_valid_version_tag(&version) {
        return None;
    }
    if json.get("draft").and_then(|v| v.as_bool()) == Some(true)
        || json.get("prerelease").and_then(|v| v.as_bool()) == Some(true)
    {
        return None;
    }
    let notes = json
        .get("body")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let assets = json.get("assets")?.as_array()?;

    for wanted in ["Keystrap.zip", "Keystrap.exe"] {
        if let Some(a) = assets.iter().find(|x| {
            x.get("name")
                .and_then(|n| n.as_str())
                .map(|n| n.eq_ignore_ascii_case(wanted))
                .unwrap_or(false)
        }) {
            let mut asset_source = a.get("browser_download_url")?.as_str()?.to_string();
            if !is_url(&asset_source) && !Path::new(&asset_source).is_absolute() && !is_url(source)
            {
                if let Some(parent) = Path::new(source).parent() {
                    asset_source = parent.join(&asset_source).to_string_lossy().to_string();
                }
            }
            let size = a.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
            return Some(Release {
                version,
                asset_name: wanted.to_string(),
                asset_source,
                size,
                notes,
            });
        }
    }
    None
}

fn download_release(shared: &UpdaterShared, r: &Release) -> Result<PathBuf, String> {
    let dir = env::temp_dir().join("KeystrapUpdate").join(&r.version);
    fs::create_dir_all(&dir).map_err(|e| format!("The update failed: {}", e))?;
    let file = dir.join(&r.asset_name);

    shared.status(&format!("Downloading Keystrap {}…", r.version), None);
    shared.ui(json!({ "progress": 0.0 }));

    if !is_url(&r.asset_source) {
        fs::copy(&r.asset_source, &file).map_err(|e| format!("The update failed: {}", e))?;
        shared.ui(json!({ "progress": 0.9 }));
        return Ok(file);
    }

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(300))
        .build();
    let resp = agent
        .get(&r.asset_source)
        .set("User-Agent", &updater_user_agent())
        .call()
        .map_err(|_| {
            "Couldn't reach the update server. Check your internet connection.".to_string()
        })?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(r.size);

    let mut reader = resp.into_reader();
    let mut dst = File::create(&file).map_err(|e| format!("The update failed: {}", e))?;
    let mut buf = [0u8; 81920];
    let mut read_bytes = 0u64;
    let mut last_pct = -1i32;

    loop {
        let n = reader.read(&mut buf).map_err(|_| {
            "Couldn't reach the update server. Check your internet connection.".to_string()
        })?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])
            .map_err(|e| format!("The update failed: {}", e))?;
        read_bytes += n as u64;
        let pct = if total > 0 {
            ((read_bytes * 100) / total) as i32
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            let frac = 0.9 * (read_bytes as f64 / (total.max(1) as f64));
            let mb_read = read_bytes as f64 / 1_048_576.0;
            let status_txt = if total > 0 {
                format!(
                    "Downloading Keystrap {}… {:.1} MB of {:.1} MB",
                    r.version,
                    mb_read,
                    total as f64 / 1_048_576.0
                )
            } else {
                format!("Downloading Keystrap {}… {:.1} MB", r.version, mb_read)
            };
            shared.ui(json!({
                "progress": frac,
                "status": status_txt,
            }));
        }
    }
    log::write(format!("Downloaded {}", file.display()));
    Ok(file)
}

fn close_keystrap(shared: &UpdaterShared) {
    let pids = find_keystrap_pids(&shared.keystrap_exe());
    if !pids.is_empty() {
        shared.keystrap_was_running.store(true, Ordering::SeqCst);
    }
    for pid in pids {
        unsafe {
            // Ask top-level windows of this pid to close via WM_CLOSE
            let _ = EnumWindows(Some(close_pid_windows_cb), LPARAM(pid as isize));
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) {
                let wait_res = WaitForSingleObject(h, 8000);
                if wait_res.0 != 0 {
                    log::write("Keystrap didn't close in time; ending it");
                    let _ = TerminateProcess(h, 0);
                    let _ = WaitForSingleObject(h, 5000);
                }
                let _ = CloseHandle(h);
            }
        }
    }
}

unsafe extern "system" fn close_pid_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let target_pid = lparam.0 as u32;
    let mut win_pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid == target_pid {
        let _ = PostMessageW(hwnd, WM_CLOSE, None, None);
    }
    BOOL(1)
}

fn find_keystrap_pids(target_exe: &Path) -> Vec<u32> {
    let mut pids = Vec::new();
    let target_norm = fs::canonicalize(target_exe)
        .unwrap_or_else(|_| target_exe.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase();

    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("Keystrap.exe") {
                    if let Ok(h) = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION,
                        false,
                        entry.th32ProcessID,
                    ) {
                        let mut buf = [0u16; 1024];
                        let mut size = buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            h,
                            PROCESS_NAME_WIN32,
                            windows::core::PWSTR(buf.as_mut_ptr()),
                            &mut size,
                        )
                        .is_ok()
                        {
                            let p = PathBuf::from(String::from_utf16_lossy(&buf[..size as usize]));
                            let p_norm = fs::canonicalize(&p)
                                .unwrap_or(p)
                                .to_string_lossy()
                                .to_ascii_lowercase();
                            if p_norm == target_norm {
                                pids.push(entry.th32ProcessID);
                            }
                        }
                        let _ = CloseHandle(h);
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

fn install_release(shared: &UpdaterShared, staged: &Path, r: &Release) -> Result<(), String> {
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut temp_unpack: Option<PathBuf> = None;

    if r.asset_name.to_ascii_lowercase().ends_with(".zip") {
        let temp = staged.parent().unwrap().join("unpacked");
        if temp.exists() {
            let _ = fs::remove_dir_all(&temp);
        }
        extract_zip(staged, &temp)?;
        let mut top = temp.clone();
        if !top.join("Keystrap.exe").exists() {
            let subdirs: Vec<PathBuf> = fs::read_dir(&temp)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            if subdirs.len() == 1 && subdirs[0].join("Keystrap.exe").exists() {
                top = subdirs[0].clone();
            }
        }
        if !top.join("Keystrap.exe").exists() {
            return Err("The downloaded update doesn't contain Keystrap.exe.".to_string());
        }
        collect_files(&top, &top, &shared.options.dir, &mut files);
        temp_unpack = Some(temp);
    } else {
        files.push((staged.to_path_buf(), shared.keystrap_exe()));
    }

    log::write(format!(
        "Installing Keystrap {} ({} file(s))",
        r.version,
        files.len()
    ));

    let mut backups: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut added: Vec<PathBuf> = Vec::new();

    let install_res = (|| -> Result<(), String> {
        for (src, dest) in &files {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            retry_io(|| {
                if dest.exists() {
                    let b = backup_name(dest);
                    fs::rename(dest, &b)?;
                    backups.insert(dest.clone(), b);
                } else {
                    added.push(dest.clone());
                }
                Ok(())
            })?;
            retry_io(|| {
                fs::copy(src, dest)?;
                Ok(())
            })?;
        }
        Ok(())
    })();

    if let Err(e) = install_res {
        log::write("Install failed; restoring the previous version");
        for dest in added {
            let _ = fs::remove_file(dest);
        }
        for (dest, backup) in backups {
            let _ = fs::remove_file(&dest);
            let _ = fs::rename(&backup, &dest);
        }
        return Err(e);
    }

    for backup in backups.into_values() {
        let _ = fs::remove_file(backup);
    }
    if let Some(t) = temp_unpack {
        let _ = fs::remove_dir_all(t);
    }
    let _ = fs::remove_file(staged);
    log::write("Installed");
    Ok(())
}

fn collect_files(root: &Path, current: &Path, dest_root: &Path, out: &mut Vec<(PathBuf, PathBuf)>) {
    if let Ok(entries) = fs::read_dir(current) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_files(root, &p, dest_root, out);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push((p.clone(), dest_root.join(rel)));
            }
        }
    }
}

fn backup_name(dest: &Path) -> PathBuf {
    let mut b = dest.as_os_str().to_os_string();
    b.push(".old");
    let backup = PathBuf::from(&b);
    if !backup.exists() || fs::remove_file(&backup).is_ok() {
        return backup;
    }
    let ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut unique = dest.as_os_str().to_os_string();
    unique.push(format!(".old-{}", ticks));
    PathBuf::from(unique)
}

fn retry_io(mut f: impl FnMut() -> std::io::Result<()>) -> Result<(), String> {
    let mut last_err = None;
    for attempt in 1..=10 {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 10 {
                    thread::sleep(Duration::from_millis(300));
                }
            }
        }
    }
    let e = last_err.unwrap();
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        Err("Windows didn't let the updater replace Keystrap's files.".to_string())
    } else {
        Err("Keystrap's files are in use. Close Keystrap and try again.".to_string())
    }
}

fn reports_allowed() -> bool {
    let Ok(text) = fs::read_to_string(&*STATE_FILE) else {
        return true;
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return true;
    };
    val.get("settings")
        .and_then(|s| s.get("crashReports"))
        .and_then(|c| c.as_bool())
        .unwrap_or(true)
}

fn notify_updated(from: &str, release: &Release) {
    if !reports_allowed() {
        log::write("Update notice not sent: crash reports are off");
        return;
    }
    let n = Notification::new(
        NotificationKind::MajorUpdate,
        format!("Keystrap {}", release.version),
        "An installed copy of Keystrap updated itself.",
    )
    .field(
        &format!("{} Update", release.version),
        &format!("Installed over {} from {}.", from, release.asset_name),
    )
    .field("Windows", "Windows 10/11 64-bit");

    let ok = WebhookService::send(&n, Duration::from_secs(5));
    if ok {
        log::write("Update notice sent");
    } else {
        log::write(format!(
            "Update notice couldn't be sent: {}",
            WebhookService::last_error().unwrap_or_default()
        ));
    }
}

fn finish_update(shared: &UpdaterShared, delay_ms: u64) {
    shared.busy.store(false, Ordering::SeqCst);
    if !shared.options.no_launch && find_keystrap_pids(&shared.keystrap_exe()).is_empty() {
        launch_keystrap(shared);
    }
    if delay_ms > 0 {
        thread::sleep(Duration::from_millis(delay_ms));
    }
    let _ = shared.proxy.send_event(UpdaterEvent::CloseNow);
}

fn launch_keystrap(shared: &UpdaterShared) {
    let exe = shared.keystrap_exe();
    if !exe.exists() {
        return;
    }
    match Command::new(&exe).current_dir(&shared.options.dir).spawn() {
        Ok(_) => log::write("Started Keystrap"),
        Err(e) => log::write(format!("Couldn't start Keystrap: {}", e)),
    }
}

fn configure_win32_window(window: &Window) {
    if let Ok(handle) = window.window_handle() {
        if let RawWindowHandle::Win32(h) = handle.as_raw() {
            unsafe {
                let hwnd = HWND(h.hwnd.get() as *mut std::ffi::c_void);
                let round: i32 = 2;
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
            }
        }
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
