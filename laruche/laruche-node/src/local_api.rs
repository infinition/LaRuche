//! Local/system HTTP endpoints (cwd, local media, onboarding, file suggest, RPC, model preload, webhook) - split out of main.rs.

use crate::*;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Json};
use axum::http::StatusCode;
use std::sync::Arc;

/// Le bureau de l'agent, distinct du foyer de la ruche.
///
/// Les deux etaient le meme dossier, et cela posait probleme a deux titres. Le
/// desordre d'abord: chaque script, chaque fichier de test, chaque dossier de
/// travail d'une eclaireuse atterrissait a cote de `memoire.db`, de `sessions/` et
/// de `skills/`. Plus grave ensuite: changer de dossier depuis le chat appelait
/// `set_current_dir` sur le PROCESSUS, alors que `sessions/`, `skills/` et
/// `memoire.db` se resolvent en relatif depuis la. Choisir un autre dossier
/// deplacait donc la resolution des donnees: la ruche ecrivait ses sessions
/// ailleurs et ne les retrouvait plus au redemarrage.
///
/// Le foyer reste le repertoire du processus, immuable. Ceci est le bureau, et il
/// est le seul a bouger.
pub(crate) fn dossier_travail_defaut() -> std::path::PathBuf {
    // LE FOYER, et non `travail/`.
    //
    // Le pointer sur `travail/` cassait tous les scripts de skills, et en silence.
    // Un skill embarque ses scripts dans son propre dossier, et son SKILL.md les
    // invoque en relatif depuis le foyer:
    //
    //     python skills/arxiv/scripts/search_arxiv.py "..."
    //
    // Or `shell_exec` et `execute_code` prennent ce dossier comme repertoire du
    // processus. Depuis `travail/`, cette ligne cherche `travail/skills/arxiv/...`,
    // qui n'existe pas, et l'agent ne recoit qu'un fichier introuvable sans savoir
    // pourquoi. Six skills livres embarquent des scripts.
    //
    // Le rangement se gagne autrement: `travail/` existe, il est cree au demarrage
    // et annonce a l'agent comme son brouillon. Et ce qui comptait vraiment est
    // acquis: changer ce dossier ne deplace plus la resolution des donnees de la
    // ruche, puisqu'il ne touche plus au repertoire du PROCESSUS.
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

/// Le brouillon de l'agent: ou poser un script d'essai, un fichier de passage.
///
/// Cree au demarrage et nomme dans le prompt, pour que ces fichiers cessent
/// d'atterrir a cote de `memoire.db`, de `sessions/` et de `skills/`.
pub(crate) fn dossier_brouillon() -> std::path::PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("travail")
}

/// GET /api/cwd: le bureau courant de l'agent.
/// Ce que le diagnostic doit dire du modele d Apple: s il peut repondre, et
/// sinon la phrase qui envoie l utilisateur au bon endroit. Le crate n existe
/// que sur macOS, et lui-meme se construit a vide si le SDK ne porte pas le
/// framework, d ou les deux etages de conditions.
#[cfg(target_os = "macos")]
fn etat_apple() -> (bool, String) {
    let etat = laruche_apple::availability();
    if etat == laruche_apple::Availability::Ready {
        return (
            true,
            "Apple's on-device model is ready: nothing to download, nothing to start.".to_string(),
        );
    }
    (false, etat.reason().to_string())
}

#[cfg(not(target_os = "macos"))]
fn etat_apple() -> (bool, String) {
    (
        false,
        "Apple's on-device model only exists on macOS.".to_string(),
    )
}

/// GET /api/local/apple - ce que l interface doit savoir du modele d Apple:
/// s il existe sur ce systeme, s il peut repondre, et sinon pourquoi.
pub(crate) async fn api_apple() -> Json<serde_json::Value> {
    let (pret, raison) = etat_apple();
    Json(serde_json::json!({
        "supporte": cfg!(target_os = "macos"),
        "pret": pret,
        "raison": raison,
        // Entree et sortie confondues: l interface en a besoin pour avertir
        // avant qu un long fil ne se fasse raccourcir.
        "contexte": laruche_essaim::providers::APPLE_CONTEXTE,
    }))
}

pub(crate) async fn api_get_cwd(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cwd = state.dossier_travail.read().await.display().to_string();
    let foyer = std::env::current_dir()
        .unwrap_or_default()
        .display()
        .to_string();
    Json(serde_json::json!({ "cwd": cwd, "foyer": foyer }))
}

/// POST /api/cwd: choisir le bureau. Ne touche PAS au repertoire du processus.
pub(crate) async fn api_set_cwd(
    State(state): State<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let path = body["cwd"].as_str().unwrap_or("").trim();
    if path.is_empty() {
        return Json(serde_json::json!({"error": "cwd is required"}));
    }
    let p = std::path::Path::new(path);
    // On CREE le dossier s'il manque: refuser un chemin qui n'existe pas encore
    // obligeait a sortir de l'application pour le fabriquer a la main.
    if !p.exists() {
        if let Err(e) = std::fs::create_dir_all(p) {
            return Json(serde_json::json!({"error": format!("Cannot create {path}: {e}")}));
        }
    }
    if !p.is_dir() {
        return Json(serde_json::json!({"error": format!("Not a directory: {path}")}));
    }
    let absolu = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    *state.dossier_travail.write().await = absolu.clone();
    // Et les OUTILS suivent. Sans cette ligne le reglage etait purement decoratif:
    // il changeait l affichage de la barre du chat et rien d autre, les outils
    // continuant de tourner dans le foyer.
    laruche_essaim::config::definir_dossier_travail(absolu.clone());
    info!(cwd = %absolu.display(), "working directory changed");
    Json(serde_json::json!({ "cwd": absolu.display().to_string() }))
}

/// GET /api/fs/dirs?path=... : les sous-dossiers d'un chemin, pour le selecteur.
///
/// Le selecteur vit cote SERVEUR et non dans le navigateur: `<input
/// webkitdirectory>` ne rend jamais de chemin absolu, par principe de securite du
/// navigateur, et c'est justement un chemin absolu qu'il faut ici. Le serveur
/// tourne sur la machine visee, il sait lire son disque, et il le fait de la meme
/// facon sur Windows, macOS et Linux.
pub(crate) async fn api_fs_dirs(
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let demande = q.get("path").map(String::as_str).unwrap_or("").trim();
    let base = if demande.is_empty() {
        dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."))
    } else {
        std::path::PathBuf::from(demande)
    };
    let base = std::fs::canonicalize(&base).unwrap_or(base);
    let mut dossiers: Vec<serde_json::Value> = Vec::new();
    if let Ok(entrees) = std::fs::read_dir(&base) {
        for e in entrees.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if !t.is_dir() {
                continue;
            }
            let nom = e.file_name().to_string_lossy().to_string();
            // Les dossiers caches encombrent sans servir.
            if nom.starts_with('.') {
                continue;
            }
            dossiers.push(serde_json::json!({
                "nom": nom,
                "chemin": e.path().display().to_string()
            }));
        }
    }
    dossiers.sort_by(|a, b| {
        a["nom"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["nom"].as_str().unwrap_or("").to_lowercase())
    });
    Json(serde_json::json!({
        "chemin": base.display().to_string(),
        "parent": base.parent().map(|p| p.display().to_string()),
        "dossiers": dossiers
    }))
}

/// GET /api/media/local?path=...: serves an explicitly selected local media file.
///
/// The route is intentionally confined to the current workspace. `media_present`
/// applies the same restriction before it ever produces a local-media card.
#[derive(Deserialize)]
pub(crate) struct LocalMediaQuery {
    path: String,
}

pub(crate) async fn api_media_local(
    Query(query): Query<LocalMediaQuery>,
) -> Result<axum::response::Response, StatusCode> {
    const MAX_LOCAL_MEDIA_BYTES: u64 = 250 * 1024 * 1024;

    let root = std::env::current_dir()
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let path = std::fs::canonicalize(&query.path).map_err(|_| StatusCode::NOT_FOUND)?;
    if !path.starts_with(&root) {
        return Err(StatusCode::FORBIDDEN);
    }
    let metadata = std::fs::metadata(&path).map_err(|_| StatusCode::NOT_FOUND)?;
    if !metadata.is_file() {
        return Err(StatusCode::NOT_FOUND);
    }
    if metadata.len() > MAX_LOCAL_MEDIA_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mime = local_media_mime(&path);
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, mime),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

fn local_media_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

pub(crate) async fn api_onboarding(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let mut steps = Vec::new();

    // 1. The LLM backend that is ACTUALLY configured.
    // This used to probe Ollama unconditionally, so anyone on a cloud provider or on
    // llama.cpp collected two red crosses for software they do not need and cannot fix.
    // A hosted provider is not probed at all: reaching it costs a billable request and
    // proves little beyond the key being present.
    let ec = state.essaim_config.read().await;
    let modele = ec.model.clone();
    let provider = ec.provider.clone();
    let est_ollama = matches!(ec.provider.as_str(), "ollama" | "");
    let (nom_backend, url_sonde, aide): (String, Option<String>, String) = match ec.provider.as_str()
    {
        "ollama" | "" => (
            "Ollama".into(),
            Some(format!("{}/api/tags", ec.ollama_url)),
            "Install Ollama: https://ollama.com/download".into(),
        ),
        "llamacpp" | "llama.cpp" | "llama-server" => (
            "llama.cpp".into(),
            Some(format!(
                "{}/v1/models",
                ec.api_base.as_deref().unwrap_or("http://127.0.0.1:8001")
            )),
            "Start llama-server, then set its address in Settings > Providers.".into(),
        ),
        "lmstudio" | "lm-studio" => (
            "LM Studio".into(),
            Some(format!(
                "{}/v1/models",
                ec.api_base.as_deref().unwrap_or("http://127.0.0.1:1234")
            )),
            "Start the local server in LM Studio (Developer tab).".into(),
        ),
        "vllm" => (
            "vLLM".into(),
            Some(format!(
                "{}/v1/models",
                ec.api_base.as_deref().unwrap_or("http://127.0.0.1:8000")
            )),
            "Start vLLM with its OpenAI-compatible server.".into(),
        ),
        "anthropic" => ("Anthropic".into(), None, String::new()),
        "codex" => ("ChatGPT Codex".into(), None, String::new()),
        "xai" => ("SuperGrok (xAI)".into(), None, String::new()),
        // The shipped engine has no address to probe: it is "reachable" when a
        // llama-server binary exists and the chosen file is in the folder.
        "laruche_local" => ("LaRuche local".into(), None, String::new()),
        // Apple's own model has no address either, and nothing to install: the
        // system either carries it or says why it cannot.
        "apple" => ("Apple, on this Mac".into(), None, String::new()),
        pair if pair.starts_with("peer:") => ("Swarm node".into(), None, String::new()),
        autre => (
            format!("{autre} (OpenAI-compatible)"),
            ec.api_base.clone().map(|b| format!("{b}/v1/models")),
            "Set the API address in Settings > Providers.".into(),
        ),
    };
    // La cle, prise AVANT de rendre le verrou: le sondage en a besoin.
    let cle = ec.api_key.clone();
    drop(ec);

    /// Ce que le sondage a appris. Trois issues, pas deux.
    ///
    /// Le sondage repondait par un booleen, et disait donc « injoignable » aussi
    /// bien pour une adresse fausse que pour une adresse juste qui refuse la
    /// requete. Or `/v1/models` est protege chez la plupart des hebergeurs: le
    /// controle partait sans cle, recevait un 401, et annoncait une panne de
    /// reseau. L'utilisateur est alors envoye corriger une URL qui etait bonne,
    /// pendant que la conversation, elle, fonctionnait.
    enum Sonde {
        Ok,
        Refuse(u16),
        Injoignable,
    }

    let sonde = match &url_sonde {
        Some(url) => {
            let mut req = reqwest::Client::new()
                .get(url)
                .timeout(std::time::Duration::from_secs(3));
            if !cle.trim().is_empty() {
                req = req.bearer_auth(cle.trim());
            }
            match req.send().await {
                Ok(r) if r.status().is_success() => Sonde::Ok,
                Ok(r) => Sonde::Refuse(r.status().as_u16()),
                Err(_) => Sonde::Injoignable,
            }
        }
        // Hosted provider: configured is as far as we can tell without spending money.
        None => Sonde::Ok,
    };
    let mut backend_ok = matches!(sonde, Sonde::Ok);
    let mut instruction_locale: Option<String> = None;
    if provider == "laruche_local" {
        let binaire = state.moteur_local.binaire();
        let dispo = crate::moteur_local_api::modeles_chat_disponibles(&state)
            .iter()
            .any(|m| crate::moteur_local_api::nom_de_modele_chat(m) == modele);
        backend_ok = binaire.is_some() && dispo;
        instruction_locale = Some(match (binaire, dispo) {
            (None, _) => "No llama-server engine found: install llama.cpp or set LARUCHE_LLAMA_SERVER (Settings > Models & Providers > Local engine).".to_string(),
            (Some(_), false) => format!("The model \"{modele}\" is not in the models folder (Settings > Local models)."),
            (Some(b), true) => format!("Built-in engine ready ({}), started on demand for {modele}.", b.version.clone().unwrap_or_else(|| "llama-server".into())),
        });
    }
    if provider == "apple" {
        let etat = etat_apple();
        backend_ok = etat.0;
        instruction_locale = Some(etat.1);
    }
    steps.push(serde_json::json!({
        "step": 1, "title": format!("LLM backend - {nom_backend}"),
        "done": backend_ok,
        // Where the user goes to act. The web modal turns it into a button, the CLI
        // prints it as a path. One source, two renderings - so they cannot drift.
        "section": "providers",
        // Chaque issue a sa phrase, parce que chacune demande un geste different:
        // corriger l'adresse, corriger la cle, ou ne rien faire.
        "instruction": match (&url_sonde, &sonde) {
            _ if instruction_locale.is_some() => instruction_locale.clone().unwrap_or_default(),
            (Some(u), Sonde::Ok) => format!("Connected to {u}"),
            (Some(u), Sonde::Refuse(401)) | (Some(u), Sonde::Refuse(403)) => format!(
                "{u} answers, but refuses the API key. The address is right: check the                  key in Settings > Providers."
            ),
            (Some(u), Sonde::Refuse(c)) => format!(
                "{u} answers with HTTP {c}. The address is reachable, so the problem is                  the endpoint or the account, not the network."
            ),
            (Some(u), Sonde::Injoignable) => format!("Cannot reach {u}. {aide}"),
            (None, _) => format!("{nom_backend}: hosted provider, configured."),
        },
    }));

    // 2. LLM model configured?
    steps.push(serde_json::json!({
        "step": 2, "title": "LLM Model",
        "done": backend_ok,
        "section": "providers",
        "instruction": if est_ollama {
            format!("Current model: {modele}. To install another: ollama pull <name>")
        } else {
            format!("Current model: {modele}, served by {nom_backend}.")
        },
    }));

    // 3. Embedding model (semantic memory)? REAL probe - this was a hardcoded
    // `done: false` stub. We ask for an actual vector through the same client the
    // memory uses (HttpEmbedder: Ollama `/api/embed` or llama.cpp `/v1/embeddings`,
    // format auto-detected), so the check reflects the truth whatever the backend.
    // The configuration in force: the setting, else the launcher's environment,
    // else the default (same resolution as the memory itself).
    let (cfg_emb, _source) = crate::embeddings_config::effective_de(&state).await;
    let embed_url = cfg_emb.url.clone();
    let embed_model = cfg_emb.model.clone();
    let embed_ok = match cfg_emb.embedder(&state.moteur_local) {
        Some(e) => e.embed("ping").await.map(|v| !v.is_empty()).unwrap_or(false),
        None => false,
    };
    // With a local engine at hand, the fix is one click: the light embedding
    // model (139 MiB) run by LaRuche itself. Without one, the old advice.
    let moteur_local = state.moteur_local.binaire().is_some();
    let nomic_present = state
        .modeles_locaux
        .liste()
        .iter()
        .any(|m| m.fichier == "nomic-embed-text-v1.5.Q8_0.gguf" && m.etat == laruche_local::EtatFichier::Disponible);
    let mut etape3 = serde_json::json!({
        "step": 3, "title": "Embeddings Model (RAG)",
        "done": embed_ok,
        "section": "providers",
        // Optional, not broken: say what is actually lost so nobody chases a red cross
        // for a feature they may not want.
        "optional": true,
        "instruction": if embed_ok {
            if cfg_emb.est_local() {
                format!("Semantic memory active: {} on the built-in engine", cfg_emb.nom_modele())
            } else {
                format!("Semantic memory active: {embed_model} @ {embed_url}")
            }
        } else if moteur_local {
            "Optional. Lets the memory find a note worded differently from your question. LaRuche can run a light embedding model itself (Nomic Embed, 139 MB, no Ollama needed); a chat model is a separate choice.".to_string()
        } else {
            format!("Optional. Without it LaRuche still works and still writes to memory, but recall is keyword-only: it cannot find a note worded differently from your question. Enable with lancer_embeddings.bat, or: ollama pull {embed_model}")
        },
    });
    if !embed_ok && moteur_local {
        etape3["action"] = serde_json::json!({
            "kind": "activer_embeddings_local",
            "taille_mio": 139,
            "deja_present": nomic_present,
        });
    }
    steps.push(etape3);

    // 4. Voice services? REAL probe: GET /health on the URLs the runtime
    // resolves (local defaults + mesh discovery), like the embeddings check.
    // Mesh capability flags alone said "not found" while the local services
    // were up, and could say "available" for a dead node.
    let (stt_url, tts_url) = crate::voice_api::resolve_voice_urls(&state).await;
    let (has_stt, has_tts) = tokio::join!(
        crate::voice_api::voice_service_up(&stt_url),
        crate::voice_api::voice_service_up(&tts_url),
    );
    steps.push(serde_json::json!({
        "step": 4, "title": "Voice services (STT/TTS)",
        "done": has_stt && has_tts,
        "section": "voice",
        "optional": true,
        "instruction": if has_stt && has_tts { format!("STT ({stt_url}) and TTS ({tts_url}) responding.") }
            else { "Optional. Only needed to talk to LaRuche out loud; typing works either way. Run: cd laruche-voix && python -m src.stt_service && python -m src.tts_service".to_string() },
    }));

    // 5. Chrome for browser tools?
    let has_chrome = if cfg!(windows) {
        std::path::Path::new(r"C:\Program Files\Google\Chrome\Application\chrome.exe").exists()
    } else {
        which::which("google-chrome").is_ok()
    };
    steps.push(serde_json::json!({
        "step": 5, "title": "Chrome/Edge (browser tools)",
        "done": has_chrome,
        "section": "capabilities",
        "optional": true,
        "instruction": if has_chrome { "Chrome detected." } else { "Optional. Only the browser tools (navigate, screenshot) need it; everything else runs without." },
    }));

    // Setup is COMPLETE once the required steps pass. Counting the optional ones kept the
    // badge amber forever on a perfectly working install, which read as a permanent error.
    let requis: Vec<_> = steps
        .iter()
        .filter(|s| !s["optional"].as_bool().unwrap_or(false))
        .collect();
    let requis_ok = requis
        .iter()
        .filter(|s| s["done"].as_bool().unwrap_or(false))
        .count();
    let done_count = steps
        .iter()
        .filter(|s| s["done"].as_bool().unwrap_or(false))
        .count();

    Json(serde_json::json!({
        "progress": format!("{}/{}", requis_ok, requis.len()),
        "complete": requis_ok == requis.len(),
        // Kept so the panel can still say how many of the extras are on.
        "optional_done": done_count - requis_ok,
        "optional_total": steps.len() - requis.len(),
        "steps": steps,
    }))
}

/// GET /api/files/suggest?q=partial_path: autocomplete file paths.
pub(crate) async fn api_files_suggest(
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let query = params.get("q").map(|s| s.as_str()).unwrap_or(".");
    let path = std::path::Path::new(query);

    // Determine the directory to list and the prefix to match
    let (dir, prefix) = if path.is_dir() {
        (path.to_path_buf(), String::new())
    } else {
        let parent = path.parent().unwrap_or(std::path::Path::new("."));
        let prefix = path
            .file_name()
            .map(|f| f.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        (parent.to_path_buf(), prefix)
    };

    let mut suggestions = Vec::new();

    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten().take(20) {
            let name = entry.file_name().to_string_lossy().to_string();
            if prefix.is_empty() || name.to_lowercase().starts_with(&prefix) {
                let full_path = entry.path().display().to_string();
                let is_dir = entry.path().is_dir();
                suggestions.push(serde_json::json!({
                    "name": name,
                    "path": full_path,
                    "is_dir": is_dir,
                }));
            }
        }
    }

    Json(serde_json::json!(suggestions))
}

/// POST /api/rpc: Remote Procedure Call between Miel nodes.
/// Body: {"method": "infer|status|tools|ping", "params": {...}}
/// Allows nodes to invoke capabilities on each other.
pub(crate) async fn api_rpc(
    State(state): State<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    *state.last_activity.write().await = std::time::Instant::now();
    let method = body["method"].as_str().unwrap_or("");
    let params = &body["params"];

    match method {
        "ping" => {
            let manifest = state.manifest.read().await;
            Json(serde_json::json!({
                "result": "pong",
                "node": state.config.node_name,
                "uptime_secs": manifest.uptime_secs,
            }))
        }
        "tools" => Json(serde_json::json!({
            "result": state.essaim_registry.noms(),
        })),
        "status" => {
            let manifest = state.manifest.read().await;
            Json(serde_json::json!({
                "result": {
                    "node_name": manifest.node_name,
                    "tier": format!("{:?}", manifest.hardware_tier),
                    "cpu_pct": manifest.resources.cpu_usage_pct,
                    "memory_used_mb": manifest.resources.memory_used_mb,
                    "tokens_per_sec": manifest.performance.tokens_per_sec,
                    "queue_depth": manifest.performance.queue_depth,
                }
            }))
        }
        "execute_tool" => {
            let tool_name = params["name"].as_str().unwrap_or("");
            let tool_args = params["arguments"].clone();
            let ctx = laruche_essaim::ContextExecution::default();
            match state
                .essaim_registry
                .executer(tool_name, tool_args, &ctx)
                .await
            {
                Ok(result) => Json(serde_json::json!({
                    "result": {
                        "success": result.success,
                        "output": result.output,
                        "error": result.error,
                    }
                })),
                Err(e) => Json(serde_json::json!({ "error": e.to_string() })),
            }
        }
        _ => Json(serde_json::json!({
            "error": format!("Unknown RPC method: '{}'. Available: ping, tools, status, execute_tool", method),
        })),
    }
}

/// POST /api/preload: preload a model into Ollama VRAM.
/// Sends a minimal generate request to warm up the model.
pub(crate) async fn api_preload(
    State(state): State<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let default_model = state.essaim_config.read().await.model.clone();
    let model = body["model"].as_str().unwrap_or(&default_model).to_string();

    info!(model = %model, "Preloading model into Ollama");
    let start = std::time::Instant::now();

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    // Ollama loads the model on first request. Send a minimal prompt.
    let result = client
        .post(format!("{}/api/generate", state.config.ollama_url))
        .json(&serde_json::json!({
            "model": model,
            "prompt": "",
            "stream": false,
            "options": { "num_predict": 1 },
            "keep_alive": "10m",
        }))
        .send()
        .await;

    let elapsed = start.elapsed().as_millis() as u64;

    match result {
        Ok(resp) if resp.status().is_success() => {
            info!(model = %model, elapsed_ms = elapsed, "Model preloaded");
            Json(serde_json::json!({
                "status": "loaded",
                "model": model,
                "elapsed_ms": elapsed,
            }))
        }
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            warn!(model = %model, status = %status, "Preload failed");
            Json(serde_json::json!({
                "status": "error",
                "error": format!("Ollama {}: {}", status, &body[..body.len().min(200)]),
            }))
        }
        Err(e) => {
            warn!(model = %model, error = %e, "Preload failed");
            Json(serde_json::json!({
                "status": "error",
                "error": e.to_string(),
            }))
        }
    }
}

/// POST /api/webhook: trigger the agent via HTTP (for external integrations).
/// Body: {"prompt": "...", "model": "optional-model-override"}
/// Returns: {"response": "...", "session_id": "..."}
pub(crate) async fn api_webhook(
    State(state): State<Arc<AppState>>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let prompt = body["prompt"].as_str().ok_or(StatusCode::BAD_REQUEST)?;
    let prompt_for_agent = inject_no_think(prompt, body["no_think"].as_bool().unwrap_or(false));
    let model_override = body["model"].as_str().map(|s| s.to_string());

    // Use current dynamic default model, not initial config
    let current_model = get_llm_default(&state).await;
    let sessions_dir = std::path::Path::new("sessions");
    let session_id = uuid::Uuid::new_v4();
    let mut session = Session::new_with_id(session_id, &current_model, sessions_dir);

    let mut config = state.essaim_config.read().await.clone();
    // Explicit per-request model wins; otherwise the "web" channel override (Settings > Channels),
    // which falls back to the global active model when unset.
    match model_override {
        Some(m) => config.model = m,
        None => {
            config.model = current_model;
            apply_channel_model(&state, "web", &mut config).await;
        }
    }

    let (tx, mut rx) = broadcast::channel::<ChatEvent>(256);

    // The REST chat route, used by clients that do not hold a WebSocket open.
    let _garde = ouvrir_travail(&state, "laruche", "chat", &config, Some("web".to_string()));
    let result = boucle_react_memoire(
        &prompt_for_agent,
        &mut session,
        &state.essaim_registry,
        &config,
        &tx,
        state.memoire.clone(),
    )
    .await;

    // Collect events for the response
    drop(tx);
    let mut tools_used: Vec<serde_json::Value> = Vec::new();
    let mut plan_items: Vec<serde_json::Value> = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            ChatEvent::ToolCall { name, args, .. } => {
                tools_used.push(serde_json::json!({"name": name, "args": args}));
            }
            ChatEvent::ToolResult {
                name,
                success,
                elapsed_ms,
                ..
            } => {
                if let Some(last) = tools_used.last_mut() {
                    if last["name"].as_str() == Some(&name) {
                        last["success"] = serde_json::json!(success);
                        last["elapsed_ms"] = serde_json::json!(elapsed_ms);
                    }
                }
            }
            ChatEvent::Plan { items } => {
                plan_items = items
                    .iter()
                    .map(|i| serde_json::json!({"task": i.task, "status": i.status}))
                    .collect();
            }
            _ => {}
        }
    }

    // Save session
    session.auto_title();
    let _ = session.sauvegarder();
    // Sync to peers
    let sync_state = state.clone();
    let sync_session = session.clone();
    tokio::spawn(async move {
        sync::push_session_to_peers(&sync_session, &sync_state).await;
    });
    state
        .essaim_sessions
        .write()
        .await
        .insert(session_id, session);

    match result {
        Ok(response) => Ok(Json(serde_json::json!({
            "response": response,
            "session_id": session_id.to_string(),
            "tools_used": tools_used,
            "plan": plan_items,
        }))),
        Err(e) => Ok(Json(serde_json::json!({
            "error": e.to_string(),
            "session_id": session_id.to_string(),
        }))),
    }
}

