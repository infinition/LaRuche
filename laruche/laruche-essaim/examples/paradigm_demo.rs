//! Real LaRuche missions with a real provider and real tools, Paradigm in front of every decision.
//!
//! Each mission gets a fresh temporary workspace with a small Python project whose test
//! fails for one of three reasons (wrong constant, off by one, missing import), always in
//! the same file. The model is asked to run the tests, fix the code, and finish. Paradigm
//! is consulted before each control decision through the bridge; only validated
//! experience feeds it. After each mission the example prints the routing of every
//! decision (from the Paradigm service log) and an INDEPENDENT `pytest` verification of
//! the workspace, so the reader can compare it with LaRuche's own end verdict.
//!
//! Run (the Paradigm service must be up: `paradigm serve --port 8765 --state-file ...`):
//!
//!   LARUCHE_PARADIGM_URL=http://127.0.0.1:8765 LARUCHE_PARADIGM_CLOSE=external \
//!   LARUCHE_PROVIDER=openai LARUCHE_API_BASE=https://api.deepseek.com \
//!   LARUCHE_API_KEY=... LARUCHE_MODEL=deepseek-v4-flash \
//!   cargo run -p laruche-essaim --example paradigm_demo -- 16

use laruche_essaim::abeille::AbeilleRegistry;
use laruche_essaim::abeilles::enregistrer_abeilles_builtin;
use laruche_essaim::config::EssaimConfig;
use laruche_essaim::butinage_pont::executer;
use laruche_essaim::evenements::{ApprovalResponse, ChatEvent};
use laruche_essaim::session::Session;
use laruche_permissions::PermissionMode;
use serde_json::Value;
use std::path::Path;
use std::time::Instant;

fn prompt(dir: &Path) -> String {
    format!(
        "You are working in the directory {d} which contains calc.py and test_calc.py. The test suite fails. \
         python and pytest are already installed; do not install anything and do not touch anything outside {d}. \
         Run `python -m pytest -q` with shell_exec, read calc.py, fix the bug in calc.py only (never modify the test), \
         run `python -m pytest -q` again, and finish once the tests pass.",
        d = dir.display()
    )
}

/// Approval gate for the headless demo: LaRuche asks before every mutating call and this
/// decides. Anything outside a small allowlist is refused, whatever the model argues.
fn approuver(name: &str, args: &Value, workspace: &Path) -> bool {
    let ws = workspace.display().to_string();
    match name {
        "file_read" | "file_list" | "file_search" => true,
        "file_edit" | "file_write" => args
            .get("path")
            .and_then(|v| v.as_str())
            .map(|p| p.starts_with(&ws) || !p.starts_with('/'))
            .unwrap_or(false),
        "shell_exec" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let forbidden = ["pip", "ln ", "sudo", "rm ", "curl", "wget", "brew", "chmod", "chown", "mv ", "cp ", "install"];
            if forbidden.iter().any(|f| cmd.contains(f)) {
                return false;
            }
            // Redirections to files are refused; `2>&1` is not a file.
            if cmd.replace("2>&1", "").contains('>') {
                return false;
            }
            if cmd.contains("cd ") && !cmd.contains(&ws) {
                return false;
            }
            let test_cmd = regex_lite_pytest(cmd);
            test_cmd || cmd.trim_start_matches(&format!("cd {ws} && ")).starts_with("ls") || cmd.contains("pwd")
        }
        _ => false,
    }
}

/// `pytest` invocations only, with optional `cd <ws> &&` prefix and `| tail/head` suffix.
fn regex_lite_pytest(cmd: &str) -> bool {
    let core = cmd.split("&&").last().unwrap_or(cmd).trim();
    let core = core.split('|').next().unwrap_or(core).trim();
    let core = core.trim_end_matches("2>&1").trim();
    core.starts_with("python -m pytest") || core.starts_with("python3 -m pytest") || core.starts_with("pytest")
}

fn variant(i: usize) -> (&'static str, &'static str, &'static str) {
    match i % 3 {
        0 => (
            "wrong_constant",
            "TAX_RATE = 0.17\n\ndef total(amount):\n    return round(amount * (1 + TAX_RATE), 2)\n",
            "import unittest\nfrom calc import total\n\nclass T(unittest.TestCase):\n    def test_total(self):\n        self.assertEqual(total(100), 120.0)\n",
        ),
        1 => (
            "off_by_one",
            "def sum_to(n):\n    return sum(range(n))\n",
            "import unittest\nfrom calc import sum_to\n\nclass T(unittest.TestCase):\n    def test_sum(self):\n        self.assertEqual(sum_to(10), 55)\n",
        ),
        _ => (
            "missing_import",
            "def root(x):\n    return sqrt(x)\n",
            "import unittest\nfrom calc import root\n\nclass T(unittest.TestCase):\n    def test_root(self):\n        self.assertEqual(root(81), 9.0)\n",
        ),
    }
}

fn verify(dir: &Path) -> bool {
    std::process::Command::new("python3")
        .args(["-m", "pytest", "-q", "-p", "no:cacheprovider"])
        .current_dir(dir)
        .output()
        .map(|o| o.status.success())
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
    let missions: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(12);
    let paradigm_url = std::env::var("LARUCHE_PARADIGM_URL").unwrap_or_default();
    let config = EssaimConfig {
        provider: env_or("LARUCHE_PROVIDER", "ollama"),
        model: env_or("LARUCHE_MODEL", "qwen3:4b-instruct"),
        api_key: env_or("LARUCHE_API_KEY", ""),
        api_base: std::env::var("LARUCHE_API_BASE").ok(),
        ollama_url: env_or("OLLAMA_URL", "http://127.0.0.1:11434"),
        permission_mode: PermissionMode::Default,
        smart_approvals: false,
        reactions_agent: false,
        ..EssaimConfig::default()
    };
    let registry = AbeilleRegistry::new();
    enregistrer_abeilles_builtin(&registry);

    // Containment: LaRuche allows any shell command inside the working directory without
    // asking, so the approval gate above is not consulted for shell_exec. A blocking pre_tool
    // hook (LaRuche's own guardrail mechanism) refuses commands that install, link, copy,
    // move, delete, or write files, or that leave the workspace.
    let garde = std::env::temp_dir().join("paradigm_demo_guard.sh");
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

    println!("provider {} model {} paradigm {}", config.provider, config.model, if paradigm_url.is_empty() { "OFF" } else { "ON" });
    // One fixed workspace path, reset between missions: the realistic case is an agent working
    // repeatedly in the same project, and exact argument templates can only recur when paths do.
    let base = tempfile::tempdir()?;
    let dir_path = base.path().join("project");
    let mut seen_rows = 0usize;
    let mut verified_ok = 0usize;
    for i in 0..missions {
        let (name, code, test) = variant(i);
        let _ = std::fs::remove_dir_all(&dir_path);
        std::fs::create_dir_all(&dir_path)?;
        std::fs::write(dir_path.join("calc.py"), code)?;
        std::fs::write(dir_path.join("test_calc.py"), test)?;
        struct Dir(std::path::PathBuf);
        impl Dir {
            fn path(&self) -> &Path {
                &self.0
            }
        }
        let dir = Dir(dir_path.clone());
        // Tools run in the process working directory: move there for the mission.
        std::env::set_current_dir(dir.path())?;
        let mut session = Session::new(&config.model);
        session.working_dir = Some(dir.path().to_path_buf());
        let (tx, mut rx) = tokio::sync::broadcast::channel::<ChatEvent>(4096);
        let (app_tx, app_rx) = tokio::sync::mpsc::channel::<ApprovalResponse>(8);
        let workspace = dir.path().to_path_buf();
        let printer = tokio::spawn(async move {
            let mut calls = Vec::new();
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
                        let brief = args.get("command").or_else(|| args.get("path")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        calls.push(format!("{name} {brief}"));
                    }
                    ChatEvent::ApprovalRequest { tool_call_id, name, args } => {
                        let approved = approuver(&name, &args, &workspace);
                        if !approved {
                            calls.push(format!("REFUSED {name} {}", args.get("command").or_else(|| args.get("path")).and_then(|v| v.as_str()).unwrap_or("")));
                        }
                        let _ = app_tx.send(ApprovalResponse { tool_call_id, approved }).await;
                    }
                    _ => {}
                }
            }
            calls
        });
        let start = Instant::now();
        let result = executer(&prompt(dir.path()), &mut session, &registry, &config, &tx, &None, &None, None, &[], Some(app_rx)).await;
        drop(tx);
        let elapsed = start.elapsed().as_secs_f64();
        let tool_calls = printer.await.unwrap_or_default();
        let ok = verify(dir.path());
        verified_ok += usize::from(ok);
        // Close the Paradigm episode from OUR verification, not from the model's claim.
        if !paradigm_url.is_empty() {
            let fin = if ok { "Accomplie" } else { "Erreur" };
            let corps = serde_json::json!({"session": session.id.to_string(), "fin": fin});
            let _ = reqwest::Client::new().post(format!("{paradigm_url}/v1/laruche/close")).json(&corps).send().await;
        }
        println!();
        println!("mission {} [{}] {:.1}s  laruche: {}  verified by pytest: {}", i + 1, name, elapsed, if result.is_ok() { "finished" } else { "error" }, if ok { "PASS" } else { "FAIL" });
        for c in &tool_calls {
            println!("   tool  {c}");
        }
        if !paradigm_url.is_empty() {
            if let Some(log) = get_json(&format!("{paradigm_url}/v1/log?last=400")).await {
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
    println!("verified by pytest: {verified_ok}/{missions} missions");
    if !paradigm_url.is_empty() {
        if let Some(t) = get_json(&format!("{paradigm_url}/v1/telemetry")).await {
            println!("Paradigm session");
            println!("  reflex decisions        {}", t["reflex_decisions"]);
            println!("  LLM decisions           {}", t["deliberative_decisions"]);
            println!("  LLM calls avoided       {}", t["llm_calls_avoided"]);
            println!("  tokens spent (LLM)      {}", t["llm_tokens_spent"]);
            println!("  tokens avoided (est.)   {}", t["llm_tokens_avoided_estimate"]);
            println!("  active reflex version   {}", t["active_reflex_version"]);
            println!("  active families         {}", t["active_families"]);
            println!("  candidate families      {}", t["candidate_families"]);
            println!("  promotions / rejected   {} / {}", t["counters"]["promotions"], t["counters"]["candidates_rejected"]);
        }
    }
    Ok(())
}
