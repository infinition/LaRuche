//! Settings → Local models: the GGUF files LaRuche can run, from the node's
//! side. Reads and writes go through `laruche_local::DossierModeles`; this
//! file adds what only the node knows (which file the engines use, the
//! embedding setting) and the admin gate.

use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use laruche_local::{EtatFichier, Role};
use std::sync::Arc;

type Reponse = Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)>;

fn erreur(code: StatusCode, m: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    (code, Json(serde_json::json!({ "error": m.to_string() })))
}

/// Which catalog entries the engines and the memory setting point at.
async fn usages(state: &Arc<AppState>) -> serde_json::Value {
    let emb_cfg = crate::embeddings_config::effective_de(state).await.0;
    let emb_chemin = if emb_cfg.est_local() { Some(std::path::PathBuf::from(emb_cfg.model.trim())) } else { None };
    let chat_cfg = state.moteur_local.config(Role::Chat).await;
    let emb_moteur = state.moteur_local.config(Role::Embeddings).await;
    serde_json::json!({
        "embeddings_reglage": emb_chemin,
        "embeddings_moteur": emb_moteur.map(|c| c.modele),
        "chat_moteur": chat_cfg.as_ref().map(|c| c.modele.clone()),
        "chat_projecteur": chat_cfg.and_then(|c| c.mmproj),
        "etat_chat": state.moteur_local.etat(Role::Chat),
        "etat_embeddings": state.moteur_local.etat(Role::Embeddings),
    })
}

/// GET /api/local/modeles
pub(crate) async fn api_liste(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let d = state.modeles_locaux.clone();
    let liste = tokio::task::spawn_blocking(move || {
        let l = d.scanner();
        (l, d.taille_totale(), d.espace_libre())
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({
        "dossier": state.modeles_locaux.racine(),
        "modeles": liste.0,
        "taille_totale": liste.1,
        "espace_libre": liste.2,
        "usages": usages(&state).await,
        "moteur_present": state.moteur_local.binaire().is_some(),
    }))
}

/// POST /api/local/modeles/importer {chemin, copier}
pub(crate) async fn api_importer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let chemin = corps["chemin"].as_str().unwrap_or("").trim().to_string();
    let copier = corps["copier"].as_bool().unwrap_or(true);
    if chemin.is_empty() {
        return Err(erreur(StatusCode::BAD_REQUEST, "path required"));
    }
    let d = state.modeles_locaux.clone();
    let r = tokio::task::spawn_blocking(move || d.importer(std::path::Path::new(&chemin), copier))
        .await
        .map_err(|e| erreur(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    match r {
        Ok(m) => Ok(Json(serde_json::json!({ "ok": true, "modele": m }))),
        Err(e) => Err(erreur(StatusCode::BAD_REQUEST, e)),
    }
}

/// POST /api/local/modeles/:id/supprimer {forcer}
pub(crate) async fn api_supprimer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let forcer = corps["forcer"].as_bool().unwrap_or(false);
    let m = state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    // A loaded model is unloaded first, so the engine never holds a deleted
    // file (its memory map would keep the bytes alive and the state would lie).
    for role in [Role::Chat, Role::Embeddings] {
        if let Some(c) = state.moteur_local.config(role).await {
            if c.modele == m.chemin || c.mmproj.as_deref() == Some(m.chemin.as_path()) {
                state.moteur_local.arreter_manuellement(role).await;
            }
        }
    }
    // The memory setting pointing at it is cleared: keyword search until
    // another model is chosen (the texts and the vectors already computed stay).
    let emb_cfg = crate::embeddings_config::effective_de(&state).await.0;
    if emb_cfg.est_local() && std::path::Path::new(emb_cfg.model.trim()) == m.chemin {
        let _ = crate::embeddings_config::appliquer(
            &state,
            crate::embeddings_config::CorpsConfig { mode: "aucun".into(), url: String::new(), model: String::new() },
        )
        .await;
    }
    let d = state.modeles_locaux.clone();
    let r = tokio::task::spawn_blocking(move || d.supprimer(&id, forcer))
        .await
        .map_err(|e| erreur(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    match r {
        Ok(m) => Ok(Json(serde_json::json!({ "ok": true, "modele": m }))),
        Err(e) => Err(erreur(StatusCode::CONFLICT, e)),
    }
}

/// POST /api/local/modeles/:id/projecteur {projecteur: id | null}
pub(crate) async fn api_projecteur(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let proj = corps["projecteur"].as_str().map(|s| s.to_string());
    state
        .modeles_locaux
        .associer_projecteur(&id, proj.as_deref())
        .map_err(|e| erreur(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!({ "ok": true, "modele": state.modeles_locaux.par_id(&id) })))
}

/// POST /api/local/modeles/:id/role {role: "chat"|"embeddings"|null}
pub(crate) async fn api_role(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let role = corps["role"].as_str().map(|s| s.to_string());
    if let Some(r) = &role {
        if r != "chat" && r != "embeddings" {
            return Err(erreur(StatusCode::BAD_REQUEST, "role must be chat or embeddings"));
        }
    }
    state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    state.modeles_locaux.modifier_notes(&id, |n| n.role_force = role);
    let d = state.modeles_locaux.clone();
    let _ = tokio::task::spawn_blocking(move || d.scanner()).await;
    Ok(Json(serde_json::json!({ "ok": true, "modele": state.modeles_locaux.par_id(&id) })))
}

/// POST /api/local/modeles/:id/utiliser-embeddings - the memory embeds with
/// this file on the shipped engine (same path as the settings card).
pub(crate) async fn api_utiliser_embeddings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let m = state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    if m.etat != EtatFichier::Disponible {
        return Err(erreur(StatusCode::CONFLICT, "model file is not ready"));
    }
    let corps = crate::embeddings_config::CorpsConfig {
        mode: crate::embeddings_config::MODE_LOCAL.into(),
        url: String::new(),
        model: m.chemin.to_string_lossy().into_owned(),
    };
    crate::embeddings_config::appliquer(&state, corps).await.map(Json)
}

/// POST /api/local/modeles/ouvrir-dossier - reveals the folder in the desktop
/// file manager. Only meaningful on the machine running the node.
pub(crate) async fn api_ouvrir_dossier(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let dossier = state.modeles_locaux.racine().to_path_buf();
    let _ = std::fs::create_dir_all(&dossier);
    let ok = open::that_detached(&dossier).is_ok();
    Ok(Json(serde_json::json!({ "ok": ok, "dossier": dossier })))
}

// ── Downloads ────────────────────────────────────────────────────────

/// GET /api/local/telechargements - the queue, plus the curated catalog.
pub(crate) async fn api_telechargements(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "taches": state.telechargements.liste(),
        "catalogue": laruche_local::catalogue::CATALOGUE,
    }))
}

/// POST /api/local/telechargements/catalogue {cle} - fetch a catalog entry
/// (and its projector when it has one): size and sha256 come from the
/// Hugging Face API and are verified after the download.
pub(crate) async fn api_telecharger_catalogue(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let cle = corps["cle"].as_str().unwrap_or("");
    let e = laruche_local::catalogue::par_cle(cle).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown catalog entry"))?;
    let variante = e
        .variante(corps["quant"].as_str())
        .ok_or_else(|| erreur(StatusCode::BAD_REQUEST, "unknown quantization for this entry"))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| erreur(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let mut ids = Vec::new();
    let faits = laruche_local::catalogue::faits_hf(&client, e.depot, variante.fichier)
        .await
        .map_err(|e| erreur(StatusCode::BAD_GATEWAY, format!("Hugging Face API: {e}")))?;
    let principal = laruche_local::Reprise {
        url: laruche_local::catalogue::url_hf(e.depot, variante.fichier),
        nom: variante.fichier.to_string(),
        taille_attendue: Some(faits.taille).filter(|t| *t > 0),
        sha256_attendu: faits.sha256,
        etag: None,
        last_modified: None,
        source_catalogue: Some(e.cle.to_string()),
        libelle: Some(format!("{} ({})", e.nom, variante.quant)),
        projecteur_de: None,
    };
    let id_principal = state.telechargements.ajouter(principal).map_err(|e| erreur(StatusCode::CONFLICT, e))?;
    ids.push(id_principal.clone());
    if let Some(mm) = e.mmproj {
        let faits = laruche_local::catalogue::faits_hf(&client, e.depot, mm)
            .await
            .map_err(|e| erreur(StatusCode::BAD_GATEWAY, format!("Hugging Face API: {e}")))?;
        let proj = laruche_local::Reprise {
            url: laruche_local::catalogue::url_hf(e.depot, mm),
            nom: mm.to_string(),
            taille_attendue: Some(faits.taille).filter(|t| *t > 0),
            sha256_attendu: faits.sha256,
            etag: None,
            last_modified: None,
            source_catalogue: Some(e.cle.to_string()),
            libelle: Some(format!("{} (projecteur)", e.nom)),
            projecteur_de: Some(id_principal),
        };
        match state.telechargements.ajouter(proj) {
            Ok(id) => ids.push(id),
            Err(e) => tracing::warn!(erreur = %e, "projector download not queued"),
        }
    }
    Ok(Json(serde_json::json!({ "ok": true, "ids": ids })))
}

/// POST /api/local/telechargements/url {url, nom?, sha256?} - a file by
/// address. Validated as a GGUF; authenticated only if a sha256 is given.
pub(crate) async fn api_telecharger_url(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let url = corps["url"].as_str().unwrap_or("").trim().to_string();
    let u = laruche_local::telechargements::valider_url(&url).map_err(|e| erreur(StatusCode::BAD_REQUEST, e))?;
    let nom = corps["nom"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| laruche_local::telechargements::nom_depuis_url(&u))
        .ok_or_else(|| erreur(StatusCode::BAD_REQUEST, "cannot derive a .gguf file name from this url; give one"))?;
    if !laruche_local::modeles::nom_valide(&nom) {
        return Err(erreur(StatusCode::BAD_REQUEST, "invalid file name (must end with .gguf, no path)"));
    }
    let sha256 = match corps["sha256"].as_str().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
        None => None,
        Some(s) if s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()) => Some(s),
        // Never silently downgrade to "not authenticated": say the checksum is malformed.
        Some(_) => return Err(erreur(StatusCode::BAD_REQUEST, "sha256 must be 64 hexadecimal characters")),
    };
    let r = laruche_local::Reprise {
        url,
        nom,
        taille_attendue: None,
        sha256_attendu: sha256,
        etag: None,
        last_modified: None,
        source_catalogue: None,
        libelle: None,
        projecteur_de: None,
    };
    let id = state.telechargements.ajouter(r).map_err(|e| erreur(StatusCode::CONFLICT, e))?;
    Ok(Json(serde_json::json!({ "ok": true, "id": id })))
}

/// POST /api/local/telechargements/:id/(annuler|reprendre|supprimer)
pub(crate) async fn api_telechargement_action(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let r = match action.as_str() {
        "annuler" => state.telechargements.annuler(&id),
        "reprendre" => state.telechargements.reprendre(&id),
        "supprimer" => state.telechargements.supprimer(&id),
        _ => return Err(erreur(StatusCode::NOT_FOUND, "unknown action")),
    };
    r.map_err(|e| erreur(StatusCode::CONFLICT, e))?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// POST /api/local/modeles/:id/retelecharger - the catalog remembers where
/// a file came from: fetch it again (after a deletion, or a damaged file).
pub(crate) async fn api_retelecharger(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let m = state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    let url = m.notes.source_url.clone().ok_or_else(|| erreur(StatusCode::CONFLICT, "no known source for this file"))?;
    if m.chemin.exists() && !m.externe {
        // A fresh copy replaces the file: remove it first so the name is free.
        state.modeles_locaux.supprimer(&id, true).map_err(|e| erreur(StatusCode::CONFLICT, e))?;
    }
    let r = laruche_local::Reprise {
        url,
        nom: m.fichier.clone(),
        taille_attendue: None,
        sha256_attendu: m.notes.checksum.as_deref().and_then(|c| c.strip_prefix("sha256:")).map(|s| s.to_string()),
        etag: None,
        last_modified: None,
        source_catalogue: None,
        libelle: m.notes.libelle.clone(),
        projecteur_de: None,
    };
    let tid = state.telechargements.ajouter(r).map_err(|e| erreur(StatusCode::CONFLICT, e))?;
    Ok(Json(serde_json::json!({ "ok": true, "id": tid })))
}

/// Relays queue changes to the event bus (coalesced to one per second).
pub(crate) fn spawn_evenements_telechargements(state: &Arc<AppState>) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut rx = state.telechargements.abonner();
        loop {
            if rx.changed().await.is_err() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
            let liste = rx.borrow_and_update().clone();
            let _ = state.events.write().await.emit(
                laruche_events::EventKind::SystemStatus,
                "telechargements",
                serde_json::json!({ "status": "telechargements", "taches": liste }),
            );
        }
    });
}

// ── Per-model engine settings ────────────────────────────────────────

/// GET /api/local/modeles/:id/reglages - the saved settings, the defaults
/// LaRuche would use without them, the resulting command line, a conservative
/// memory estimate, and the machine's RAM/threads for the hints.
pub(crate) async fn api_reglages_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Reponse {
    let m = state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    let reglages = crate::reglages_moteur::pour(state.moteur_local.foyer(), &id);
    let (defaut, effectif) = configs_pour(&state, &m).await;
    let args = laruche_local::moteur::construire_args(&effectif, 0).unwrap_or_default();
    let charge = state.moteur_local.config(Role::Chat).await.map(|c| c.modele == m.chemin).unwrap_or(false)
        || state.moteur_local.config(Role::Embeddings).await.map(|c| c.modele == m.chemin).unwrap_or(false);
    let ram = {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        sys.total_memory()
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    Ok(Json(serde_json::json!({
        "id": id,
        "role": m.role,
        "reglages": reglages,
        "defaut": defaut,
        "effectif": effectif,
        "ligne_de_commande": args,
        "estimation": estimer_memoire(&m, &effectif),
        "machine": { "ram": ram, "threads": threads, "acceleration": state.moteur_local.binaire().map(|b| b.acceleration).unwrap_or(false) },
        "charge": charge,
        "contexte_modele": m.meta.as_ref().and_then(|x| x.contexte),
    })))
}

async fn configs_pour(state: &Arc<AppState>, m: &laruche_local::Modele) -> (laruche_local::ConfigMoteur, laruche_local::ConfigMoteur) {
    if m.role == laruche_local::RoleProbable::Embeddings {
        let cfg = crate::embeddings_config::EmbeddingsConfig {
            mode: crate::embeddings_config::MODE_LOCAL.into(),
            url: String::new(),
            model: m.chemin.to_string_lossy().into_owned(),
            dims: None,
            empreinte: None,
            calibration: None,
            variante: None,
        };
        let defaut = crate::embeddings_config::config_moteur_embeddings(&cfg).unwrap();
        let effectif = crate::embeddings_config::config_moteur_embeddings_de(state.moteur_local.foyer(), &cfg).unwrap();
        (defaut, effectif)
    } else {
        let effectif = crate::moteur_local_api::config_chat_pour(state, m);
        let mut defaut = effectif.clone();
        // The default is the effective one without the saved overrides.
        let ctx_modele = m.meta.as_ref().and_then(|x| x.contexte).unwrap_or(32768) as u32;
        defaut.ctx = ctx_modele.min(crate::moteur_local_api::CTX_CHAT_DEFAUT);
        defaut.ngl = "auto".into();
        defaut.threads = None;
        defaut.batch = None;
        defaut.ubatch = None;
        defaut.parallel = Some(2);
        defaut.kv_unified = true;
        defaut.flash_attn = None;
        defaut.cache_type_k = None;
        defaut.cache_type_v = None;
        defaut.args_experts = Vec::new();
        (defaut, effectif)
    }
}

/// A conservative estimate: the weights (file size) plus a KV cache sized
/// from the header (layers × 2 × dimension × context × 2 bytes, halved for a
/// q8 cache), plus a fixed margin. Presented as an estimate, never as a
/// guarantee: MoE models and grouped-query attention make it pessimistic.
fn estimer_memoire(m: &laruche_local::Modele, cfg: &laruche_local::ConfigMoteur) -> serde_json::Value {
    let poids = m.taille;
    let meta = m.meta.clone().unwrap_or_default();
    let couches = meta.couches.unwrap_or(32);
    let dim = meta.dimension.unwrap_or(4096);
    // Grouped-query attention: the cache holds kv heads, not all heads.
    let dim = match (meta.tetes, meta.tetes_kv) {
        (Some(t), Some(kv)) if t > 0 && kv > 0 && kv < t => dim * kv / t,
        _ => dim,
    };
    let ctx = if cfg.ctx > 0 { cfg.ctx as u64 } else { meta.contexte.unwrap_or(8192) };
    let par_slot = cfg.parallel.unwrap_or(1).max(1) as u64;
    let octets_kv = match cfg.cache_type_k.as_deref() {
        Some("q8_0") | Some("q4_0") => 1,
        _ => 2,
    };
    let kv = couches * 2 * dim * ctx * octets_kv * par_slot;
    let marge = 512u64 * 1024 * 1024;
    serde_json::json!({
        "poids": poids,
        "cache_kv": kv,
        "marge": marge,
        "total": poids + kv + marge,
        "contexte": ctx,
        "note": "estimation",
    })
}

/// POST /api/local/modeles/:id/reglages - saves (a null field = default). The
/// engine holding this model is restarted with the new settings, unless a
/// generation is running: then the caller is told and nothing restarts.
pub(crate) async fn api_reglages_set(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(corps): Json<serde_json::Value>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let m = state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    let mut r: crate::reglages_moteur::ReglagesModele =
        serde_json::from_value(corps["reglages"].clone()).map_err(|e| erreur(StatusCode::BAD_REQUEST, e))?;
    // Validation: bounded numbers, known enumerations, reserved options refused.
    if let Some(c) = r.ctx {
        if !(0..=1_048_576).contains(&c) {
            return Err(erreur(StatusCode::BAD_REQUEST, "ctx out of range"));
        }
    }
    if let Some(n) = &r.ngl {
        let ok = n == "auto" || n == "all" || n.parse::<u32>().map(|v| v <= 999).unwrap_or(false);
        if !ok {
            return Err(erreur(StatusCode::BAD_REQUEST, "ngl must be auto, all or a number"));
        }
    }
    for (nom, v) in [("threads", r.threads), ("batch", r.batch), ("ubatch", r.ubatch), ("parallel", r.parallel)] {
        if let Some(x) = v {
            if x == 0 || x > 65536 {
                return Err(erreur(StatusCode::BAD_REQUEST, format!("{nom} out of range")));
            }
        }
    }
    if let Some(f) = &r.flash_attn {
        if !["on", "off", "auto"].contains(&f.as_str()) {
            return Err(erreur(StatusCode::BAD_REQUEST, "flash_attn must be on, off or auto"));
        }
    }
    for (nom, v) in [("cache_type_k", &r.cache_type_k), ("cache_type_v", &r.cache_type_v)] {
        if let Some(t) = v {
            if !["f16", "bf16", "q8_0", "q4_0", "q4_1", "q5_0", "q5_1", "iq4_nl"].contains(&t.as_str()) {
                return Err(erreur(StatusCode::BAD_REQUEST, format!("{nom}: unknown cache type")));
            }
        }
    }
    if let Some(p) = &r.pooling {
        if !["none", "mean", "cls", "last", "rank"].contains(&p.as_str()) {
            return Err(erreur(StatusCode::BAD_REQUEST, "pooling: unknown value"));
        }
    }
    r.args_experts = r.args_experts.into_iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
    laruche_local::moteur::valider_args_experts(&r.args_experts).map_err(|e| erreur(StatusCode::BAD_REQUEST, e))?;
    let mut tous = crate::reglages_moteur::charger(state.moteur_local.foyer());
    if r == crate::reglages_moteur::ReglagesModele::default() {
        tous.remove(&id);
    } else {
        tous.insert(id.clone(), r);
    }
    crate::reglages_moteur::enregistrer(state.moteur_local.foyer(), &tous).map_err(|e| erreur(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    // Apply to a running engine holding this file.
    let mut redemarre = false;
    let mut differe = false;
    let mut reconstruction = false;
    for role in [Role::Chat, Role::Embeddings] {
        let Some(c) = state.moteur_local.config(role).await else { continue };
        if c.modele != m.chemin {
            continue;
        }
        if role == Role::Chat && !state.runs_actifs.read().await.is_empty() {
            // A generation is in flight: restarting now would cut it. The
            // settings are saved; the next start uses them.
            differe = true;
            continue;
        }
        let nouvelle = match role {
            Role::Chat => crate::moteur_local_api::config_chat_pour(&state, &m),
            Role::Embeddings => {
                // Re-applied through the embeddings setting itself: a pooling
                // change is a change of vector space, and only that path
                // knows to isolate the old vectors and rebuild.
                let cfg = crate::embeddings_config::effective_de(&state).await.0;
                if cfg.est_local() {
                    let corps = crate::embeddings_config::CorpsConfig {
                        mode: crate::embeddings_config::MODE_LOCAL.into(),
                        url: String::new(),
                        model: cfg.model.clone(),
                    };
                    if let Ok(r) = crate::embeddings_config::appliquer(&state, corps).await {
                        redemarre = true;
                        reconstruction = r["reconstruction"].as_bool().unwrap_or(false);
                    }
                }
                continue;
            }
        };
        if nouvelle != c {
            let _ = state.moteur_local.demarrer(role, nouvelle).await;
            redemarre = true;
        }
    }
    Ok(Json(serde_json::json!({ "ok": true, "redemarre": redemarre, "differe": differe, "reconstruction": reconstruction })))
}

// ── Vision projector verification ─────────────────────────────────────

/// POST /api/local/modeles/:id/verifier-projecteur - loads the chat model
/// WITH its linked projector in the engine and reads the outcome: the
/// engine either accepts the pair (the link is confirmed) or refuses it
/// (incompatible: the link is kept but marked unverified, the message shown).
pub(crate) async fn api_verifier_projecteur(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    let m = state.modeles_locaux.par_id(&id).ok_or_else(|| erreur(StatusCode::NOT_FOUND, "unknown model"))?;
    let Some(pid) = m.notes.projecteur.clone() else {
        return Err(erreur(StatusCode::CONFLICT, "no projector linked to this model"));
    };
    let cfg = crate::moteur_local_api::config_chat_pour(&state, &m);
    if cfg.mmproj.is_none() {
        return Err(erreur(StatusCode::CONFLICT, "the linked projector file is not available"));
    }
    if !state.runs_actifs.read().await.is_empty() {
        return Err(erreur(StatusCode::CONFLICT, "a generation is running; try again when it is done"));
    }
    // One real load with both files. llama-server logs the projector's
    // load; a mismatch (wrong architecture, wrong shapes) fails the start.
    let issue = state.moteur_local.demarrer(Role::Chat, cfg).await;
    let journal = state.moteur_local.journal(Role::Chat, 80);
    let mtmd_ok = journal.iter().any(|l| {
        let b = l.to_lowercase();
        b.contains("mtmd") && !(b.contains("error") || b.contains("fail"))
    });
    match issue {
        Ok(_) if mtmd_ok => {
            state.modeles_locaux.confirmer_projecteur(&id, true);
            Ok(Json(serde_json::json!({ "ok": true, "verifie": true, "projecteur": pid })))
        }
        Ok(_) => {
            // Loaded, but nothing in the log says the projector was taken
            // into account: keep it unverified rather than claim vision.
            state.modeles_locaux.confirmer_projecteur(&id, false);
            Ok(Json(serde_json::json!({ "ok": true, "verifie": false, "projecteur": pid, "message": "engine loaded but reported no multimodal projector" })))
        }
        Err(e) => {
            state.modeles_locaux.confirmer_projecteur(&id, false);
            Ok(Json(serde_json::json!({ "ok": false, "verifie": false, "cause": e.cause, "message": e.message })))
        }
    }
}

// ── First start: recommendations and the one-click embeddings ─────────

/// What the machine can carry, as far as it can be read: RAM, GPU memory
/// from the engine's device list (Metal reports the unified memory, CUDA and
/// Vulkan their VRAM), architecture. `prudence` is set when the GPU could not
/// be read: the recommendation then stays on the safe side and says so.
pub(crate) fn materiel(state: &AppState) -> serde_json::Value {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let ram = sys.total_memory();
    let ram_libre = sys.available_memory();
    let binaire = state.moteur_local.binaire();
    let mut vram: Option<u64> = None;
    let mut gpu: Option<String> = None;
    if let Some(b) = &binaire {
        for p in &b.peripheriques {
            // "MTL0: Apple M5 (18186 MiB, 18185 MiB free)" / "CUDA0: NVIDIA ... (24564 MiB, ...)"
            let nom = p.split(':').next().unwrap_or("").trim().to_uppercase();
            if nom.starts_with("CPU") || nom.starts_with("BLAS") {
                continue;
            }
            if let Some(i) = p.find('(') {
                let mio: u64 = p[i + 1..]
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                if mio > 0 {
                    vram = Some(vram.unwrap_or(0).max(mio * 1024 * 1024));
                    gpu = Some(p.split('(').next().unwrap_or(p).trim().to_string());
                }
            }
        }
    }
    serde_json::json!({
        "ram": ram,
        "ram_libre": ram_libre,
        "vram": vram,
        "gpu": gpu,
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "acceleration": binaire.as_ref().map(|b| b.acceleration).unwrap_or(false),
        "moteur_present": binaire.is_some(),
        "prudence": vram.is_none(),
    })
}

/// GET /api/local/recommandations - the embedding model to suggest (always
/// the light one) and chat models the machine can plausibly run, as
/// ESTIMATES: a budget = usable memory (VRAM when the engine offloads, else
/// RAM) minus what the system keeps; a model fits when its file plus a
/// modest cache stays under it.
pub(crate) async fn api_recommandations(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let m = materiel(&state);
    let ram = m["ram"].as_u64().unwrap_or(0);
    let ram_libre = m["ram_libre"].as_u64().unwrap_or(ram);
    let vram = m["vram"].as_u64();
    let acceleration = m["acceleration"].as_bool().unwrap_or(false);
    // Budget in GiB for a model that would run alone: the machine's memory
    // less 4 GiB for the system and LaRuche, capped by a discrete GPU's
    // memory (unified memory is the same pool as the RAM). What is free RIGHT
    // NOW is reported beside it: macOS in particular keeps most memory as
    // cache, so "free" understates what a model would get.
    let gio = |o: u64| o as f64 / (1024.0 * 1024.0 * 1024.0);
    let mut budget = (gio(ram) - 4.0).max(0.0);
    if acceleration {
        if let Some(v) = vram {
            if v < ram {
                budget = budget.min(gio(v));
            }
        }
    }
    let libre_gio = gio(ram_libre);
    let presents: Vec<String> = state.modeles_locaux.liste().iter().map(|x| x.fichier.clone()).collect();
    let chat: Vec<serde_json::Value> = laruche_local::catalogue::CATALOGUE
        .iter()
        .filter(|e| e.role == "chat")
        .map(|e| {
            // Judged on the smallest quantization: the one the button picks.
            let plus_petite = e.variantes.first().map(|v| v.taille_mio_approx).unwrap_or(0);
            let mmproj_mio = if e.mmproj.is_some() { 900 } else { 0 };
            let besoin = (plus_petite + mmproj_mio) as f64 / 1024.0 + 2.0; // weights + cache/margin
            let tient = besoin <= budget;
            serde_json::json!({
                "cle": e.cle, "nom": e.nom, "taille_mio": plus_petite, "ram_gio_min": e.ram_gio_min,
                "capacites": e.capacites, "tient": tient, "besoin_gio": (besoin * 10.0).round() / 10.0,
                "present": e.fichiers().any(|f| presents.contains(&f.to_string())),
            })
        })
        .collect();
    let recommande = chat
        .iter()
        .filter(|c| c["tient"].as_bool().unwrap_or(false))
        .max_by_key(|c| c["taille_mio"].as_u64().unwrap_or(0))
        .map(|c| c["cle"].clone());
    let emb = laruche_local::catalogue::par_cle("nomic-embed-text-v1.5").unwrap();
    let emb_v = emb.variantes.first().unwrap();
    Json(serde_json::json!({
        "materiel": m,
        "budget_gio": (budget * 10.0).round() / 10.0,
        "libre_gio": (libre_gio * 10.0).round() / 10.0,
        "embeddings": {
            "cle": emb.cle, "nom": emb.nom, "taille_mio": emb_v.taille_mio_approx,
            "present": presents.contains(&emb_v.fichier.to_string()),
        },
        "chat": chat,
        "chat_recommande": recommande,
        "langue_note": true,
    }))
}

/// POST /api/local/activer-embeddings-recommande - the one-click path of the
/// first start: use the light embedding model with the built-in engine.
/// Already in the folder: applied at once. Otherwise downloaded (139 MiB,
/// sha256 from Hugging Face) and applied when the file is validated.
pub(crate) async fn api_activer_embeddings_recommande(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Reponse {
    crate::moteur_local_api::exiger_admin(&state, &headers).await?;
    if state.moteur_local.binaire().is_none() {
        return Err(erreur(StatusCode::CONFLICT, "no llama-server engine found on this machine"));
    }
    let e = laruche_local::catalogue::par_cle("nomic-embed-text-v1.5").unwrap();
    let variante = e.variantes.first().unwrap();
    let d = state.modeles_locaux.clone();
    let liste = tokio::task::spawn_blocking(move || d.scanner()).await.unwrap_or_default();
    if let Some(m) = liste.iter().find(|m| m.fichier == variante.fichier && m.etat == EtatFichier::Disponible) {
        let corps = crate::embeddings_config::CorpsConfig {
            mode: crate::embeddings_config::MODE_LOCAL.into(),
            url: String::new(),
            model: m.chemin.to_string_lossy().into_owned(),
        };
        let r = crate::embeddings_config::appliquer(&state, corps).await?;
        return Ok(Json(serde_json::json!({ "ok": true, "telechargement": false, "applique": r })));
    }
    // Queue, then apply once the file is published.
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().map_err(|e| erreur(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let faits = laruche_local::catalogue::faits_hf(&client, e.depot, variante.fichier)
        .await
        .map_err(|e| erreur(StatusCode::BAD_GATEWAY, format!("Hugging Face API: {e}")))?;
    let r = laruche_local::Reprise {
        url: laruche_local::catalogue::url_hf(e.depot, variante.fichier),
        nom: variante.fichier.to_string(),
        taille_attendue: Some(faits.taille).filter(|t| *t > 0),
        sha256_attendu: faits.sha256,
        etag: None,
        last_modified: None,
        source_catalogue: Some(e.cle.to_string()),
        libelle: Some(e.nom.to_string()),
        projecteur_de: None,
    };
    let chemin = state.modeles_locaux.racine().join(variante.fichier);
    let id = match state.telechargements.ajouter(r) {
        Ok(id) => id,
        // Already queued (a second click): follow that task instead.
        Err(e) if e.to_string().contains("already downloading") => state.modeles_locaux.identifiant(&chemin),
        Err(e) => return Err(erreur(StatusCode::CONFLICT, e)),
    };
    let id_suivi = id.clone();
    let st = state.clone();
    tokio::spawn(async move {
        let id = id_suivi;
        let mut rx = st.telechargements.abonner();
        loop {
            let fini = rx.borrow_and_update().iter().find(|t| t.id == id).map(|t| t.etat);
            match fini {
                Some(laruche_local::EtatTache::Termine) => break,
                Some(laruche_local::EtatTache::Erreur) | None => return,
                _ => {}
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
        let corps = crate::embeddings_config::CorpsConfig {
            mode: crate::embeddings_config::MODE_LOCAL.into(),
            url: String::new(),
            model: chemin.to_string_lossy().into_owned(),
        };
        match crate::embeddings_config::appliquer(&st, corps).await {
            Ok(_) => tracing::info!("first start: local embeddings activated after download"),
            Err((_, e)) => tracing::warn!(erreur = %e.0, "first start: could not apply the downloaded embedding model"),
        }
    });
    Ok(Json(serde_json::json!({ "ok": true, "telechargement": true, "id": id, "taille_mio": variante.taille_mio_approx })))
}
