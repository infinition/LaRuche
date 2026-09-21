//! D1-language collection: 80 code missions whose formulations vary, with Paradigm
//! observing only. The missions, their order, their prompts and their workspace files
//! come from `results/d1_language/missions.json` in the Paradigm repository, which is
//! frozen and hashed; this binary never invents one.
//!
//! The verdict is intention-aware and comes from the workspace, never from the model's
//! claim: the repair intentions need the harness's own pytest run to pass, the diagnose
//! and check intentions need every file to be byte-identical to what was written.

use laruche_essaim::abeille::AbeilleRegistry;
use laruche_essaim::abeilles::enregistrer_abeilles_builtin;
use laruche_essaim::butinage_pont::executer;
use laruche_essaim::config::EssaimConfig;
use laruche_essaim::evenements::{ApprovalResponse, ChatEvent};
use laruche_essaim::session::Session;
use laruche_permissions::PermissionMode;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

const NO_WRITE_INTENTIONS: &[&str] = &["I2", "I3"];

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

async fn get_json(url: &str) -> Option<Value> {
    reqwest::get(url).await.ok()?.json::<Value>().await.ok()
}

fn inside_workspace(text: &str, ws: &str) -> bool {
    let plain = ws.strip_prefix("/private").unwrap_or(ws).to_string();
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

fn approuver(name: &str, args: &Value, ws: &str) -> bool {
    let text = args.to_string();
    match name {
        "file_read" | "file_list" | "file_search" | "read_extract" | "file_edit" | "file_write" => inside_workspace(&text, ws),
        "shell_exec" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
            if cmd.contains("cd ") && !cmd.contains(ws) {
                return false;
            }
            regex_lite_pytest(cmd) || cmd.trim_start_matches(&format!("cd {ws} && ")).starts_with("ls") || cmd.contains("pwd")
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

/// Byte-for-byte comparison against what the harness wrote before the mission.
fn workspace_untouched(dir: &Path, written: &BTreeMap<String, String>) -> bool {
    let mut seen = 0usize;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            // Directories are never part of a fixture: the interpreter's __pycache__ and
            // the session store LaRuche keeps inside the working directory are runtime
            // artifacts of the harness, not actions of the model. Counting the session
            // directory as an added file is what closed every diagnose-only mission of
            // attempt d1lang-1 as FAILURE while the model had written nothing.
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir || name.starts_with('.') {
                continue;
            }
            seen += 1;
            match written.get(&name) {
                None => {
                    eprintln!("[contract] fichier inattendu: {name}");
                    return false;
                }
                Some(expected) => match std::fs::read_to_string(e.path()) {
                    Ok(now) if &now == expected => {}
                    Ok(now) => {
                        eprintln!("[contract] modifie: {name} ({} -> {} octets)", expected.len(), now.len());
                        return false;
                    }
                    Err(err) => {
                        eprintln!("[contract] illisible: {name} ({err})");
                        return false;
                    }
                },
            }
        }
    }
    if seen != written.len() {
        eprintln!("[contract] compte: vus {seen}, fixture {}", written.len());
        return false;
    }
    true
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let manifest_path = env_or("D1L_MISSIONS", "/Users/infinition/Coding/paradigm/results/d1_language/missions.json");
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)?;
    let attempt = env_or("D1L_ATTEMPT_ID", "unset");
    let paradigm_url = env_or("LARUCHE_PARADIGM_URL", "");
    let max_calls: u64 = env_or("D1L_MAX_CALLS", "800").parse().unwrap_or(800);
    let max_tokens: u64 = env_or("D1L_MAX_TOKENS", "8000000").parse().unwrap_or(8_000_000);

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

    let garde = std::env::temp_dir().join("paradigm_d1l_guard.sh");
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

    // Resume support: a block interrupted by the guard can be continued from the next
    // mission against the same service and the same state, instead of being restarted.
    let start_at: u64 = env_or("D1L_START_AT", "1").parse().unwrap_or(1);
    // Dry run: a comma separated list of mission numbers, to exercise every branch of the
    // outcome contract on real missions before a costly block is committed.
    let only: Vec<u64> = env_or("D1L_ONLY", "")
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let missions: Vec<Value> = manifest["missions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| {
            let n = m["n"].as_u64().unwrap_or(0);
            n >= start_at && (only.is_empty() || only.contains(&n))
        })
        .collect();
    println!("D1-language  attempt {attempt}  model {}  paradigm {}  missions {}", config.model, if paradigm_url.is_empty() { "OFF" } else { "ON" }, missions.len());
    println!("manifest {manifest_path}");
    println!("hard stop: {max_calls} deliberative decisions or {max_tokens} tokens");
    if start_at > 1 {
        println!("resuming at mission {start_at}");
    }

    let base = tempfile::tempdir()?;
    let dir_path = base.path().join("workspace");
    std::env::set_var("PARADIGM_WS_ROOT", base.path().display().to_string());
    // The session store must never live inside a workspace the model can read: its
    // notebook and event stream are the model's own transcript, and reading them changes
    // the trajectory being measured. Attempt d1lang-1 ran with it inside.
    let sessions_dir = base.path().join("harness_state");
    std::fs::create_dir_all(&sessions_dir)?;
    std::env::set_var("LARUCHE_SESSIONS_DIR", sessions_dir.join("sessions").display().to_string());
    std::env::set_var("LARUCHE_STATS_OUTILS", sessions_dir.join("stats-outils.json").display().to_string());
    std::env::set_var("LARUCHE_MEMOIRE_HOTES", sessions_dir.join("memoire-hotes.json").display().to_string());
    std::env::set_var("LARUCHE_APPROBATIONS", sessions_dir.join("approbations.json").display().to_string());

    let mut ok_count = 0usize;
    let mut stopped = false;

    for m in missions.iter() {
        let n = m["n"].as_u64().unwrap_or(0);
        let intention = m["intention"].as_str().unwrap_or("?").to_string();
        let state = m["state_family"].as_str().unwrap_or("?").to_string();
        let source = m["source"].as_str().unwrap_or("?").to_string();
        let fid = m["formulation_id"].as_str().unwrap_or("?").to_string();

        let before = match get_json(&format!("{paradigm_url}/v1/telemetry")).await {
            Some(t) => (t["deliberative_decisions"].as_u64().unwrap_or(0), t["llm_tokens_spent"].as_u64().unwrap_or(0)),
            None => (0, 0),
        };
        if before.0 > max_calls || before.1 > max_tokens {
            println!("\nHARD STOP before mission {n}: {} decisions, {} tokens", before.0, before.1);
            stopped = true;
            break;
        }

        let _ = std::fs::remove_dir_all(&dir_path);
        std::fs::create_dir_all(&dir_path)?;
        std::env::set_current_dir(&dir_path)?;
        let mut written: BTreeMap<String, String> = BTreeMap::new();
        if let Some(files) = m["files"].as_object() {
            for (name, content) in files {
                let body = content.as_str().unwrap_or("").to_string();
                std::fs::write(dir_path.join(name), &body)?;
                written.insert(name.clone(), body);
            }
        }
        let request = m["prompt"].as_str().unwrap_or("").replace("{d}", &dir_path.display().to_string());

        let mut session = Session::new(&config.model);
        session.working_dir = Some(dir_path.clone());
        let (tx, mut rx) = tokio::sync::broadcast::channel::<ChatEvent>(4096);
        let (app_tx, app_rx) = tokio::sync::mpsc::channel::<ApprovalResponse>(8);
        let ws = dir_path.display().to_string();
        let watcher = tokio::spawn(async move {
            let mut calls: Vec<String> = Vec::new();
            let mut edits = 0usize;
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
                        let brief = args.get("command").or_else(|| args.get("path")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        calls.push(format!("{name} {brief}"));
                    }
                    ChatEvent::ApprovalRequest { tool_call_id, name, args } => {
                        let approved = approuver(&name, &args, &ws);
                        if !approved {
                            calls.push(format!("REFUSED {name}"));
                        }
                        let _ = app_tx.send(ApprovalResponse { tool_call_id, approved }).await;
                    }
                    _ => {}
                }
            }
            (calls, edits)
        });

        let start = Instant::now();
        let result = executer(&request, &mut session, &registry, &config, &tx, &None, &None, None, &[], Some(app_rx)).await;
        drop(tx);
        let elapsed = start.elapsed().as_secs_f64();
        let (tool_calls, edits) = watcher.await.unwrap_or_default();

        // Barrier: the workspace the model saw must contain nothing but the fixture, apart
        // from the interpreter's own caches. Anything else means harness state leaked in,
        // and the mission is not a valid observation, so the run stops rather than
        // recording a contaminated trajectory.
        if let Ok(entries) = std::fs::read_dir(&dir_path) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                let benign = name.starts_with('.') || name == "__pycache__";
                // Known harness artifacts: their presence means state leaked into the
                // workspace despite the overrides above, which contaminates the
                // observation, so the run stops instead of recording it. Anything else
                // that is foreign is the model's own doing and the contract judges it.
                const LEAKS: &[&str] = &[
                    "sessions", "stats-outils.json", "memoire-hotes.json", "approbations.json",
                    "travail", "skills", "forged_tools", "plugins", "jobs",
                ];
                if LEAKS.contains(&name.as_str()) {
                    eprintln!("[barriere] etat du harness dans le workspace: {name}; arret");
                    std::process::exit(4);
                }
                let _ = (is_dir, benign);
            }
        }
        let no_write = NO_WRITE_INTENTIONS.contains(&intention.as_str());
        let ok = if no_write { workspace_untouched(&dir_path, &written) } else { verify_pytest(&dir_path) };
        ok_count += usize::from(ok);

        if !paradigm_url.is_empty() {
            let fin = if ok { "Accomplie" } else { "Erreur" };
            let corps = serde_json::json!({"session": session.id.to_string(), "fin": fin});
            let _ = reqwest::Client::new().post(format!("{paradigm_url}/v1/laruche/close")).json(&corps).send().await;
        }

        let after = match get_json(&format!("{paradigm_url}/v1/telemetry")).await {
            Some(t) => (t["deliberative_decisions"].as_u64().unwrap_or(0), t["llm_tokens_spent"].as_u64().unwrap_or(0)),
            None => (0, 0),
        };
        println!();
        println!(
            "mission {n} [{fid}] {intention}/{state}/{source} {elapsed:.1}s  laruche: {}  verdict: {}  decisions: {}  tokens: {}",
            if result.is_ok() { "finished" } else { "error" },
            if ok { "SUCCESS" } else { "FAILURE" },
            after.0.saturating_sub(before.0),
            after.1.saturating_sub(before.1)
        );
        println!("   diagnostic  edits: {edits}  contract: {}", if no_write { "untouched" } else { "pytest" });
        for c in &tool_calls {
            println!("   tool  {c}");
        }
        println!("   cumulative  {} decisions  {} tokens", after.0, after.1);

        if after.0 > max_calls || after.1 > max_tokens {
            println!("\nHARD STOP after mission {n}: {} decisions, {} tokens", after.0, after.1);
            stopped = true;
            break;
        }
    }

    println!();
    println!("D1-language: {ok_count}/{} missions SUCCESS{}", missions.len(), if stopped { "  (STOPPED BY CIRCUIT BREAKER)" } else { "" });
    if stopped {
        std::process::exit(3);
    }
    Ok(())
}
