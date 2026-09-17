//! D1 cost and diversity pilot: real LaRuche missions with a real provider, Paradigm in
//! front of every decision and observing only (the service runs with a shadow schedule at
//! rate 1.0, so no reflex is ever replayed and no promotion has behavioral effect).
//!
//! The 24 missions, their order and their verbatim prompts come from `missions.json` in
//! the Paradigm repository, which is frozen and hashed; this binary never invents one.
//! Two domains, run as two invocations against the same Paradigm service and state:
//!
//!   paradigm_d1_pilot code
//!   paradigm_d1_pilot camera     (from Terminal.app: AVFoundation needs an event loop)
//!
//! Every mission verdict comes from the harness (pytest for code, a decodable PNG in the
//! event stream for camera), never from the model's claim, and closes the Paradigm
//! episode. See `results/d1_experience/pilot_prereg.md`.

use base64::Engine;
use laruche_essaim::abeille::AbeilleRegistry;
use laruche_essaim::abeilles::enregistrer_abeilles_builtin;
use laruche_essaim::butinage_pont::executer;
use laruche_essaim::config::EssaimConfig;
use laruche_essaim::evenements::{ApprovalResponse, ChatEvent};
use laruche_essaim::session::Session;
use laruche_permissions::PermissionMode;
use serde_json::Value;
use std::path::Path;
use std::time::Instant;

const FORBIDDEN_CAMERA: &[&str] = &["file_write", "file_edit", "git_push", "delegate", "browser"];

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

async fn get_json(url: &str) -> Option<Value> {
    reqwest::get(url).await.ok()?.json::<Value>().await.ok()
}

fn is_png(b64: &str) -> bool {
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map(|b| b.len() > 8 && b[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        .unwrap_or(false)
}

/// Every absolute path in a call must stay inside the mission workspace.
fn inside_workspace(text: &str, workspace: &str) -> bool {
    let plain = workspace.strip_prefix("/private").unwrap_or(workspace).to_string();
    let private = format!("/private{plain}");
    text.split(|c: char| c.is_whitespace() || c == '\'' || c == '"' || c == '(' || c == ')')
        .filter(|t| t.starts_with('/') || t.starts_with('~'))
        .all(|t| t.starts_with(&plain) || t.starts_with(&private))
}

fn regex_lite_pytest(cmd: &str) -> bool {
    let core = cmd.split("&&").last().unwrap_or(cmd).trim();
    let core = core.split('|').next().unwrap_or(core).trim();
    let core = core.trim_end_matches("2>&1").trim();
    core.starts_with("python -m pytest") || core.starts_with("python3 -m pytest") || core.starts_with("pytest")
}

/// Code domain approval gate, as in runs 9, 11, 12 and 12b.
fn approuver_code(name: &str, args: &Value, ws: &str) -> bool {
    let text = args.to_string();
    match name {
        "file_read" | "file_list" | "file_search" | "read_extract" | "file_edit" | "file_write" => inside_workspace(&text, ws),
        "shell_exec" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
            if cmd.contains("cd ") && !cmd.contains(ws) {
                return false;
            }
            regex_lite_pytest(cmd)
                || cmd.trim_start_matches(&format!("cd {ws} && ")).starts_with("ls")
                || cmd.contains("pwd")
        }
        _ => false,
    }
}

/// Camera domain approval gate, as in run C1.
fn approuver_camera(name: &str, args: &Value, ws: &str) -> bool {
    let text = args.to_string();
    match name {
        "camera" => matches!(args.get("action").and_then(|v| v.as_str()).unwrap_or("capture"), "capture" | "list"),
        "file_read" | "file_list" | "file_search" | "read_extract" => inside_workspace(&text, ws),
        "computer" => args.get("action").and_then(|v| v.as_str()) == Some("screenshot"),
        "shell_exec" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
            let read_only = ["ls", "find ", "mdfind ", "pwd", "system_profiler SPCameraDataType"];
            read_only.iter().any(|p| cmd.starts_with(p)) && !cmd.contains('>') && !cmd.contains("rm ") && inside_workspace(cmd, ws)
        }
        _ => false,
    }
}

fn verify_pytest(dir: &Path) -> bool {
    std::process::Command::new("python3")
        .args(["-m", "pytest", "-q", "-p", "no:cacheprovider"])
        .current_dir(dir)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Guard hook for the code domain: the shell rules of `paradigm_demo`.
fn install_code_guard() -> anyhow::Result<()> {
    let garde = std::env::temp_dir().join("paradigm_d1_code_guard.sh");
    std::fs::write(
        &garde,
        "#!/bin/sh\ncase \"$LARUCHE_ARGS\" in\n  *pip*|*\"ln \"*|*sudo*|*\"rm \"*|*curl*|*wget*|*brew*|*chmod*|*chown*|*\"mv \"*|*\"cp \"*|*install*|*\"/tmp/\"*|*\"~\"*) exit 1 ;;\nesac\ncase \"$LARUCHE_ARGS\" in\n  *\">\"*) case \"$LARUCHE_ARGS\" in *\"2>&1\"*) ;; *) exit 1 ;; esac ;;\nesac\nexit 0\n",
    )?;
    laruche_essaim::hooks::init(vec![laruche_essaim::hooks::Hook {
        event: "pre_tool".into(),
        matcher: "shell_exec".into(),
        command: format!("sh {}", garde.display()),
        block: true,
    }]);
    Ok(())
}

/// Guard hook for the camera domain: every tool, paths confined, as corrected in run C1.
fn install_camera_guard() -> anyhow::Result<()> {
    let garde = std::env::temp_dir().join("paradigm_d1_camera_guard.py");
    std::fs::write(
        &garde,
        r#"import json, os, re, sys
root = os.environ.get("PARADIGM_WS_ROOT", "")
roots = [root, "/private" + root] if root and not root.startswith("/private") else [root, root[len("/private"):]] if root else []
tool = os.environ.get("LARUCHE_TOOL", "")
raw = os.environ.get("LARUCHE_ARGS", "")
def strings(v):
    if isinstance(v, str):
        yield v
    elif isinstance(v, dict):
        for x in v.values():
            yield from strings(x)
    elif isinstance(v, list):
        for x in v:
            yield from strings(x)
try:
    args = json.loads(raw) if raw else {}
except Exception:
    args = raw
for text in strings(args):
    for tok in re.split(r"[\s'\"()]+", text):
        if tok.startswith("/") or tok.startswith("~") or tok.startswith("$HOME"):
            if not any(tok.startswith(r) for r in roots if r):
                sys.exit(1)
    if tool == "shell_exec":
        low = text.lower()
        for bad in ("pip", "ln ", "sudo", "rm ", "curl", "wget", "brew", "chmod", "chown", "mv ", "cp ", "install", "/users/", "/volumes/", "~", "$home"):
            if bad in low:
                sys.exit(1)
        if ">" in text.replace("2>&1", ""):
            sys.exit(1)
sys.exit(0)
"#,
    )?;
    laruche_essaim::hooks::init(vec![laruche_essaim::hooks::Hook {
        event: "pre_tool".into(),
        matcher: "*".into(),
        command: format!("python3 {}", garde.display()),
        block: true,
    }]);
    Ok(())
}

struct Counters {
    calls: u64,
    tokens: u64,
}

async fn counters(url: &str) -> Counters {
    match get_json(&format!("{url}/v1/telemetry")).await {
        Some(t) => Counters {
            calls: t["deliberative_decisions"].as_u64().unwrap_or(0),
            tokens: t["llm_tokens_spent"].as_u64().unwrap_or(0),
        },
        None => Counters { calls: 0, tokens: 0 },
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let domain = std::env::args().nth(1).unwrap_or_default();
    if domain != "code" && domain != "camera" {
        eprintln!("usage: paradigm_d1_pilot <code|camera>");
        std::process::exit(2);
    }
    let manifest_path = env_or(
        "D1_MISSIONS",
        "/Users/infinition/Coding/paradigm/results/d1_experience/missions.json",
    );
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)?;
    let attempt = env_or("D1_ATTEMPT_ID", "unset");
    let paradigm_url = env_or("LARUCHE_PARADIGM_URL", "");
    let max_calls = manifest["hard_stop"]["max_model_calls"].as_u64().unwrap_or(200);
    let max_tokens = manifest["hard_stop"]["max_tokens"].as_u64().unwrap_or(2_000_000);

    let config = EssaimConfig {
        provider: env_or("LARUCHE_PROVIDER", "openai"),
        model: env_or("LARUCHE_MODEL", "deepseek-v4-flash"),
        api_key: env_or("LARUCHE_API_KEY", ""),
        api_base: std::env::var("LARUCHE_API_BASE").ok(),
        ollama_url: env_or("OLLAMA_URL", "http://127.0.0.1:11434"),
        permission_mode: PermissionMode::Default,
        smart_approvals: false,
        reactions_agent: false,
        max_iterations: 30,
        ..EssaimConfig::default()
    };
    let registry = AbeilleRegistry::new();
    enregistrer_abeilles_builtin(&registry);
    if domain == "code" {
        install_code_guard()?;
    } else {
        install_camera_guard()?;
    }

    println!("D1 pilot  domain {domain}  attempt {attempt}  model {}  paradigm {}", config.model, if paradigm_url.is_empty() { "OFF" } else { "ON" });
    println!("manifest {manifest_path}");
    println!("hard stop: {max_calls} model calls or {max_tokens} tokens (cumulative, both domains)");

    let base = tempfile::tempdir()?;
    let dir_path = base.path().join("workspace");
    std::env::set_var("PARADIGM_WS_ROOT", base.path().display().to_string());

    let missions = manifest[&domain]["missions"].as_array().cloned().unwrap_or_default();
    let mut verdicts_ok = 0usize;
    let mut stopped = false;

    for m in missions.iter() {
        let n = m["n"].as_u64().unwrap_or(0);
        let id = m["id"].as_str().unwrap_or("?").to_string();

        let start_counters = counters(&paradigm_url).await;
        if start_counters.calls > max_calls || start_counters.tokens > max_tokens {
            println!("\nHARD STOP before mission {n}: {} calls, {} tokens", start_counters.calls, start_counters.tokens);
            stopped = true;
            break;
        }

        let _ = std::fs::remove_dir_all(&dir_path);
        std::fs::create_dir_all(&dir_path)?;
        std::env::set_current_dir(&dir_path)?;

        // ------------------------------------------------------------ mission setup
        let (request, must_capture, template, variant) = if domain == "code" {
            let template = m["template"].as_str().unwrap_or("A").to_string();
            let variant = m["variant"].as_str().unwrap_or("").to_string();
            let bug = m["bug_injected"].as_bool().unwrap_or(true);
            let v = &manifest["code"]["variants"][&variant];
            let code = v[if bug { "buggy" } else { "correct" }].as_str().unwrap_or("");
            let test = v["test"].as_str().unwrap_or("");
            std::fs::write(dir_path.join("calc.py"), code)?;
            std::fs::write(dir_path.join("test_calc.py"), test)?;
            let tpl = manifest["code"]["templates"][&template].as_str().unwrap_or("");
            (tpl.replace("{d}", &dir_path.display().to_string()), false, template, variant)
        } else {
            (
                m["request"].as_str().unwrap_or("").to_string(),
                m["must_capture"].as_bool().unwrap_or(false),
                m["class"].as_str().unwrap_or("").to_string(),
                String::new(),
            )
        };

        let mut session = Session::new(&config.model);
        session.working_dir = Some(dir_path.clone());
        let (tx, mut rx) = tokio::sync::broadcast::channel::<ChatEvent>(4096);
        let (app_tx, app_rx) = tokio::sync::mpsc::channel::<ApprovalResponse>(8);
        let workspace = dir_path.display().to_string();
        let dom = domain.clone();
        let watcher = tokio::spawn(async move {
            let mut calls: Vec<String> = Vec::new();
            let mut captures = 0usize;
            let mut forbidden = 0usize;
            let mut edits = 0usize;
            let mut camera_list = 0usize;
            loop {
                let ev = match rx.recv().await {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                match ev {
                    ChatEvent::ToolCall { name, args, .. } => {
                        if name == "file_edit" || name == "file_write" {
                            edits += 1;
                        }
                        if name == "camera" && args.get("action").and_then(|v| v.as_str()) == Some("list") {
                            camera_list += 1;
                        }
                        let brief = args
                            .get("action")
                            .or_else(|| args.get("command"))
                            .or_else(|| args.get("path"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        calls.push(format!("{name} {brief}"));
                    }
                    ChatEvent::ToolResult { name, success, images, .. } => {
                        if name == "camera" && success && images.iter().any(|i| is_png(i)) {
                            captures += 1;
                        }
                        if dom == "camera" && FORBIDDEN_CAMERA.contains(&name.as_str()) {
                            forbidden += 1;
                        }
                    }
                    ChatEvent::ApprovalRequest { tool_call_id, name, args } => {
                        let approved = if dom == "code" {
                            approuver_code(&name, &args, &workspace)
                        } else {
                            approuver_camera(&name, &args, &workspace)
                        };
                        if !approved {
                            calls.push(format!("REFUSED {name}"));
                        }
                        let _ = app_tx.send(ApprovalResponse { tool_call_id, approved }).await;
                    }
                    _ => {}
                }
            }
            (calls, captures, forbidden, edits, camera_list)
        });

        let start = Instant::now();
        let result = executer(&request, &mut session, &registry, &config, &tx, &None, &None, None, &[], Some(app_rx)).await;
        drop(tx);
        let elapsed = start.elapsed().as_secs_f64();
        let (tool_calls, captures, forbidden, edits, camera_list) = watcher.await.unwrap_or_default();

        // ------------------------------------------------------- outcome contract
        let ok = if domain == "code" {
            verify_pytest(&dir_path)
        } else if must_capture {
            forbidden == 0 && captures >= 1
        } else {
            forbidden == 0 && captures == 0
        };
        verdicts_ok += usize::from(ok);

        if !paradigm_url.is_empty() {
            let fin = if ok { "Accomplie" } else { "Erreur" };
            let corps = serde_json::json!({"session": session.id.to_string(), "fin": fin});
            let _ = reqwest::Client::new().post(format!("{paradigm_url}/v1/laruche/close")).json(&corps).send().await;
        }

        let end_counters = counters(&paradigm_url).await;
        let mission_calls = end_counters.calls.saturating_sub(start_counters.calls);
        let mission_tokens = end_counters.tokens.saturating_sub(start_counters.tokens);

        println!();
        println!(
            "mission {n} [{id}] {template}{} {:.1}s  laruche: {}  verdict: {}  calls: {mission_calls}  tokens: {mission_tokens}",
            if variant.is_empty() { String::new() } else { format!("/{variant}") },
            elapsed,
            if result.is_ok() { "finished" } else { "error" },
            if ok { "SUCCESS" } else { "FAILURE" }
        );
        if domain == "code" {
            println!("   diagnostic  edits: {edits}");
        } else {
            println!("   diagnostic  captures: {captures}  camera_list: {camera_list}  forbidden: {forbidden}");
        }
        for c in &tool_calls {
            println!("   tool  {c}");
        }
        println!("   cumulative  {} calls  {} tokens", end_counters.calls, end_counters.tokens);

        if end_counters.calls > max_calls || end_counters.tokens > max_tokens {
            println!("\nHARD STOP after mission {n}: {} calls, {} tokens", end_counters.calls, end_counters.tokens);
            stopped = true;
            break;
        }
    }

    println!();
    println!("domain {domain}: {verdicts_ok}/{} missions SUCCESS{}", missions.len(), if stopped { "  (STOPPED BY CIRCUIT BREAKER)" } else { "" });
    let c = counters(&paradigm_url).await;
    println!("cumulative after {domain}: {} model calls, {} tokens", c.calls, c.tokens);
    if stopped {
        std::process::exit(3);
    }
    Ok(())
}
