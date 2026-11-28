use crate::json::{parse_json, JsonValue};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub level: String,
    pub code: Option<String>,
    pub message: String,
    pub line: Option<u32>,
    pub end_line: Option<u32>,
    pub col: Option<u32>,
    pub end_col: Option<u32>,
    pub label: Option<String>,
    pub rendered: String,
}

impl Diagnostic {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("level", JsonValue::str(&self.level)),
            (
                "code",
                match &self.code {
                    Some(c) => JsonValue::str(c),
                    None => JsonValue::Null,
                },
            ),
            ("message", JsonValue::str(&self.message)),
            (
                "line",
                match self.line {
                    Some(n) => JsonValue::uint(n as u64),
                    None => JsonValue::Null,
                },
            ),
            (
                "end_line",
                match self.end_line {
                    Some(n) => JsonValue::uint(n as u64),
                    None => JsonValue::Null,
                },
            ),
            (
                "col",
                match self.col {
                    Some(n) => JsonValue::uint(n as u64),
                    None => JsonValue::Null,
                },
            ),
            (
                "end_col",
                match self.end_col {
                    Some(n) => JsonValue::uint(n as u64),
                    None => JsonValue::Null,
                },
            ),
            (
                "label",
                match &self.label {
                    Some(l) => JsonValue::str(l),
                    None => JsonValue::Null,
                },
            ),
            ("rendered", JsonValue::str(&self.rendered)),
        ])
    }
}

#[derive(Debug, Clone)]
pub struct CompileResult {
    pub success: bool,
    pub source_path: PathBuf,
    pub binary_path: PathBuf,
    pub diagnostics: Vec<Diagnostic>,
    pub raw_stderr: String,
    pub duration_ms: u64,
}

impl CompileResult {
    pub fn to_json(&self) -> JsonValue {
        JsonValue::obj(vec![
            ("success", JsonValue::Bool(self.success)),
            ("duration_ms", JsonValue::uint(self.duration_ms)),
            (
                "diagnostics",
                JsonValue::Array(self.diagnostics.iter().map(|d| d.to_json()).collect()),
            ),
            ("raw_stderr", JsonValue::str(&self.raw_stderr)),
        ])
    }
}

pub fn compile_rust_source(
    work_dir: &Path,
    code: &str,
    edition: &str,
    debug_info: bool,
) -> Result<CompileResult, String> {
    fs::create_dir_all(work_dir)
        .map_err(|e| format!("Failed to create temp directory: {}", e))?;

    let source_path = work_dir.join("main.rs");
    let binary_path = work_dir.join("main_bin");

    fs::write(&source_path, code).map_err(|e| format!("Failed to write main.rs: {}", e))?;

    let edition_safe = match edition {
        "2018" | "2021" | "2024" => edition,
        _ => "2021",
    };

    let start = Instant::now();
    let mut cmd = Command::new("rustc");
    cmd.arg("--edition")
        .arg(edition_safe)
        .arg("--crate-name")
        .arg("main")
        .arg("--error-format=json")
        .arg("-C")
        .arg("opt-level=0");

    if debug_info {
        cmd.arg("-g");
    }

    cmd.arg(&source_path).arg("-o").arg(&binary_path);

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to execute rustc: {}", e))?;
    let duration_ms = start.elapsed().as_millis() as u64;

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let diagnostics = parse_rustc_diagnostics(&stderr);
    let success = output.status.success() && binary_path.exists();

    Ok(CompileResult {
        success,
        source_path,
        binary_path,
        diagnostics,
        raw_stderr: stderr,
        duration_ms,
    })
}

pub fn parse_rustc_diagnostics(stderr: &str) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = parse_json(trimmed) else {
            continue;
        };
        let level = val
            .get("level")
            .and_then(|v| v.as_str())
            .unwrap_or("note")
            .to_string();

        // Filter noisy summary lines like "aborting due to 1 previous error" if we already have real spans
        let message = val
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if level == "failure-note"
            || (message.starts_with("aborting due to ") && !diags.is_empty())
        {
            continue;
        }

        let code = val
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let rendered = val
            .get("rendered")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let spans = val.get("spans").and_then(|v| v.as_array());
        let primary_span = spans.and_then(|arr| {
            arr.iter()
                .find(|s| s.get("is_primary").and_then(|b| b.as_bool()) == Some(true))
                .or_else(|| arr.first())
        });

        let (line_no, end_line, col, end_col, label) = if let Some(sp) = primary_span {
            (
                sp.get("line_start").and_then(|v| v.as_u64()).map(|n| n as u32),
                sp.get("line_end").and_then(|v| v.as_u64()).map(|n| n as u32),
                sp.get("column_start").and_then(|v| v.as_u64()).map(|n| n as u32),
                sp.get("column_end").and_then(|v| v.as_u64()).map(|n| n as u32),
                sp.get("label").and_then(|v| v.as_str()).map(|s| s.to_string()),
            )
        } else {
            (None, None, None, None, None)
        };

        diags.push(Diagnostic {
            level,
            code,
            message,
            line: line_no,
            end_line,
            col,
            end_col,
            label,
            rendered,
        });
    }
    diags
}

pub fn rustc_version() -> String {
    Command::new("rustc")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "rustc (unknown)".to_string())
}

pub fn gdb_version() -> String {
    let bin = if Command::new("rust-gdb").arg("--version").output().is_ok() {
        "rust-gdb"
    } else {
        "gdb"
    };
    Command::new(bin)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .unwrap_or_else(|| "gdb (unknown)".to_string())
}
