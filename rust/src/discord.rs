use crate::log;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const OP_HANDSHAKE: i32 = 0;
const OP_FRAME: i32 = 1;
const OP_CLOSE: i32 = 2;
const OP_PING: i32 = 3;
const OP_PONG: i32 = 4;

struct State {
    enabled: bool,
    app_id: String,
    activity: Option<Value>,
    connecting: bool,
    disposed: bool,
    last_state: String,
    pipe_writer: Option<File>,
    generation: u64,
}

pub struct DiscordPresence {
    state: Arc<Mutex<State>>,
    status_cb: Arc<dyn Fn(&str, Option<&str>) + Send + Sync + 'static>,
    pid: u32,
}

impl DiscordPresence {
    pub fn new(status_cb: Arc<dyn Fn(&str, Option<&str>) + Send + Sync + 'static>) -> Self {
        let state = Arc::new(Mutex::new(State {
            enabled: false,
            app_id: String::new(),
            activity: None,
            connecting: false,
            disposed: false,
            last_state: String::new(),
            pipe_writer: None,
            generation: 0,
        }));
        let pid = std::process::id();

        let state_retry = Arc::clone(&state);
        let cb_retry = Arc::clone(&status_cb);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(15));
            let should_try = {
                let st = state_retry.lock();
                if st.disposed {
                    break;
                }
                st.enabled
                    && Self::valid_app_id(&st.app_id)
                    && st.pipe_writer.is_none()
                    && !st.connecting
            };
            if should_try {
                Self::try_connect(Arc::clone(&state_retry), Arc::clone(&cb_retry), pid);
            }
        });

        Self {
            state,
            status_cb,
            pid,
        }
    }

    pub fn valid_app_id(id: &str) -> bool {
        (17..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
    }

    pub fn configure(&self, on: bool, id: &str) {
        let old_writer = {
            let mut st = self.state.lock();
            if st.disposed {
                return;
            }
            let changed = on != st.enabled || id != st.app_id;
            st.enabled = on;
            st.app_id = id.to_string();
            if !changed {
                return;
            }
            st.generation += 1;
            st.pipe_writer.take()
        };

        let pid = self.pid;
        if let Some(mut w) = old_writer {
            thread::spawn(move || {
                Self::clear_and_close(&mut w, pid);
            });
        }

        if !on {
            self.report("off", None);
            return;
        }
        if !Self::valid_app_id(id) {
            self.report("no-id", None);
            return;
        }

        let state_clone = Arc::clone(&self.state);
        let cb_clone = Arc::clone(&self.status_cb);
        thread::spawn(move || {
            Self::try_connect(state_clone, cb_clone, pid);
        });
    }

    pub fn set_activity(&self, activity: Value) {
        {
            let mut st = self.state.lock();
            if st.disposed {
                return;
            }
            st.activity = Some(activity);
        }
        let state_clone = Arc::clone(&self.state);
        let pid = self.pid;
        thread::spawn(move || {
            Self::send_activity(&state_clone, pid);
        });
    }

    pub fn dispose(&self) {
        let old_writer = {
            let mut st = self.state.lock();
            if st.disposed {
                return;
            }
            st.disposed = true;
            st.enabled = false;
            st.generation += 1;
            st.pipe_writer.take()
        };
        if let Some(mut w) = old_writer {
            let pid = self.pid;
            let handle = thread::spawn(move || {
                Self::clear_and_close(&mut w, pid);
            });
            let _ = handle.join();
        }
    }

    fn report(&self, state_name: &str, detail: Option<&str>) {
        Self::report_with(&self.state, &self.status_cb, state_name, detail);
    }

    fn report_with(
        state: &Arc<Mutex<State>>,
        cb: &Arc<dyn Fn(&str, Option<&str>) + Send + Sync + 'static>,
        state_name: &str,
        detail: Option<&str>,
    ) {
        {
            let mut st = state.lock();
            if st.disposed {
                return;
            }
            st.last_state = state_name.to_string();
        }
        cb(state_name, detail);
    }

    fn try_connect(
        state: Arc<Mutex<State>>,
        cb: Arc<dyn Fn(&str, Option<&str>) + Send + Sync + 'static>,
        pid: u32,
    ) {
        let (id, gen, announce_connecting) = {
            let mut st = state.lock();
            if st.disposed
                || !st.enabled
                || !Self::valid_app_id(&st.app_id)
                || st.pipe_writer.is_some()
                || st.connecting
            {
                return;
            }
            st.connecting = true;
            (
                st.app_id.clone(),
                st.generation,
                st.last_state != "connected",
            )
        };

        if announce_connecting {
            Self::report_with(&state, &cb, "connecting", None);
        }

        let mut connected_pipe: Option<File> = None;
        for i in 0..10 {
            let pipe_name = format!(r"\\.\pipe\discord-ipc-{}", i);
            if let Ok(f) = OpenOptions::new().read(true).write(true).open(&pipe_name) {
                connected_pipe = Some(f);
                break;
            }
        }

        let Some(mut pipe) = connected_pipe else {
            state.lock().connecting = false;
            Self::report_with(&state, &cb, "no-discord", None);
            return;
        };

        // Handshake
        let handshake_payload = json!({
            "v": 1,
            "client_id": id,
        });
        if Self::write_frame(&mut pipe, OP_HANDSHAKE, &handshake_payload).is_err() {
            state.lock().connecting = false;
            Self::report_with(&state, &cb, "no-discord", None);
            return;
        }

        let Ok((op, reply)) = Self::read_frame(&mut pipe) else {
            state.lock().connecting = false;
            Self::report_with(&state, &cb, "no-discord", None);
            return;
        };

        if op == OP_CLOSE
            || reply.get("evt").and_then(|v| v.as_str()) == Some("ERROR")
        {
            let msg = reply
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Discord closed the connection.")
                .to_string();
            log::write(format!("Discord rejected the handshake: {}", msg));
            state.lock().connecting = false;
            Self::report_with(&state, &cb, "error", Some(&msg));
            return;
        }

        let user = reply
            .get("data")
            .and_then(|d| d.get("user"))
            .and_then(|u| {
                u.get("global_name")
                    .and_then(|v| v.as_str())
                    .or_else(|| u.get("username").and_then(|v| v.as_str()))
            })
            .map(|s| s.to_string());

        let Ok(writer_clone) = pipe.try_clone() else {
            state.lock().connecting = false;
            Self::report_with(&state, &cb, "no-discord", None);
            return;
        };

        {
            let mut st = state.lock();
            st.connecting = false;
            if st.disposed || !st.enabled || st.app_id != id || st.generation != gen {
                return;
            }
            st.pipe_writer = Some(writer_clone);
        }

        log::write(format!(
            "Connected to Discord{}",
            user.as_ref().map(|u| format!(" as {}", u)).unwrap_or_default()
        ));
        Self::report_with(&state, &cb, "connected", user.as_deref());
        Self::send_activity(&state, pid);

        // Reader thread
        let state_reader = Arc::clone(&state);
        let cb_reader = Arc::clone(&cb);
        thread::spawn(move || {
            let mut reader_pipe = pipe;
            while let Ok((op, msg)) = Self::read_frame(&mut reader_pipe) {
                if op == OP_PING {
                    let _ = Self::write_frame(&mut reader_pipe, OP_PONG, &msg);
                    continue;
                }
                if op == OP_CLOSE {
                    break;
                }
                if msg.get("evt").and_then(|v| v.as_str()) == Some("ERROR") {
                    let err_msg = msg
                        .get("data")
                        .and_then(|d| d.get("message"))
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown error");
                    log::write(format!("Discord refused the activity: {}", err_msg));
                }
            }
            let lost = {
                let mut st = state_reader.lock();
                if st.generation == gen && st.pipe_writer.is_some() {
                    st.pipe_writer = None;
                    st.enabled && !st.disposed
                } else {
                    false
                }
            };
            if lost {
                log::write("Lost the connection to Discord; retrying");
                Self::report_with(&state_reader, &cb_reader, "no-discord", None);
            }
        });
    }

    fn send_activity(state: &Arc<Mutex<State>>, pid: u32) {
        let (mut writer, activity) = {
            let st = state.lock();
            let Some(ref w) = st.pipe_writer else { return };
            let Some(ref a) = st.activity else { return };
            let Ok(w_clone) = w.try_clone() else { return };
            (w_clone, a.clone())
        };
        let nonce = format!(
            "{:x}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": pid,
                "activity": activity,
            },
            "nonce": nonce,
        });
        if let Err(e) = Self::write_frame(&mut writer, OP_FRAME, &payload) {
            log::write(format!("Sending presence to Discord failed: {}", e));
        }
    }

    fn clear_and_close(writer: &mut File, pid: u32) {
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": pid },
            "nonce": "clear",
        });
        let _ = Self::write_frame(writer, OP_FRAME, &payload);
    }

    fn write_frame(pipe: &mut File, op: i32, payload: &Value) -> std::io::Result<()> {
        let body = payload.to_string().into_bytes();
        let mut frame = Vec::with_capacity(8 + body.len());
        frame.extend_from_slice(&op.to_le_bytes());
        frame.extend_from_slice(&(body.len() as i32).to_le_bytes());
        frame.extend_from_slice(&body);
        pipe.write_all(&frame)
    }

    fn read_frame(pipe: &mut File) -> Result<(i32, Value), String> {
        let mut head = [0u8; 8];
        pipe.read_exact(&mut head).map_err(|e| e.to_string())?;
        let op = i32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let len = i32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        if !(0..=(1 << 20)).contains(&len) {
            return Err("Bad frame from Discord".to_string());
        }
        let mut body = vec![0u8; len as usize];
        pipe.read_exact(&mut body).map_err(|e| e.to_string())?;
        let val: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        Ok((op, val))
    }
}
