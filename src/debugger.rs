use crate::compiler::compile_rust_source;
use crate::gdb_mi::{find_field, find_str, mi_error_msg, mi_quote, parse_mi_line, MiRecord, MiValue};
use crate::json::JsonValue;
use crate::pty::{poll_read_fd, send_signal, Pty, SIGINT, SIGKILL};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct BreakpointSpec {
    pub line: u32,
    pub condition: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct BreakpointInfo {
    pub id: String,
    pub line: u32,
    pub enabled: bool,
    pub condition: Option<String>,
    pub hits: u32,
    pub func: String,
}

impl BreakpointInfo {
    fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("id", JsonValue::str(&self.id)),
            ("line", JsonValue::uint(self.line as u64)),
            ("enabled", JsonValue::Bool(self.enabled)),
            (
                "condition",
                match &self.condition {
                    Some(c) => JsonValue::str(c),
                    None => JsonValue::Null,
                },
            ),
            ("hits", JsonValue::uint(self.hits as u64)),
            ("func", JsonValue::str(&self.func)),
        ])
    }
}

#[derive(Debug, Clone)]
pub struct EventItem {
    pub id: u64,
    pub event_type: String,
    pub payload: String,
}

/// Broadcast buffer for SSE clients attached to a session.
pub struct EventHub {
    inner: Mutex<EventHubInner>,
    cv: Condvar,
}

struct EventHubInner {
    next_id: u64,
    events: Vec<EventItem>,
    closed: bool,
}

impl EventHub {
    pub fn new() -> Self {
        EventHub {
            inner: Mutex::new(EventHubInner {
                next_id: 1,
                events: Vec::new(),
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }

    pub fn emit(&self, event_type: &str, data: JsonValue) {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.events.push(EventItem {
            id,
            event_type: event_type.to_string(),
            payload: data.to_json_string(),
        });
        if inner.events.len() > 500 {
            let drain_count = inner.events.len() - 500;
            inner.events.drain(0..drain_count);
        }
        self.cv.notify_all();
    }

    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        self.cv.notify_all();
    }

    /// Blocks until events with id > `after_id` arrive or timeout expires.
    /// Returns `(events, is_closed)`.
    pub fn wait_since(&self, after_id: u64, timeout: Duration) -> (Vec<EventItem>, bool) {
        let mut inner = self.inner.lock().unwrap();
        let has_new = |st: &EventHubInner| st.events.iter().any(|e| e.id > after_id) || st.closed;
        if !has_new(&inner) {
            let (guard, _) = self.cv.wait_timeout(inner, timeout).unwrap();
            inner = guard;
        }
        let items: Vec<EventItem> = inner
            .events
            .iter()
            .filter(|e| e.id > after_id)
            .cloned()
            .collect();
        (items, inner.closed)
    }
}

#[derive(Debug)]
struct MiResponse {
    class: String,
    results: Vec<(String, MiValue)>,
}

enum AsyncEvent {
    Stopped {
        reason: String,
        results: Vec<(String, MiValue)>,
    },
    Running,
    GdbExited,
}

struct GdbClient {
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    next_token: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<MiResponse>>>>,
    inferior_pid: Arc<Mutex<Option<i32>>>,
    alive: Arc<AtomicBool>,
}

impl GdbClient {
    fn send_mi(&self, cmd: &str, timeout: Duration) -> Result<MiResponse, String> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err("GDB session is not active".to_string());
        }
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut map = self.pending.lock().unwrap();
            map.insert(token, tx);
        }
        {
            let mut stdin = self.stdin.lock().unwrap();
            if let Err(e) = writeln!(stdin, "{}{}", token, cmd).and_then(|_| stdin.flush()) {
                self.pending.lock().unwrap().remove(&token);
                return Err(format!("Failed writing to GDB: {}", e));
            }
        }
        match rx.recv_timeout(timeout) {
            Ok(resp) => Ok(resp),
            Err(_) => {
                self.pending.lock().unwrap().remove(&token);
                Err(format!("Timed out waiting for GDB response to `{}`", cmd))
            }
        }
    }

    fn interrupt(&self) -> bool {
        if let Some(pid) = *self.inferior_pid.lock().unwrap() {
            send_signal(pid, SIGINT)
        } else {
            false
        }
    }

    fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(pid) = *self.inferior_pid.lock().unwrap() {
            send_signal(pid, SIGKILL);
        }
        if let Ok(mut stdin) = self.stdin.lock() {
            let _ = writeln!(stdin, "-gdb-exit");
            let _ = stdin.flush();
        }
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

enum SessionRuntime {
    Debug {
        gdb: Arc<GdbClient>,
        pty: Arc<Pty>,
        source_path: PathBuf,
        watches: Arc<Mutex<Vec<String>>>,
        var_objs: Arc<Mutex<Vec<String>>>,
        active_frame: Arc<Mutex<u32>>,
        state: Arc<Mutex<String>>,
    },
    Run {
        child: Arc<Mutex<Option<Child>>>,
        pty: Arc<Pty>,
        state: Arc<Mutex<String>>,
    },
}

pub struct Session {
    pub id: String,
    pub hub: Arc<EventHub>,
    work_dir: PathBuf,
    stop_flag: Arc<AtomicBool>,
    runtime: Mutex<Option<SessionRuntime>>,
    created_at: Instant,
}

impl Session {
    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let rt = self.runtime.lock().unwrap().take();
        if let Some(runtime) = rt {
            match runtime {
                SessionRuntime::Debug { gdb, state, .. } => {
                    gdb.kill();
                    *state.lock().unwrap() = "exited".to_string();
                }
                SessionRuntime::Run { child, state, .. } => {
                    if let Some(mut ch) = child.lock().unwrap().take() {
                        let _ = ch.kill();
                        let _ = ch.wait();
                    }
                    *state.lock().unwrap() = "exited".to_string();
                }
            }
        }
        self.hub.emit(
            "status",
            JsonValue::obj(vec![
                ("state", JsonValue::str("exited")),
                ("reason", JsonValue::str("stopped-by-user")),
            ]),
        );
        self.hub.close();
        let _ = fs::remove_dir_all(&self.work_dir);
    }

    pub fn send_stdin(&self, input: &str) -> Result<(), String> {
        let guard = self.runtime.lock().unwrap();
        match guard.as_ref() {
            Some(SessionRuntime::Debug { pty, .. }) | Some(SessionRuntime::Run { pty, .. }) => {
                pty.write_input(input.as_bytes())
                    .map_err(|e| format!("Failed to write stdin: {}", e))
            }
            None => Err("No active program running".to_string()),
        }
    }

    pub fn command(&self, action: &str) -> Result<JsonValue, String> {
        let (gdb, active_frame) = {
            let guard = self.runtime.lock().unwrap();
            match guard.as_ref() {
                Some(SessionRuntime::Debug {
                    gdb, active_frame, ..
                }) => (Arc::clone(gdb), Arc::clone(active_frame)),
                _ => return Err("No active debug session".to_string()),
            }
        };

        if matches!(action, "next" | "step" | "finish") && *active_frame.lock().unwrap() != 0 {
            let _ = gdb.send_mi("-stack-select-frame 0", Duration::from_secs(3));
            *active_frame.lock().unwrap() = 0;
        }

        match action {
            "continue" => {
                let resp = gdb.send_mi("-exec-continue", Duration::from_secs(5))?;
                if resp.class == "error" {
                    return Err(mi_error_msg(&resp.results));
                }
                Ok(JsonValue::obj(vec![("ok", JsonValue::Bool(true))]))
            }
            "next" => {
                let resp = gdb.send_mi("-exec-next", Duration::from_secs(5))?;
                if resp.class == "error" {
                    return Err(mi_error_msg(&resp.results));
                }
                Ok(JsonValue::obj(vec![("ok", JsonValue::Bool(true))]))
            }
            "step" => {
                let resp = gdb.send_mi("-exec-step", Duration::from_secs(5))?;
                if resp.class == "error" {
                    return Err(mi_error_msg(&resp.results));
                }
                Ok(JsonValue::obj(vec![("ok", JsonValue::Bool(true))]))
            }
            "finish" => {
                let resp = gdb.send_mi("-exec-finish", Duration::from_secs(5))?;
                if resp.class == "error" {
                    return Err(mi_error_msg(&resp.results));
                }
                Ok(JsonValue::obj(vec![("ok", JsonValue::Bool(true))]))
            }
            "pause" => {
                let sent = gdb.interrupt();
                Ok(JsonValue::obj(vec![
                    ("ok", JsonValue::Bool(true)),
                    ("interrupted", JsonValue::Bool(sent)),
                ]))
            }
            _ => Err(format!("Unknown debug command: {}", action)),
        }
    }

    pub fn select_frame(&self, level: u32) -> Result<JsonValue, String> {
        let (gdb, source_path, watches, var_objs, active_frame) = {
            let guard = self.runtime.lock().unwrap();
            match guard.as_ref() {
                Some(SessionRuntime::Debug {
                    gdb,
                    source_path,
                    watches,
                    var_objs,
                    active_frame,
                    ..
                }) => (
                    Arc::clone(gdb),
                    source_path.clone(),
                    Arc::clone(watches),
                    Arc::clone(var_objs),
                    Arc::clone(active_frame),
                ),
                _ => return Err("No active debug session".to_string()),
            }
        };

        let resp = gdb.send_mi(
            &format!("-stack-select-frame {}", level),
            Duration::from_secs(5),
        )?;
        if resp.class == "error" {
            return Err(mi_error_msg(&resp.results));
        }
        *active_frame.lock().unwrap() = level;
        let snapshot = collect_snapshot(&gdb, &source_path, &watches, &var_objs, level);
        self.hub.emit("state_snapshot", snapshot.clone());
        Ok(snapshot)
    }

    pub fn evaluate(&self, expr: &str, raw_gdb: bool) -> Result<JsonValue, String> {
        let gdb = {
            let guard = self.runtime.lock().unwrap();
            match guard.as_ref() {
                Some(SessionRuntime::Debug { gdb, .. }) => Arc::clone(gdb),
                _ => return Err("No active debug session".to_string()),
            }
        };

        if raw_gdb {
            let cmd = format!("-interpreter-exec console {}", mi_quote(expr));
            let resp = gdb.send_mi(&cmd, Duration::from_secs(5))?;
            if resp.class == "error" {
                return Err(mi_error_msg(&resp.results));
            }
            return Ok(JsonValue::obj(vec![
                ("ok", JsonValue::Bool(true)),
                ("value", JsonValue::str("Executed GDB command (see console output)")),
            ]));
        }

        let cmd = format!("-data-evaluate-expression {}", mi_quote(expr));
        let resp = gdb.send_mi(&cmd, Duration::from_secs(5))?;
        if resp.class == "error" {
            return Err(mi_error_msg(&resp.results));
        }
        let val = find_str(&resp.results, "value").unwrap_or("").to_string();
        Ok(JsonValue::obj(vec![
            ("ok", JsonValue::Bool(true)),
            ("expr", JsonValue::str(expr)),
            ("value", JsonValue::str(val)),
        ]))
    }

    pub fn list_var_children(&self, var_name: &str) -> Result<JsonValue, String> {
        let gdb = {
            let guard = self.runtime.lock().unwrap();
            match guard.as_ref() {
                Some(SessionRuntime::Debug { gdb, .. }) => Arc::clone(gdb),
                _ => return Err("No active debug session".to_string()),
            }
        };

        // Limit expansion to first 64 elements so huge Vecs never stall GDB
        let cmd = format!(
            "-var-list-children --all-values {} 0 64",
            mi_quote(var_name)
        );
        let resp = gdb.send_mi(&cmd, Duration::from_secs(5))?;
        if resp.class == "error" {
            return Err(mi_error_msg(&resp.results));
        }
        let mut children_json = Vec::new();
        if let Some(list) = find_field(&resp.results, "children").and_then(|v| v.as_list()) {
            for entry in list {
                let Some(child) = entry.get("child") else {
                    continue;
                };
                let cname = child.get_str("name").unwrap_or("");
                let exp = child.get_str("exp").unwrap_or(cname);
                let val = child.get_str("value").unwrap_or("");
                let ty = child.get_str("type").unwrap_or("");
                let numchild: u32 = child
                    .get_str("numchild")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let dynamic = child.get_str("dynamic") == Some("1");
                let has_more = child.get_str("has_more") == Some("1");
                let expandable = numchild > 0 || dynamic || has_more;

                children_json.push(JsonValue::obj(vec![
                    ("var_obj", JsonValue::str(cname)),
                    ("name", JsonValue::str(exp)),
                    ("value", JsonValue::str(val)),
                    ("type", JsonValue::str(ty)),
                    ("expandable", JsonValue::Bool(expandable)),
                ]));
            }
        }
        let has_more = find_str(&resp.results, "has_more") == Some("1");
        Ok(JsonValue::obj(vec![
            ("children", JsonValue::Array(children_json)),
            ("has_more", JsonValue::Bool(has_more)),
        ]))
    }

    pub fn sync_breakpoints(&self, specs: &[BreakpointSpec]) -> Result<JsonValue, String> {
        let (gdb, source_path, state) = {
            let guard = self.runtime.lock().unwrap();
            match guard.as_ref() {
                Some(SessionRuntime::Debug {
                    gdb,
                    source_path,
                    state,
                    ..
                }) => (Arc::clone(gdb), source_path.clone(), Arc::clone(state)),
                _ => return Err("No active debug session".to_string()),
            }
        };

        if state.lock().unwrap().as_str() != "paused" {
            return Ok(JsonValue::obj(vec![
                ("ok", JsonValue::Bool(true)),
                ("deferred", JsonValue::Bool(true)),
            ]));
        }

        let _ = gdb.send_mi("-break-delete", Duration::from_secs(3));
        for bp in specs {
            let _ = insert_breakpoint(&gdb, &source_path, bp);
        }
        let bps = list_breakpoints(&gdb);
        let bps_json = JsonValue::Array(bps.iter().map(|b| b.to_json()).collect());
        self.hub.emit(
            "breakpoint_updated",
            JsonValue::obj(vec![("breakpoints", bps_json.clone())]),
        );
        Ok(JsonValue::obj(vec![
            ("ok", JsonValue::Bool(true)),
            ("breakpoints", bps_json),
        ]))
    }

    pub fn update_watches(&self, new_watches: Vec<String>) -> Result<JsonValue, String> {
        let (gdb, source_path, watches, var_objs, active_frame, state) = {
            let guard = self.runtime.lock().unwrap();
            match guard.as_ref() {
                Some(SessionRuntime::Debug {
                    gdb,
                    source_path,
                    watches,
                    var_objs,
                    active_frame,
                    state,
                    ..
                }) => (
                    Arc::clone(gdb),
                    source_path.clone(),
                    Arc::clone(watches),
                    Arc::clone(var_objs),
                    Arc::clone(active_frame),
                    Arc::clone(state),
                ),
                _ => return Err("No active debug session".to_string()),
            }
        };

        *watches.lock().unwrap() = new_watches;
        if state.lock().unwrap().as_str() == "paused" {
            let lvl = *active_frame.lock().unwrap();
            let snapshot = collect_snapshot(&gdb, &source_path, &watches, &var_objs, lvl);
            self.hub.emit("state_snapshot", snapshot.clone());
            return Ok(snapshot);
        }
        Ok(JsonValue::obj(vec![("ok", JsonValue::Bool(true))]))
    }
}

pub struct SessionManager {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    next_id: AtomicU64,
}

impl SessionManager {
    pub fn new() -> Self {
        SessionManager {
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn stop_session(&self, id: &str) -> bool {
        if let Some(sess) = self.sessions.lock().unwrap().remove(id) {
            sess.stop();
            true
        } else {
            false
        }
    }

    fn cleanup_old_sessions(&self) {
        let mut map = self.sessions.lock().unwrap();
        // Keep at most 8 concurrent sessions; evict oldest if exceeded
        if map.len() >= 8 {
            if let Some(oldest_id) = map
                .values()
                .min_by_key(|s| s.created_at)
                .map(|s| s.id.clone())
            {
                if let Some(old) = map.remove(&oldest_id) {
                    old.stop();
                }
            }
        }
    }

    fn alloc_session(&self) -> Arc<Session> {
        self.cleanup_old_sessions();
        let num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = format!("s{}_{}", std::process::id(), num);
        let work_dir = PathBuf::from(format!("/tmp/rust_web_executer/{}", id));
        let sess = Arc::new(Session {
            id: id.clone(),
            hub: Arc::new(EventHub::new()),
            work_dir,
            stop_flag: Arc::new(AtomicBool::new(false)),
            runtime: Mutex::new(None),
            created_at: Instant::now(),
        });
        self.sessions.lock().unwrap().insert(id, Arc::clone(&sess));
        sess
    }

    /// Compile and run directly (non-debug execution) with PTY streaming & interactive stdin.
    pub fn start_run(&self, code: &str, edition: &str) -> Result<JsonValue, String> {
        let sess = self.alloc_session();
        sess.hub.emit(
            "status",
            JsonValue::obj(vec![("state", JsonValue::str("compiling"))]),
        );

        let compile = compile_rust_source(&sess.work_dir, code, edition, false)?;
        sess.hub.emit("compile", compile.to_json());

        if !compile.success {
            sess.hub.emit(
                "status",
                JsonValue::obj(vec![
                    ("state", JsonValue::str("error")),
                    ("reason", JsonValue::str("compile-failed")),
                ]),
            );
            return Ok(JsonValue::obj(vec![
                ("session_id", JsonValue::str(&sess.id)),
                ("compiled", JsonValue::Bool(false)),
                ("compile", compile.to_json()),
            ]));
        }

        let pty = Arc::new(Pty::open().map_err(|e| format!("Failed to open PTY: {}", e))?);
        let slave_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pty.slave_path())
            .map_err(|e| format!("Failed to open PTY slave: {}", e))?;
        let slave_out = slave_file
            .try_clone()
            .map_err(|e| format!("Failed to clone PTY slave: {}", e))?;
        let slave_err = slave_file
            .try_clone()
            .map_err(|e| format!("Failed to clone PTY slave: {}", e))?;

        let child = Command::new(&compile.binary_path)
            .stdin(Stdio::from(slave_file))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err))
            .spawn()
            .map_err(|e| format!("Failed to run compiled binary: {}", e))?;

        let child_arc = Arc::new(Mutex::new(Some(child)));
        let state = Arc::new(Mutex::new("running".to_string()));
        *sess.runtime.lock().unwrap() = Some(SessionRuntime::Run {
            child: Arc::clone(&child_arc),
            pty: Arc::clone(&pty),
            state: Arc::clone(&state),
        });

        sess.hub.emit(
            "status",
            JsonValue::obj(vec![("state", JsonValue::str("running"))]),
        );

        // PTY output reader thread
        spawn_pty_reader(
            Arc::clone(&pty),
            Arc::clone(&sess.hub),
            Arc::clone(&sess.stop_flag),
        );

        // Waiter thread to emit exit status & duration
        let hub_wait = Arc::clone(&sess.hub);
        let stop_wait = Arc::clone(&sess.stop_flag);
        let state_wait = Arc::clone(&state);
        let start_time = Instant::now();
        thread::spawn(move || {
            let mut exit_code: Option<i32> = None;
            loop {
                if stop_wait.load(Ordering::SeqCst) {
                    break;
                }
                let done = {
                    let mut guard = child_arc.lock().unwrap();
                    if let Some(ch) = guard.as_mut() {
                        match ch.try_wait() {
                            Ok(Some(status)) => {
                                exit_code = status.code();
                                *guard = None;
                                true
                            }
                            Ok(None) => false,
                            Err(_) => true,
                        }
                    } else {
                        true
                    }
                };
                if done {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            // Give PTY reader a moment to flush trailing bytes
            thread::sleep(Duration::from_millis(60));
            stop_wait.store(true, Ordering::SeqCst);
            *state_wait.lock().unwrap() = "exited".to_string();
            let elapsed_ms = start_time.elapsed().as_millis() as u64;
            hub_wait.emit(
                "status",
                JsonValue::obj(vec![
                    ("state", JsonValue::str("exited")),
                    ("reason", JsonValue::str("exited-normally")),
                    (
                        "exit_code",
                        match exit_code {
                            Some(c) => JsonValue::int(c as i64),
                            None => JsonValue::Null,
                        },
                    ),
                    ("duration_ms", JsonValue::uint(elapsed_ms)),
                ]),
            );
        });

        Ok(JsonValue::obj(vec![
            ("session_id", JsonValue::str(&sess.id)),
            ("compiled", JsonValue::Bool(true)),
            ("compile", compile.to_json()),
        ]))
    }

    /// Compile with debug info and launch an interactive `rust-gdb --interpreter=mi3` session.
    pub fn start_debug(
        &self,
        code: &str,
        edition: &str,
        breakpoints: &[BreakpointSpec],
        watches: Vec<String>,
        skip_std: bool,
    ) -> Result<JsonValue, String> {
        let sess = self.alloc_session();
        sess.hub.emit(
            "status",
            JsonValue::obj(vec![("state", JsonValue::str("compiling"))]),
        );

        let compile = compile_rust_source(&sess.work_dir, code, edition, true)?;
        sess.hub.emit("compile", compile.to_json());

        if !compile.success {
            sess.hub.emit(
                "status",
                JsonValue::obj(vec![
                    ("state", JsonValue::str("error")),
                    ("reason", JsonValue::str("compile-failed")),
                ]),
            );
            return Ok(JsonValue::obj(vec![
                ("session_id", JsonValue::str(&sess.id)),
                ("compiled", JsonValue::Bool(false)),
                ("compile", compile.to_json()),
            ]));
        }

        let pty = Arc::new(Pty::open().map_err(|e| format!("Failed to open PTY: {}", e))?);

        let gdb_bin = if Command::new("rust-gdb").arg("--version").output().is_ok() {
            "rust-gdb"
        } else {
            "gdb"
        };

        let mut child = Command::new(gdb_bin)
            .arg("--quiet")
            .arg("--interpreter=mi3")
            .arg(&compile.binary_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to launch {}: {}", gdb_bin, e))?;

        let child_stdin = child.stdin.take().ok_or("Failed to capture GDB stdin")?;
        let child_stdout = child.stdout.take().ok_or("Failed to capture GDB stdout")?;
        let child_stderr = child.stderr.take().ok_or("Failed to capture GDB stderr")?;

        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<MiResponse>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let inferior_pid: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));
        let alive = Arc::new(AtomicBool::new(true));

        let gdb = Arc::new(GdbClient {
            stdin: Mutex::new(child_stdin),
            child: Mutex::new(child),
            next_token: AtomicU64::new(1),
            pending: Arc::clone(&pending),
            inferior_pid: Arc::clone(&inferior_pid),
            alive: Arc::clone(&alive),
        });

        let (async_tx, async_rx) = mpsc::channel::<AsyncEvent>();

        // GDB stderr forwarder
        let hub_err = Arc::clone(&sess.hub);
        thread::spawn(move || {
            let reader = BufReader::new(child_stderr);
            for line in reader.lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    hub_err.emit(
                        "output",
                        JsonValue::obj(vec![
                            ("stream", JsonValue::str("console")),
                            ("text", JsonValue::str(format!("{}\n", line))),
                        ]),
                    );
                }
            }
        });

        // GDB MI stdout reader thread
        let hub_mi = Arc::clone(&sess.hub);
        let pending_reader = Arc::clone(&pending);
        let pid_reader = Arc::clone(&inferior_pid);
        let alive_reader = Arc::clone(&alive);
        thread::spawn(move || {
            let reader = BufReader::new(child_stdout);
            for line in reader.lines().map_while(Result::ok) {
                match parse_mi_line(&line) {
                    MiRecord::Result {
                        token: Some(tok),
                        class,
                        results,
                    } => {
                        let tx = pending_reader.lock().unwrap().remove(&tok);
                        if let Some(tx) = tx {
                            let _ = tx.send(MiResponse { class, results });
                        }
                    }
                    MiRecord::ExecAsync { class, results, .. } => {
                        if class == "stopped" {
                            let reason = find_str(&results, "reason")
                                .unwrap_or("stopped")
                                .to_string();
                            let _ = async_tx.send(AsyncEvent::Stopped { reason, results });
                        } else if class == "running" {
                            let _ = async_tx.send(AsyncEvent::Running);
                        }
                    }
                    MiRecord::NotifyAsync { class, results, .. } => {
                        if class == "thread-group-started" {
                            if let Some(pid) =
                                find_str(&results, "pid").and_then(|s| s.parse::<i32>().ok())
                            {
                                *pid_reader.lock().unwrap() = Some(pid);
                            }
                        } else if class == "thread-group-exited" {
                            *pid_reader.lock().unwrap() = None;
                        }
                    }
                    MiRecord::ConsoleStream(text) => {
                        // Filter noisy GDB startup boilerplate
                        if !text.contains("Using host libthread_db")
                            && !text.contains("[Thread debugging using")
                        {
                            hub_mi.emit(
                                "output",
                                JsonValue::obj(vec![
                                    ("stream", JsonValue::str("console")),
                                    ("text", JsonValue::str(text)),
                                ]),
                            );
                        }
                    }
                    MiRecord::TargetStream(text) => {
                        hub_mi.emit(
                            "output",
                            JsonValue::obj(vec![
                                ("stream", JsonValue::str("stdout")),
                                ("text", JsonValue::str(text)),
                            ]),
                        );
                    }
                    _ => {}
                }
            }
            alive_reader.store(false, Ordering::SeqCst);
            let _ = async_tx.send(AsyncEvent::GdbExited);
        });

        // Start PTY output reader for inferior stdout/stderr
        spawn_pty_reader(
            Arc::clone(&pty),
            Arc::clone(&sess.hub),
            Arc::clone(&sess.stop_flag),
        );

        let watches_arc = Arc::new(Mutex::new(watches));
        let var_objs_arc = Arc::new(Mutex::new(Vec::<String>::new()));
        let active_frame_arc = Arc::new(Mutex::new(0u32));
        let state_arc = Arc::new(Mutex::new("running".to_string()));

        *sess.runtime.lock().unwrap() = Some(SessionRuntime::Debug {
            gdb: Arc::clone(&gdb),
            pty: Arc::clone(&pty),
            source_path: compile.source_path.clone(),
            watches: Arc::clone(&watches_arc),
            var_objs: Arc::clone(&var_objs_arc),
            active_frame: Arc::clone(&active_frame_arc),
            state: Arc::clone(&state_arc),
        });

        // Configure GDB MI session
        let _ = gdb.send_mi("-gdb-set debuginfod enabled off", Duration::from_secs(5));
        let _ = gdb.send_mi("-gdb-set pagination off", Duration::from_secs(5));
        let _ = gdb.send_mi("-gdb-set print elements 64", Duration::from_secs(5));
        let _ = gdb.send_mi("-gdb-set print repeats 0", Duration::from_secs(5));
        let _ = gdb.send_mi("-enable-pretty-printing", Duration::from_secs(5));
        let _ = gdb.send_mi(
            &format!("-inferior-tty-set {}", mi_quote(pty.slave_path())),
            Duration::from_secs(5),
        );

        if skip_std {
            let _ = gdb.send_mi(
                "-interpreter-exec console \"skip -gfi /rustc/*\"",
                Duration::from_secs(5),
            );
            let _ = gdb.send_mi(
                "-interpreter-exec console \"skip -rfu ^(core|alloc|std)::\"",
                Duration::from_secs(5),
            );
        }

        // Insert user breakpoints; if none are set/enabled, auto-break at main()
        let active_bps: Vec<&BreakpointSpec> =
            breakpoints.iter().filter(|b| b.enabled).collect();
        if breakpoints.is_empty() || active_bps.is_empty() {
            let _ = gdb.send_mi("-break-insert -t main::main", Duration::from_secs(5));
            sess.hub.emit(
                "output",
                JsonValue::obj(vec![
                    ("stream", JsonValue::str("system")),
                    (
                        "text",
                        JsonValue::str("未设置启用断点，已自动在 main() 入口处暂停。\n"),
                    ),
                ]),
            );
        }
        for bp in breakpoints {
            let _ = insert_breakpoint(&gdb, &compile.source_path, bp);
        }

        // Spawn coordinator thread that reacts to *stopped / *running async events
        let gdb_coord = Arc::clone(&gdb);
        let hub_coord = Arc::clone(&sess.hub);
        let stop_coord = Arc::clone(&sess.stop_flag);
        let src_coord = compile.source_path.clone();
        let watches_coord = Arc::clone(&watches_arc);
        let vars_coord = Arc::clone(&var_objs_arc);
        let frame_coord = Arc::clone(&active_frame_arc);
        let state_coord = Arc::clone(&state_arc);

        thread::spawn(move || {
            for ev in async_rx {
                if stop_coord.load(Ordering::SeqCst) {
                    break;
                }
                match ev {
                    AsyncEvent::Running => {
                        *state_coord.lock().unwrap() = "running".to_string();
                        hub_coord.emit(
                            "status",
                            JsonValue::obj(vec![("state", JsonValue::str("running"))]),
                        );
                    }
                    AsyncEvent::Stopped { reason, results } => {
                        if reason == "exited-normally"
                            || reason == "exited"
                            || reason == "exited-signalled"
                        {
                            // Wait briefly so PTY output finishes streaming before exit banner
                            thread::sleep(Duration::from_millis(60));
                            let exit_code = find_str(&results, "exit-code")
                                .and_then(|s| i64::from_str_radix(s.trim_start_matches("0"), 8).ok().or_else(|| s.parse().ok()))
                                .unwrap_or(if reason == "exited-normally" { 0 } else { -1 });
                            *state_coord.lock().unwrap() = "exited".to_string();
                            stop_coord.store(true, Ordering::SeqCst);
                            hub_coord.emit(
                                "status",
                                JsonValue::obj(vec![
                                    ("state", JsonValue::str("exited")),
                                    ("reason", JsonValue::str(&reason)),
                                    ("exit_code", JsonValue::int(exit_code)),
                                ]),
                            );
                            gdb_coord.kill();
                            break;
                        }

                        *state_coord.lock().unwrap() = "paused".to_string();
                        *frame_coord.lock().unwrap() = 0;

                        let frame = find_field(&results, "frame");
                        let line = frame
                            .and_then(|f| f.get_str("line"))
                            .and_then(|s| s.parse::<u32>().ok());
                        let file = frame.and_then(|f| f.get_str("fullname").or_else(|| f.get_str("file")));
                        let func = frame.and_then(|f| f.get_str("func"));
                        let return_value = find_str(&results, "return-value");
                        let signal_meaning = find_str(&results, "signal-meaning");

                        let snapshot = collect_snapshot(
                            &gdb_coord,
                            &src_coord,
                            &watches_coord,
                            &vars_coord,
                            0,
                        );

                        hub_coord.emit(
                            "status",
                            JsonValue::obj(vec![
                                ("state", JsonValue::str("paused")),
                                ("reason", JsonValue::str(&reason)),
                                (
                                    "line",
                                    line.map(|n| JsonValue::uint(n as u64))
                                        .unwrap_or(JsonValue::Null),
                                ),
                                (
                                    "file",
                                    file.map(JsonValue::str).unwrap_or(JsonValue::Null),
                                ),
                                (
                                    "func",
                                    func.map(JsonValue::str).unwrap_or(JsonValue::Null),
                                ),
                                (
                                    "return_value",
                                    return_value.map(JsonValue::str).unwrap_or(JsonValue::Null),
                                ),
                                (
                                    "signal",
                                    signal_meaning.map(JsonValue::str).unwrap_or(JsonValue::Null),
                                ),
                            ]),
                        );
                        hub_coord.emit("state_snapshot", snapshot);
                    }
                    AsyncEvent::GdbExited => {
                        if state_coord.lock().unwrap().as_str() != "exited" {
                            *state_coord.lock().unwrap() = "exited".to_string();
                            stop_coord.store(true, Ordering::SeqCst);
                            hub_coord.emit(
                                "status",
                                JsonValue::obj(vec![
                                    ("state", JsonValue::str("exited")),
                                    ("reason", JsonValue::str("gdb-exited")),
                                ]),
                            );
                        }
                        break;
                    }
                }
            }
        });

        // Launch the inferior!
        let run_resp = gdb.send_mi("-exec-run", Duration::from_secs(5))?;
        if run_resp.class == "error" {
            let msg = mi_error_msg(&run_resp.results);
            sess.stop();
            return Err(format!("Failed to start debugging: {}", msg));
        }

        Ok(JsonValue::obj(vec![
            ("session_id", JsonValue::str(&sess.id)),
            ("compiled", JsonValue::Bool(true)),
            ("compile", compile.to_json()),
        ]))
    }
}

fn spawn_pty_reader(pty: Arc<Pty>, hub: Arc<EventHub>, stop_flag: Arc<AtomicBool>) {
    thread::spawn(move || {
        let fd = pty.master_fd();
        while !stop_flag.load(Ordering::SeqCst) {
            match poll_read_fd(fd, 50) {
                Ok(Some(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    // Normalize PTY \r\n to \n for clean terminal display
                    let normalized = text.replace("\r\n", "\n");
                    hub.emit(
                        "output",
                        JsonValue::obj(vec![
                            ("stream", JsonValue::str("stdout")),
                            ("text", JsonValue::str(normalized)),
                        ]),
                    );
                }
                Ok(None) => {}
                Err(()) => break,
            }
        }
    });
}

fn insert_breakpoint(
    gdb: &GdbClient,
    source_path: &PathBuf,
    bp: &BreakpointSpec,
) -> Result<(), String> {
    let mut cmd = String::from("-break-insert");
    if !bp.enabled {
        cmd.push_str(" -d");
    }
    if let Some(cond) = &bp.condition {
        let trimmed = cond.trim();
        if !trimmed.is_empty() {
            cmd.push_str(" -c ");
            cmd.push_str(&mi_quote(trimmed));
        }
    }
    let loc = format!("{}:{}", source_path.display(), bp.line);
    cmd.push(' ');
    cmd.push_str(&mi_quote(&loc));
    let resp = gdb.send_mi(&cmd, Duration::from_secs(3))?;
    if resp.class == "error" {
        return Err(mi_error_msg(&resp.results));
    }
    Ok(())
}

fn list_breakpoints(gdb: &GdbClient) -> Vec<BreakpointInfo> {
    let Ok(resp) = gdb.send_mi("-break-list", Duration::from_secs(3)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Some(table) = find_field(&resp.results, "BreakpointTable") else {
        return out;
    };
    let Some(body) = table.get("body").and_then(|v| v.as_list()) else {
        return out;
    };
    for entry in body {
        let Some(bkpt) = entry.get("bkpt") else {
            continue;
        };
        // Skip temporary auto-breakpoints like `-break-insert -t main::main`
        if bkpt.get_str("disp") == Some("del") {
            continue;
        }
        let id = bkpt.get_str("number").unwrap_or("").to_string();
        let line = bkpt
            .get_str("line")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let enabled = bkpt.get_str("enabled") != Some("n");
        let condition = bkpt.get_str("cond").map(|s| s.to_string());
        let hits = bkpt
            .get_str("times")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let func = bkpt.get_str("func").unwrap_or("").to_string();
        if line > 0 {
            out.push(BreakpointInfo {
                id,
                line,
                enabled,
                condition,
                hits,
                func,
            });
        }
    }
    out
}

fn collect_snapshot(
    gdb: &GdbClient,
    source_path: &PathBuf,
    watches: &Mutex<Vec<String>>,
    var_objs: &Mutex<Vec<String>>,
    active_frame: u32,
) -> JsonValue {
    let source_str = source_path.to_string_lossy();

    // 1. Collect call stack frames
    let mut frames_json = Vec::new();
    let mut active_frame_json = JsonValue::Null;
    if let Ok(resp) = gdb.send_mi("-stack-list-frames 0 32", Duration::from_secs(3)) {
        if let Some(stack) = find_field(&resp.results, "stack").and_then(|v| v.as_list()) {
            for item in stack {
                let Some(f) = item.get("frame") else {
                    continue;
                };
                let level = f
                    .get_str("level")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let func = f.get_str("func").unwrap_or("??");
                let file = f.get_str("fullname").or_else(|| f.get_str("file")).unwrap_or("");
                let short_file = f.get_str("file").unwrap_or(file);
                let line = f
                    .get_str("line")
                    .and_then(|s| s.parse::<u32>().ok());
                let is_user = file == source_str.as_ref() || short_file.ends_with("main.rs");

                let fobj = JsonValue::obj(vec![
                    ("level", JsonValue::uint(level as u64)),
                    ("func", JsonValue::str(func)),
                    ("file", JsonValue::str(short_file)),
                    (
                        "line",
                        line.map(|n| JsonValue::uint(n as u64))
                            .unwrap_or(JsonValue::Null),
                    ),
                    ("is_user", JsonValue::Bool(is_user)),
                ]);
                if level == active_frame {
                    active_frame_json = fobj.clone();
                }
                frames_json.push(fobj);
            }
        }
    }

    // 2. Clean up previous GDB variable objects
    {
        let mut old_vars = var_objs.lock().unwrap();
        for vname in old_vars.drain(..) {
            let _ = gdb.send_mi(
                &format!("-var-delete {}", mi_quote(&vname)),
                Duration::from_secs(2),
            );
        }
    }

    // 3. Collect local variables & arguments with types, pretty summary values, and expandable varobjs
    let mut pretty_values: HashMap<String, String> = HashMap::new();
    if let Ok(resp) = gdb.send_mi(
        "-stack-list-variables --all-values",
        Duration::from_secs(3),
    ) {
        if let Some(vars) = find_field(&resp.results, "variables").and_then(|v| v.as_list()) {
            for v in vars {
                if let (Some(name), Some(val)) = (v.get_str("name"), v.get_str("value")) {
                    pretty_values.insert(name.to_string(), val.to_string());
                }
            }
        }
    }

    let mut variables_json = Vec::new();
    if let Ok(resp) = gdb.send_mi(
        "-stack-list-variables --simple-values",
        Duration::from_secs(3),
    ) {
        if let Some(vars) = find_field(&resp.results, "variables").and_then(|v| v.as_list()) {
            let mut created_objs = var_objs.lock().unwrap();
            for v in vars {
                let Some(name) = v.get_str("name") else {
                    continue;
                };
                // Skip compiler-internal temporary names like `__next`? Keep normal Rust names;
                // only skip empty names.
                let ty = v.get_str("type").unwrap_or("").to_string();
                let is_arg = v.get_str("arg") == Some("1");
                let mut display_val = pretty_values
                    .get(name)
                    .cloned()
                    .or_else(|| v.get_str("value").map(|s| s.to_string()))
                    .unwrap_or_default();

                let mut var_obj_name = String::new();
                let mut expandable = false;

                if let Ok(vresp) = gdb.send_mi(
                    &format!("-var-create - * {}", mi_quote(name)),
                    Duration::from_secs(2),
                ) {
                    if vresp.class == "done" {
                        if let Some(vn) = find_str(&vresp.results, "name") {
                            var_obj_name = vn.to_string();
                            created_objs.push(var_obj_name.clone());
                        }
                        let numchild: u32 = find_str(&vresp.results, "numchild")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        let dynamic = find_str(&vresp.results, "dynamic") == Some("1");
                        let has_more = find_str(&vresp.results, "has_more") == Some("1");
                        expandable = numchild > 0 || dynamic || has_more;
                        if display_val.is_empty() {
                            if let Some(val) = find_str(&vresp.results, "value") {
                                display_val = val.to_string();
                            }
                        }
                    }
                }

                variables_json.push(JsonValue::obj(vec![
                    ("name", JsonValue::str(name)),
                    ("type", JsonValue::str(ty)),
                    ("value", JsonValue::str(display_val)),
                    ("is_arg", JsonValue::Bool(is_arg)),
                    ("var_obj", JsonValue::str(var_obj_name)),
                    ("expandable", JsonValue::Bool(expandable)),
                ]));
            }
        }
    }

    // 4. Evaluate Watch expressions
    let watch_list = watches.lock().unwrap().clone();
    let mut watches_json = Vec::new();
    for expr in watch_list {
        let trimmed = expr.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cmd = format!("-data-evaluate-expression {}", mi_quote(trimmed));
        match gdb.send_mi(&cmd, Duration::from_secs(2)) {
            Ok(resp) if resp.class == "done" => {
                let val = find_str(&resp.results, "value").unwrap_or("").to_string();
                watches_json.push(JsonValue::obj(vec![
                    ("expr", JsonValue::str(trimmed)),
                    ("value", JsonValue::str(val)),
                    ("error", JsonValue::Null),
                ]));
            }
            Ok(resp) => {
                watches_json.push(JsonValue::obj(vec![
                    ("expr", JsonValue::str(trimmed)),
                    ("value", JsonValue::Null),
                    ("error", JsonValue::str(mi_error_msg(&resp.results))),
                ]));
            }
            Err(e) => {
                watches_json.push(JsonValue::obj(vec![
                    ("expr", JsonValue::str(trimmed)),
                    ("value", JsonValue::Null),
                    ("error", JsonValue::str(e)),
                ]));
            }
        }
    }

    // 5. Refresh breakpoints
    let bps = list_breakpoints(gdb);
    let bps_json = JsonValue::Array(bps.iter().map(|b| b.to_json()).collect());

    JsonValue::obj(vec![
        ("active_frame", JsonValue::uint(active_frame as u64)),
        ("frame", active_frame_json),
        ("frames", JsonValue::Array(frames_json)),
        ("variables", JsonValue::Array(variables_json)),
        ("watches", JsonValue::Array(watches_json)),
        ("breakpoints", bps_json),
    ])
}
