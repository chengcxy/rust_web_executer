use crate::compiler::{gdb_version, rustc_version};
use crate::debugger::{BreakpointSpec, SessionManager};
use crate::json::{parse_json, JsonValue};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const EMBEDDED_INDEX_HTML: &str = include_str!("../web/index.html");
const EMBEDDED_STYLES_CSS: &str = include_str!("../web/styles.css");
const EMBEDDED_APP_JS: &str = include_str!("../web/app.js");

pub fn serve(addr: &str, manager: Arc<SessionManager>) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let mgr = Arc::clone(&manager);
                thread::spawn(move || {
                    handle_connection(stream, mgr);
                });
            }
            Err(e) => {
                eprintln!("Accept error: {}", e);
            }
        }
    }
    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: String,
}

fn read_http_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut reader = BufReader::new(stream.try_clone().ok()?);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let parts: Vec<&str> = request_line.trim().split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_uppercase();
    let raw_target = parts[1];

    let (path, query) = if let Some((p, q)) = raw_target.split_once('?') {
        (p.to_string(), parse_query(q))
    } else {
        (raw_target.to_string(), HashMap::new())
    };

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    // Cap body at 2 MB for safety
    if content_len > 2 * 1024 * 1024 {
        return None;
    }

    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 {
        reader.read_exact(&mut body_bytes).ok()?;
    }
    let body = String::from_utf8_lossy(&body_bytes).into_owned();

    Some(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        } else if !pair.is_empty() {
            map.insert(pair.to_string(), String::new());
        }
    }
    map
}

fn handle_connection(mut stream: TcpStream, manager: Arc<SessionManager>) {
    let Some(req) = read_http_request(&mut stream) else {
        return;
    };

    if req.method == "OPTIONS" {
        write_response(
            &mut stream,
            204,
            "No Content",
            "text/plain",
            b"",
        );
        return;
    }

    // Static web assets (prefer disk file if present for easy dev iteration, else embedded)
    if req.method == "GET" {
        match req.path.as_str() {
            "/" | "/index.html" => {
                let content = load_web_asset("web/index.html", EMBEDDED_INDEX_HTML);
                write_response(
                    &mut stream,
                    200,
                    "OK",
                    "text/html; charset=utf-8",
                    content.as_bytes(),
                );
                return;
            }
            "/styles.css" => {
                let content = load_web_asset("web/styles.css", EMBEDDED_STYLES_CSS);
                write_response(
                    &mut stream,
                    200,
                    "OK",
                    "text/css; charset=utf-8",
                    content.as_bytes(),
                );
                return;
            }
            "/app.js" => {
                let content = load_web_asset("web/app.js", EMBEDDED_APP_JS);
                write_response(
                    &mut stream,
                    200,
                    "OK",
                    "application/javascript; charset=utf-8",
                    content.as_bytes(),
                );
                return;
            }
            "/api/health" => {
                let body = JsonValue::obj(vec![
                    ("ok", JsonValue::Bool(true)),
                    ("rustc", JsonValue::str(rustc_version())),
                    ("gdb", JsonValue::str(gdb_version())),
                ]);
                write_json(&mut stream, 200, "OK", &body);
                return;
            }
            _ => {}
        }
    }

    // Session SSE endpoint: GET /api/session/<id>/events
    if req.method == "GET" && req.path.starts_with("/api/session/") && req.path.ends_with("/events") {
        let rest = &req.path["/api/session/".len()..req.path.len() - "/events".len()];
        handle_sse(&mut stream, &manager, rest, &req);
        return;
    }

    // API POST routes
    if req.method == "POST" {
        if req.path == "/api/run" {
            handle_run(&mut stream, &manager, &req.body);
            return;
        }
        if req.path == "/api/debug/start" {
            handle_debug_start(&mut stream, &manager, &req.body);
            return;
        }
        if let Some(rest) = req.path.strip_prefix("/api/session/") {
            if let Some((sess_id, action)) = rest.split_once('/') {
                handle_session_post(&mut stream, &manager, sess_id, action, &req.body);
                return;
            }
        }
    }

    write_error(&mut stream, 404, "Not Found");
}

fn load_web_asset(rel_path: &str, fallback: &str) -> String {
    if Path::new(rel_path).exists() {
        if let Ok(text) = fs::read_to_string(rel_path) {
            return text;
        }
    }
    fallback.to_string()
}

fn handle_run(stream: &mut TcpStream, manager: &SessionManager, body: &str) {
    let Ok(json) = parse_json(body) else {
        write_error(stream, 400, "Invalid JSON request body");
        return;
    };
    let code = json.get("code").and_then(|v| v.as_str()).unwrap_or("");
    let edition = json
        .get("edition")
        .and_then(|v| v.as_str())
        .unwrap_or("2021");

    match manager.start_run(code, edition) {
        Ok(res) => write_json(stream, 200, "OK", &res),
        Err(err) => write_error(stream, 500, &err),
    }
}

fn handle_debug_start(stream: &mut TcpStream, manager: &SessionManager, body: &str) {
    let Ok(json) = parse_json(body) else {
        write_error(stream, 400, "Invalid JSON request body");
        return;
    };
    let code = json.get("code").and_then(|v| v.as_str()).unwrap_or("");
    let edition = json
        .get("edition")
        .and_then(|v| v.as_str())
        .unwrap_or("2021");
    let skip_std = json
        .get("skip_std")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let breakpoints = parse_breakpoints_field(&json);
    let watches = parse_string_array(json.get("watches"));

    match manager.start_debug(code, edition, &breakpoints, watches, skip_std) {
        Ok(res) => write_json(stream, 200, "OK", &res),
        Err(err) => write_error(stream, 500, &err),
    }
}

fn handle_session_post(
    stream: &mut TcpStream,
    manager: &SessionManager,
    sess_id: &str,
    action: &str,
    body: &str,
) {
    if action == "stop" {
        let stopped = manager.stop_session(sess_id);
        write_json(
            stream,
            200,
            "OK",
            &JsonValue::obj(vec![("ok", JsonValue::Bool(stopped))]),
        );
        return;
    }

    let Some(sess) = manager.get(sess_id) else {
        write_error(stream, 404, "Session not found");
        return;
    };

    let json = if body.trim().is_empty() {
        JsonValue::Object(Vec::new())
    } else {
        match parse_json(body) {
            Ok(v) => v,
            Err(_) => {
                write_error(stream, 400, "Invalid JSON body");
                return;
            }
        }
    };

    let result = match action {
        "command" => {
            let cmd = json.get("action").and_then(|v| v.as_str()).unwrap_or("");
            sess.command(cmd)
        }
        "stdin" => {
            let input = json.get("input").and_then(|v| v.as_str()).unwrap_or("");
            sess.send_stdin(input)
                .map(|_| JsonValue::obj(vec![("ok", JsonValue::Bool(true))]))
        }
        "frame" => {
            let level = json.get("level").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            sess.select_frame(level)
        }
        "eval" => {
            let expr = json.get("expr").and_then(|v| v.as_str()).unwrap_or("");
            let raw_gdb = json
                .get("raw_gdb")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            sess.evaluate(expr, raw_gdb)
        }
        "var-children" => {
            let var_obj = json.get("var_obj").and_then(|v| v.as_str()).unwrap_or("");
            sess.list_var_children(var_obj)
        }
        "breakpoints" => {
            let bps = parse_breakpoints_field(&json);
            sess.sync_breakpoints(&bps)
        }
        "watches" => {
            let watches = parse_string_array(json.get("watches"));
            sess.update_watches(watches)
        }
        _ => {
            write_error(stream, 404, "Unknown session action");
            return;
        }
    };

    match result {
        Ok(val) => write_json(stream, 200, "OK", &val),
        Err(err) => write_error(stream, 400, &err),
    }
}

fn handle_sse(
    stream: &mut TcpStream,
    manager: &SessionManager,
    sess_id: &str,
    req: &HttpRequest,
) {
    let Some(sess) = manager.get(sess_id) else {
        write_error(stream, 404, "Session not found");
        return;
    };

    let mut last_id: u64 = req
        .headers
        .get("last-event-id")
        .or_else(|| req.query.get("since"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let header = "HTTP/1.1 200 OK\r\n\
Content-Type: text/event-stream; charset=utf-8\r\n\
Cache-Control: no-cache, no-transform\r\n\
Connection: keep-alive\r\n\
X-Accel-Buffering: no\r\n\r\n";

    if stream.write_all(header.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }

    loop {
        let (events, closed) = sess.hub.wait_since(last_id, Duration::from_secs(15));
        if events.is_empty() {
            if closed {
                break;
            }
            if stream.write_all(b": ping\n\n").is_err() || stream.flush().is_err() {
                break;
            }
            continue;
        }

        for ev in events {
            last_id = ev.id;
            let frame = format!(
                "id: {}\nevent: {}\ndata: {}\n\n",
                ev.id, ev.event_type, ev.payload
            );
            if stream.write_all(frame.as_bytes()).is_err() {
                return;
            }
        }
        if stream.flush().is_err() {
            return;
        }
        if closed {
            break;
        }
    }
}

fn parse_breakpoints_field(json: &JsonValue) -> Vec<BreakpointSpec> {
    let mut out = Vec::new();
    let Some(arr) = json.get("breakpoints").and_then(|v| v.as_array()) else {
        return out;
    };
    for item in arr {
        if let Some(line) = item.as_u64() {
            out.push(BreakpointSpec {
                line: line as u32,
                condition: None,
                enabled: true,
            });
        } else if let Some(line) = item.get("line").and_then(|v| v.as_u64()) {
            let condition = item
                .get("condition")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty());
            let enabled = item
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            out.push(BreakpointSpec {
                line: line as u32,
                condition,
                enabled,
            });
        }
    }
    out
}

fn parse_string_array(val: Option<&JsonValue>) -> Vec<String> {
    val.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn write_json(stream: &mut TcpStream, status: u16, reason: &str, body: &JsonValue) {
    let s = body.to_json_string();
    write_response(
        stream,
        status,
        reason,
        "application/json; charset=utf-8",
        s.as_bytes(),
    );
}

fn write_error(stream: &mut TcpStream, status: u16, msg: &str) {
    let reason = match status {
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let body = JsonValue::obj(vec![
        ("ok", JsonValue::Bool(false)),
        ("error", JsonValue::str(msg)),
    ]);
    write_json(stream, status, reason, &body);
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {} {}\r\n\
Content-Type: {}\r\n\
Content-Length: {}\r\n\
Cache-Control: no-cache\r\n\
Connection: close\r\n\r\n",
        status,
        reason,
        content_type,
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}
