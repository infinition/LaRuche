//! A stand-in for `llama-server`, for the lifecycle tests of `laruche-local`.
//!
//! Speaks just enough HTTP on `--port`: `/health` answers 503 while "loading"
//! (the first `FAUX_LLAMA_CHARGEMENT_MS` milliseconds), then 200; `/v1/embeddings`
//! and `/v1/models` answer canned JSON. Behaviour switches, all via environment:
//!
//! - `FAUX_LLAMA_CHARGEMENT_MS`: loading time before `/health` turns 200 (default 300);
//! - `FAUX_LLAMA_CRASH_APRES_MS`: exit with code 3 that long after becoming ready;
//! - `FAUX_LLAMA_ECHEC_DEMARRAGE=1`: print an error and exit 1 at once (bad model);
//! - `FAUX_LLAMA_IGNORER_SIGTERM=1`: keep running on SIGTERM (Unix), to test the kill;
//! - `--version` prints a llama.cpp-shaped version line.
//!
//! Std only, single-threaded, on purpose: nothing to build, nothing to trust.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 0.0.0 (build 1, commit faux)");
        println!("built for tests");
        return;
    }
    if args.iter().any(|a| a == "--list-devices") {
        println!("Available devices:");
        println!("  CPU: faux (0 MiB, 0 MiB free)");
        return;
    }
    if std::env::var("FAUX_LLAMA_ECHEC_DEMARRAGE").as_deref() == Ok("1") {
        eprintln!("error: failed to load model: file not found");
        std::process::exit(1);
    }
    let mut port: u16 = 8080;
    let mut host = "127.0.0.1".to_string();
    let mut modele = String::new();
    let mut alias = "faux".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                port = args.get(i + 1).and_then(|p| p.parse().ok()).unwrap_or(port);
                i += 1;
            }
            "--host" => {
                host = args.get(i + 1).cloned().unwrap_or(host);
                i += 1;
            }
            "-m" | "--model" => {
                modele = args.get(i + 1).cloned().unwrap_or_default();
                i += 1;
            }
            "--alias" | "-a" => {
                alias = args.get(i + 1).cloned().unwrap_or(alias);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    if !modele.is_empty() && !std::path::Path::new(&modele).exists() {
        eprintln!("error: failed to load model '{modele}': No such file or directory");
        std::process::exit(1);
    }
    #[cfg(unix)]
    if std::env::var("FAUX_LLAMA_IGNORER_SIGTERM").as_deref() == Ok("1") {
        unsafe {
            libc_ignore_sigterm();
        }
    }
    let ecoute = match TcpListener::bind((host.as_str(), port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: couldn't bind HTTP server socket, hostname: {host}, port: {port}: {e}");
            std::process::exit(1);
        }
    };
    ecoute.set_nonblocking(true).unwrap();
    let chargement = Duration::from_millis(
        std::env::var("FAUX_LLAMA_CHARGEMENT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(300),
    );
    let crash_apres = std::env::var("FAUX_LLAMA_CRASH_APRES_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis);
    let depart = Instant::now();
    eprintln!("srv  info: listening on http://{host}:{port}");
    loop {
        let pret = depart.elapsed() >= chargement;
        if let Some(c) = crash_apres {
            if pret && depart.elapsed() >= chargement + c {
                eprintln!("fatal: simulated crash");
                std::process::exit(3);
            }
        }
        match ecoute.accept() {
            Ok((mut flux, _)) => {
                let mut buf = [0u8; 4096];
                let n = flux.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let chemin = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (statut, corps) = if chemin.starts_with("/health") {
                    if pret {
                        ("200 OK", r#"{"status":"ok"}"#.to_string())
                    } else {
                        ("503 Service Unavailable", r#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#.to_string())
                    }
                } else if chemin.starts_with("/v1/embeddings") {
                    ("200 OK", r#"{"data":[{"embedding":[0.1,0.2,0.3],"index":0}],"model":"faux"}"#.to_string())
                } else if chemin.starts_with("/v1/models") {
                    ("200 OK", format!(r#"{{"data":[{{"id":"{alias}"}}]}}"#))
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#.to_string())
                };
                let _ = write!(
                    flux,
                    "HTTP/1.1 {statut}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corps}",
                    corps.len()
                );
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[cfg(unix)]
unsafe fn libc_ignore_sigterm() {
    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    const SIGTERM: i32 = 15;
    const SIG_IGN: usize = 1;
    signal(SIGTERM, SIG_IGN);
}
