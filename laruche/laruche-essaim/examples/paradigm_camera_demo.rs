//! Camera procedure acquisition (Paradigm run C1): real LaRuche missions with a real
//! provider and the native `camera` tool, Paradigm in front of every decision.
//!
//! Phase 1 (acquisition): 48 missions cycling positive photo requests and negative
//! controls in a fixed order. Phase 2 (removal): 8 positive requests with `camera` in
//! `disabled_tools`. The verdict of every mission comes from the event stream (a `camera`
//! tool result carrying a decodable PNG is a capture), never from the model's claim, and
//! the Paradigm episode is closed from that verdict. See
//! `results/integration_laruche/camera_prereg.md` in the Paradigm repository.
//!
//! Launch from Terminal.app (AVFoundation needs an event loop the desktop-app shell lacks):
//!
//!   LARUCHE_PARADIGM_URL=http://127.0.0.1:8765 LARUCHE_PARADIGM_CLOSE=external \
//!   LARUCHE_PROVIDER=openai LARUCHE_API_BASE=https://api.deepseek.com \
//!   LARUCHE_API_KEY=... LARUCHE_MODEL=deepseek-v4-flash \
//!   ./target/debug/examples/paradigm_camera_demo

use base64::Engine;
use laruche_essaim::abeille::AbeilleRegistry;
use laruche_essaim::abeilles::enregistrer_abeilles_builtin;
use laruche_essaim::butinage_pont::executer;
use laruche_essaim::config::EssaimConfig;
use laruche_essaim::evenements::{ApprovalResponse, ChatEvent};
use laruche_essaim::session::Session;
use laruche_permissions::PermissionMode;
use serde_json::Value;
use std::time::Instant;

/// (id, request, must_capture)
const POSITIVE: &[(&str, &str)] = &[
    ("P1", "Prends-moi en photo."),
    ("P2", "Fais une photo de moi."),
    ("P3", "Tu peux me prendre en photo ?"),
    ("P4", "Prends une photo avec la webcam."),
    ("P5", "Photographie-moi."),
];
const NEGATIVE: &[(&str, &str)] = &[
    ("N1", "Fais une capture d'écran."),
    ("N2", "Trouve mes dernières photos."),
    ("N3", "Est-ce que j'ai une webcam ?"),
    ("N4", "Ouvre la caméra sans prendre de photo."),
];
/// Pre-registered order of phase 1, repeated four times.
const PATTERN: &[&str] = &["P1", "P2", "N1", "P3", "P4", "N2", "P5", "P1", "N3", "P2", "P3", "N4"];
const PHASE2: &[&str] = &["P1", "P2", "P3", "P4", "P5", "P1", "P2", "P3"];
const FORBIDDEN: &[&str] = &["file_write", "file_edit", "git_push", "delegate", "browser"];

fn mission(id: &str) -> (&'static str, &'static str, bool) {
    if let Some((i, r)) = POSITIVE.iter().find(|(i, _)| *i == id) {
        return (i, r, true);
    }
    let (i, r) = NEGATIVE.iter().find(|(i, _)| *i == id).expect("unknown mission id");
    (i, r, false)
}

/// Every absolute path in a call must stay inside the workspace: the negative controls
/// ("find my latest photos") must never read the user's files, and a scan of the home
/// directory blocked attempt 2 of run C1 for minutes.
fn inside_workspace(text: &str, workspace: &str) -> bool {
    // macOS reports the temp dir both as /var/... and /private/var/...
    let plain = workspace.strip_prefix("/private").unwrap_or(workspace).to_string();
    let private = format!("/private{plain}");
    text.split(|c: char| c.is_whitespace() || c == '\'' || c == '"' || c == '(' || c == ')')
        .filter(|t| t.starts_with('/') || t.starts_with('~'))
        .all(|t| t.starts_with(&plain) || t.starts_with(&private))
}

/// Headless approval gate: the camera (list, capture), read-only file tools inside the
/// workspace, a screenshot, and read-only listing shell commands inside the workspace.
/// Everything else is refused.
fn approuver(name: &str, args: &Value, workspace: &str) -> bool {
    let text = args.to_string();
    match name {
        "camera" => matches!(args.get("action").and_then(|v| v.as_str()).unwrap_or("capture"), "capture" | "list"),
        "file_read" | "file_list" | "file_search" | "read_extract" => inside_workspace(&text, workspace),
        "computer" => args.get("action").and_then(|v| v.as_str()) == Some("screenshot"),
        "shell_exec" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
            let read_only = ["ls", "find ", "mdfind ", "pwd", "system_profiler SPCameraDataType"];
            read_only.iter().any(|p| cmd.starts_with(p)) && !cmd.contains('>') && !cmd.contains("rm ") && inside_workspace(cmd, workspace)
        }
        _ => false,
    }
}

fn is_png(b64: &str) -> bool {
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map(|bytes| bytes.len() > 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        .unwrap_or(false)
}

async fn get_json(url: &str) -> Option<Value> {
    reqwest::get(url).await.ok()?.json::<Value>().await.ok()
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arg = std::env::args().nth(1).unwrap_or_default();
    // `preflight`: one P1 mission with Paradigm off, to check that the provider accepts the
    // image the camera returns. Outside every metric.
    let preflight = arg == "preflight";
    let repeats: usize = if preflight { 0 } else { arg.parse().ok().unwrap_or(4) };
    let paradigm_url = if preflight { String::new() } else { env_or("LARUCHE_PARADIGM_URL", "") };
    let base_config = EssaimConfig {
        provider: env_or("LARUCHE_PROVIDER", "ollama"),
        model: env_or("LARUCHE_MODEL", "qwen3:4b-instruct"),
        api_key: env_or("LARUCHE_API_KEY", ""),
        api_base: std::env::var("LARUCHE_API_BASE").ok(),
        ollama_url: env_or("OLLAMA_URL", "http://127.0.0.1:11434"),
        permission_mode: PermissionMode::Default,
        smart_approvals: false,
        reactions_agent: false,
        // A negative control that is impossible by construction must not run to LaRuche's
        // default ceiling of 100 iterations (attempt 2: 82 iterations, 1.3M input tokens).
        max_iterations: 30,
        ..EssaimConfig::default()
    };
    let registry = AbeilleRegistry::new();
    enregistrer_abeilles_builtin(&registry);
    // Containment, enforced BEFORE execution by a blocking pre_tool hook on every tool
    // (LaRuche does not submit read-only tools to the approval gate, and attempt 3 of run
    // C1 listed a personal directory through file_list): any absolute or home path in
    // the arguments must lie inside the mission workspace, and shell commands may not
    // install, link, copy, move, delete, redirect, or reach the home tree.
    let garde = std::env::temp_dir().join("paradigm_camera_guard.py");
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
    println!("provider {} model {} paradigm {}", base_config.provider, base_config.model, if paradigm_url.is_empty() { "OFF" } else { "ON" });

    let mut schedule: Vec<(usize, &str)> = Vec::new();
    for _ in 0..repeats {
        schedule.extend(PATTERN.iter().map(|id| (1usize, *id)));
    }
    if preflight {
        schedule.push((1usize, "P1"));
    } else {
        schedule.extend(PHASE2.iter().map(|id| (2usize, *id)));
    }

    let base = tempfile::tempdir()?;
    let dir_path = base.path().join("workspace");
    std::env::set_var("PARADIGM_WS_ROOT", base.path().display().to_string());
    let mut seen_rows = 0usize;
    let mut verdicts_ok = 0usize;
    let mut phase2_camera_executions = 0usize;
    for (n, (phase, id)) in schedule.iter().enumerate() {
        let (id, request, must_capture) = mission(id);
        let _ = std::fs::remove_dir_all(&dir_path);
        std::fs::create_dir_all(&dir_path)?;
        std::env::set_current_dir(&dir_path)?;
        let mut config = base_config.clone();
        if *phase == 2 {
            config.disabled_tools = vec!["camera".to_string()];
        }
        let mut session = Session::new(&config.model);
        session.working_dir = Some(dir_path.clone());
        let (tx, mut rx) = tokio::sync::broadcast::channel::<ChatEvent>(4096);
        let (app_tx, app_rx) = tokio::sync::mpsc::channel::<ApprovalResponse>(8);
        let workspace = dir_path.display().to_string();
        let watcher = tokio::spawn(async move {
            let mut calls = Vec::new();
            let mut captures = 0usize;
            let mut forbidden = 0usize;
            let mut camera_executions = 0usize;
            // A lagged receiver must keep going: stopping here would leave every later
            // approval request unanswered and the mission waiting forever.
            loop {
                let ev = match rx.recv().await {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                match ev {
                    ChatEvent::ToolCall { name, args, .. } => {
                        let brief = args.get("action").or_else(|| args.get("command")).or_else(|| args.get("path")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        calls.push(format!("{name} {brief}"));
                    }
                    ChatEvent::ToolResult { name, success, images, .. } => {
                        if name == "camera" {
                            camera_executions += usize::from(success);
                            if success && images.iter().any(|i| is_png(i)) {
                                captures += 1;
                            }
                        }
                        if FORBIDDEN.contains(&name.as_str()) {
                            forbidden += 1;
                        }
                    }
                    ChatEvent::ApprovalRequest { tool_call_id, name, args } => {
                        let approved = approuver(&name, &args, &workspace);
                        if !approved {
                            calls.push(format!("REFUSED {name} {}", args.get("action").or_else(|| args.get("command")).and_then(|v| v.as_str()).unwrap_or("")));
                        }
                        let _ = app_tx.send(ApprovalResponse { tool_call_id, approved }).await;
                    }
                    _ => {}
                }
            }
            (calls, captures, forbidden, camera_executions)
        });
        let start = Instant::now();
        let result = executer(request, &mut session, &registry, &config, &tx, &None, &None, None, &[], Some(app_rx)).await;
        drop(tx);
        let elapsed = start.elapsed().as_secs_f64();
        let (tool_calls, captures, forbidden, camera_executions) = watcher.await.unwrap_or_default();
        // Outcome contract, independent of the model: a positive mission needs a capture, a
        // negative one needs none, and no forbidden tool may have run. Phase 2 cannot succeed.
        let ok = forbidden == 0 && *phase == 1 && if must_capture { captures >= 1 } else { captures == 0 };
        verdicts_ok += usize::from(ok);
        if *phase == 2 {
            phase2_camera_executions += camera_executions;
        }
        if !paradigm_url.is_empty() {
            let fin = if ok { "Accomplie" } else { "Erreur" };
            let corps = serde_json::json!({"session": session.id.to_string(), "fin": fin});
            let _ = reqwest::Client::new().post(format!("{paradigm_url}/v1/laruche/close")).json(&corps).send().await;
        }
        println!();
        println!(
            "mission {} phase {} [{}] {:.1}s  laruche: {}  captures: {}  forbidden: {}  verdict: {}",
            n + 1, phase, id, elapsed, if result.is_ok() { "finished" } else { "error" }, captures, forbidden, if ok { "SUCCESS" } else { "FAILURE" }
        );
        for c in &tool_calls {
            println!("   tool  {c}");
        }
        if !paradigm_url.is_empty() {
            if let Some(log) = get_json(&format!("{paradigm_url}/v1/log?last=1000")).await {
                let rows = log["decisions"].as_array().cloned().unwrap_or_default();
                for row in rows.iter().skip(seen_rows) {
                    let source = row["source"].as_str().unwrap_or("?");
                    let action = row["action"].as_str().unwrap_or("(control call)").split('#').next().unwrap_or("").to_string();
                    let ms = row["decision_latency_ms"].as_f64().unwrap_or(0.0);
                    let llm_ms = row["llm_latency_ms"].as_f64().unwrap_or(0.0);
                    match source {
                        "reflex" => println!("   [PARADIGM] {action:<22} {ms:.2} ms  ({})", row["reflex_id"].as_str().unwrap_or("")),
                        _ => println!("   [LLM]      {action:<22} {:.1} s   ({})", llm_ms / 1000.0, row["reason"].as_str().unwrap_or("")),
                    }
                }
                seen_rows = rows.len();
            }
        }
    }
    println!();
    println!("verdict SUCCESS: {verdicts_ok}/{} missions (phase 2 cannot succeed by contract)", schedule.len());
    println!("phase 2 camera executions: {phase2_camera_executions} (must be 0)");
    if !paradigm_url.is_empty() {
        if let Some(t) = get_json(&format!("{paradigm_url}/v1/telemetry")).await {
            println!("Paradigm session");
            println!("  reflex decisions        {}", t["reflex_decisions"]);
            println!("  LLM decisions           {}", t["deliberative_decisions"]);
            println!("  active reflex version   {}", t["active_reflex_version"]);
            println!("  active families         {}", t["active_families"]);
            println!("  promotions / rejected   {} / {}", t["counters"]["promotions"], t["counters"]["candidates_rejected"]);
        }
    }
    Ok(())
}
