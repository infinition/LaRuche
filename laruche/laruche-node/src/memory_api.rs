//! Memory endpoints (cognitive-map tree, stats, mutations, OKF and zip export, OKF import) - split out of main.rs.

use crate::*;
use axum::extract::State;
use axum::response::Json;
use axum::http::StatusCode;
use std::sync::Arc;

/// GET /api/memory/tree - lightweight cognitive-map snapshot for the SPA.
pub(crate) async fn api_memory_tree(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let health = state.memoire.health().await.unwrap_or(false);
    let dream = state
        .memoire
        .dream()
        .await
        .unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }));
    // Real tree from the backend (the Obsidian UI rebuilds the hierarchy on the
    // dotted ids). Fallback to the base roots if the backend does not list (sidecar).
    let mut nodes = state
        .memoire
        .list_nodes()
        .await
        .unwrap_or_else(|_| serde_json::json!([]));
    if nodes.as_array().map(|a| a.is_empty()).unwrap_or(true) {
        nodes = serde_json::json!([
            { "id": "people", "label": "People", "one_liner": "People and preferences" },
            { "id": "projects", "label": "Projects", "one_liner": "Active projects" },
            { "id": "decisions", "label": "Decisions", "one_liner": "Durable choices" },
            { "id": "capacities", "label": "Capacites", "one_liner": "Tools, Forged Tools, MCP, skills" },
            { "id": "missions", "label": "Missions", "one_liner": "Long-running research" },
            { "id": "sessions", "label": "Sessions", "one_liner": "Conversational context" },
            { "id": "knowledge", "label": "Knowledge", "one_liner": "Imported knowledge" }
        ]);
    }
    // Mark system-managed nodes (tools.*/system.*): the UI shows a 🔒 and
    // the agent cannot mutate them (`noeud_reserve` guard). The admin can edit them.
    if let Some(arr) = nodes.as_array_mut() {
        for n in arr.iter_mut() {
            if let Some(id) = n.get("id").and_then(|v| v.as_str()) {
                let prot = id == "capacities"
                    || id == "system"
                    || id == "tools"
                    || id.starts_with("capacities.")
                    || id.starts_with("system.")
                    || id.starts_with("tools.");
                n["protected"] = serde_json::json!(prot);
            }
        }
    }
    Json(serde_json::json!({
        "health": health,
        "nodes": nodes,
        "review": dream.get("suggestions").cloned().unwrap_or_else(|| serde_json::json!([])),
        "audit": dream
    }))
}

/// GET /api/memory/stats - counts (items/nodes/mutations) for the SPA.
pub(crate) async fn api_memory_stats(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(
        state
            .memoire
            .stats()
            .await
            .unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() })),
    )
}

/// GET /api/memory/embeddings[?sonder=1] - real state of the memory's vectors:
/// coverage counted in the base for the current model, and availability of the
/// embedding service, kept apart (a 100% vectorized memory with a stopped
/// server still cannot embed a new question). `sonder=1` makes one tiny real
/// call to the service when the last contact is old, so the Memory page shows
/// the truth when it opens without anyone polling the server in the background.
pub(crate) async fn api_memory_embeddings(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let Some(v) = &state.embeddings else {
        return Json(serde_json::json!({
            "supporte": false,
            "phase": "sans_embedder",
            "moteur": "inconnu",
        }));
    };
    let sonder = q.get("sonder").map(|s| s == "1" || s == "true").unwrap_or(false);
    if sonder {
        let etat = v.etat();
        let age = etat
            .moteur_verifie_ts
            .map(|t| chrono::Utc::now().timestamp() - t)
            .unwrap_or(i64::MAX);
        // A contact younger than a minute is fresh enough; only an idle service
        // (nothing pending, so the loop has not talked to it) gets probed.
        if etat.phase != laruche_memoire::Phase::SansEmbedder
            && etat.phase != laruche_memoire::Phase::EnCours
            && age > 60
        {
            let _ = v.verifier_moteur().await;
        }
    }
    let mut out = composer_etat_embeddings(&state, &v.etat()).await;
    out["erreurs"] = serde_json::json!(erreurs_embeddings(&state, 20));
    Json(out)
}

/// The vectorizer's state plus what only the node knows: which mode is in
/// force and, on the shipped engine, its phase (starting, loading the model,
/// stopped by the user...), which then overrides the service availability. The
/// API and the event relay both go through here, so the page never sees two
/// different truths.
pub(crate) async fn composer_etat_embeddings(state: &Arc<AppState>, etat: &laruche_memoire::EtatEmbeddings) -> serde_json::Value {
    let mut out = serde_json::to_value(etat).unwrap_or_default();
    out["supporte"] = serde_json::json!(true);
    let cfg = crate::embeddings_config::effective_de(state).await.0;
    if cfg.est_local() {
        let moteur = state.moteur_local.etat(laruche_local::Role::Embeddings);
        if moteur.phase != laruche_local::Phase::Pret {
            // The engine's phase is the truth here: a fresh "last contact" from
            // before a stop must not read as "search by meaning available".
            out["moteur"] = serde_json::json!("indisponible");
        }
        out["moteur_local"] = serde_json::to_value(moteur).unwrap_or_default();
        out["moteur_local_arret_manuel"] = serde_json::json!(state.moteur_local.est_arrete_manuellement(laruche_local::Role::Embeddings));
        // The chosen file is still being downloaded (first start, one click):
        // the page says so, with real bytes, instead of "engine failed".
        let nom = std::path::Path::new(cfg.model.trim())
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(t) = state.telechargements.liste().into_iter().find(|t| {
            t.nom == nom && matches!(t.etat, laruche_local::EtatTache::EnAttente | laruche_local::EtatTache::EnCours | laruche_local::EtatTache::Verification)
        }) {
            out["telechargement"] = serde_json::json!({ "recu": t.recu, "total": t.total, "etat": t.etat });
        }
    }
    out["mode"] = serde_json::json!(cfg.mode);
    out
}

fn erreurs_embeddings(state: &Arc<AppState>, limite: usize) -> Vec<serde_json::Value> {
    // Only the SQLite backend records per-item refusals; reached through the
    // vectorizer's backend rather than a downcast of the trait object.
    state
        .embeddings
        .as_ref()
        .map(|v| v.erreurs(limite))
        .unwrap_or_default()
}

/// POST /api/memory/embeddings/reprendre - the user's "retry / resume": clears
/// the items the model refused, closes the breaker, runs a pass now. Automatic
/// resumption after an outage does not need this; it is for a refusal that the
/// user thinks was transient, or to stop waiting for the scheduled retry.
pub(crate) async fn api_memory_embeddings_reprendre(
    State(state): State<Arc<AppState>>,
) -> Json<serde_json::Value> {
    let Some(v) = &state.embeddings else {
        return Json(serde_json::json!({ "ok": false, "error": "embeddings unsupported by this backend" }));
    };
    v.reprendre();
    let moteur = v.verifier_moteur().await;
    Json(serde_json::json!({ "ok": true, "moteur": moteur }))
}

/// GET /api/memory/mutations?limit=50 - audit log of recent memory mutations.
pub(crate) async fn api_memory_mutations(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let limit = q.get("limit").and_then(|s| s.parse::<u8>().ok());
    Json(
        state
            .memoire
            .mutations(limit)
            .await
            .unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() })),
    )
}

/// GET /api/memory/export_okf?dir=okf-export&node=<id> - exports an OKF bundle into a server
/// folder. Optional `node` = exports only that node + its subtree (otherwise the whole map).
pub(crate) async fn api_memory_export_okf(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let dir = q
        .get("dir")
        .cloned()
        .unwrap_or_else(|| "okf-export".to_string());
    let node = q.get("node").map(|s| s.as_str()).filter(|s| !s.is_empty());
    match state
        .memoire
        .export_okf(std::path::Path::new(&dir), node)
        .await
    {
        Ok(n) => Json(serde_json::json!({ "ok": true, "files": n, "dir": dir })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    }
}

/// Recursively zips a folder's content into an in-memory buffer (entries relative to `base`).
fn zip_dir_to_bytes(base: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Cursor, Write};
    let mut buf = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(Cursor::new(&mut buf));
        let opts: zip::write::FileOptions<()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let mut stack = vec![base.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d)? {
                let path = entry?.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Ok(rel) = path.strip_prefix(base) {
                    let name = rel.to_string_lossy().replace('\\', "/");
                    zw.start_file(name, opts)
                        .map_err(std::io::Error::other)?;
                    zw.write_all(&std::fs::read(&path)?)?;
                }
            }
        }
        zw.finish()
            .map_err(std::io::Error::other)?;
    }
    Ok(buf)
}

/// GET /api/memory/export.zip?node=<id> - exports the OKF bundle and returns it as a
/// DOWNLOADABLE .zip (Content-Disposition), without writing anything durable on the project side.
/// Optional `node` = current node + subtree; otherwise the whole memory.
pub(crate) async fn api_memory_export_zip(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<axum::response::Response, StatusCode> {
    use axum::response::IntoResponse;
    let node = q.get("node").map(|s| s.as_str()).filter(|s| !s.is_empty());
    // Isolated temporary folder (cleaned up after reading).
    let tmp = std::env::temp_dir().join(format!("laruche-okf-{}", Uuid::new_v4()));
    let result = state
        .memoire
        .export_okf(&tmp, node)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
    let bytes =
        result.and_then(|_| zip_dir_to_bytes(&tmp).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR));
    let _ = std::fs::remove_dir_all(&tmp); // best-effort cleanup
    let bytes = bytes?;
    let fname = match node {
        Some(n) => format!("okf-{}.zip", n.replace('.', "_")),
        None => "okf-memoire.zip".to_string(),
    };
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/zip".to_string(),
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{fname}\""),
            ),
        ],
        bytes,
    )
        .into_response())
}

/// POST /api/memory/import_okf?dir=okf-export - imports an OKF bundle.
pub(crate) async fn api_memory_import_okf(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let dir = q
        .get("dir")
        .cloned()
        .unwrap_or_else(|| "okf-export".to_string());
    match state.memoire.import_okf(std::path::Path::new(&dir)).await {
        Ok(n) => Json(serde_json::json!({ "ok": true, "imported": n, "dir": dir })),
        Err(e) => Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    }
}
