mod compiler;
mod debugger;
mod gdb_mi;
mod http;
mod json;
mod pty;

use crate::compiler::{gdb_version, rustc_version};
use crate::debugger::SessionManager;
use std::env;
use std::sync::Arc;

fn main() {
    let mut host = String::from("0.0.0.0");
    let mut port: u16 = 8080;

    let args: Vec<String> = env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 2;
            }
            "--port" | "-p" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse::<u16>() {
                    port = p;
                }
                i += 2;
            }
            "--help" | "-h" => {
                println!("Rust Web Debugger (rust_web_executer)");
                println!("Usage: rust_web_executer [--host 0.0.0.0] [--port 8080]");
                return;
            }
            _ => {
                i += 1;
            }
        }
    }

    if let Ok(env_port) = env::var("PORT") {
        if let Ok(p) = env_port.parse::<u16>() {
            port = p;
        }
    }

    let addr = format!("{}:{}", host, port);
    println!("==========================================");
    println!("  Rust Web Debugger (rust_web_executer)");
    println!("  Listening : http://{}", addr);
    println!("  Compiler  : {}", rustc_version());
    println!("  Debugger  : {}", gdb_version());
    println!("==========================================");

    let manager = Arc::new(SessionManager::new());
    if let Err(e) = http::serve(&addr, manager) {
        eprintln!("Server failed to start on {}: {}", addr, e);
        std::process::exit(1);
    }
}
