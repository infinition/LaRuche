//! The shipped llama.cpp engine seen from the node: the embedder that rides
//! on it, its automatic start, and the API the settings read.

use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use laruche_local::{ConfigMoteur, Gestionnaire, Phase, Role};
use laruche_memoire::{Calibration, Embedder, HttpEmbedder, SanteEmbedder};
use std::sync::{Arc, RwLock};

/// An embedder that follows the managed engine: whatever port the engine
/// comes up on, calls go there; while it is down, calls fail as unavailable
/// (the vectorizer waits, the chat falls back to keyword recall) and the
/// engine is asked to start.
pub(crate) struct EmbedderLocal {
    moteurs: Arc<Gestionnaire>,
    config: ConfigMoteur,
    identite: String,
    modele: String,
    calibration: Calibration,
    interne: RwLock<Option<(String, Arc<HttpEmbedder>)>>,
}

impl EmbedderLocal {
    pub fn nouveau(
        moteurs: Arc<Gestionnaire>,
        config: ConfigMoteur,
        identite: String,
        modele: String,
        calibration: Calibration,
    ) -> Self {
        Self {
            moteurs,
            config,
            identite,
            modele,
            calibration,
            interne: RwLock::new(None),
        }
    }

    fn client_pour(&self, url: &str) -> Arc<HttpEmbedder> {
        {
            let g = self.interne.read().unwrap();
            if let Some((u, e)) = g.as_ref() {
                if u == url {
                    return e.clone();
                }
            }
        }
        let e = Arc::new(
            HttpEmbedder::new(url, &self.config.alias)
                .with_identite(self.identite.clone())
                .with_calibration(self.calibration),
        );
        *self.interne.write().unwrap() = Some((url.to_string(), e.clone()));
        e
    }

}

#[async_trait::async_trait]
impl Embedder for EmbedderLocal {
    fn identite(&self) -> String {
        self.identite.clone()
    }
    fn modele(&self) -> Option<String> {
        Some(self.modele.clone())
    }
    fn calibration(&self) -> Calibration {
        self.calibration
    }
    fn sante(&self) -> SanteEmbedder {
        let etat = self.moteurs.etat(Role::Embeddings);
        let mut s = self
            .interne
            .read()
            .unwrap()
            .as_ref()
            .map(|(_, e)| e.sante())
            .unwrap_or_default();
        if etat.phase != Phase::Pret {
            s.pret = Some(false);
            s.derniere_erreur = etat.message.clone().or(s.derniere_erreur);
        }
        s
    }
    fn reinitialiser_disjoncteur(&self) {
        if let Some((_, e)) = self.interne.read().unwrap().as_ref() {
            e.reinitialiser_disjoncteur();
        }
    }
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let etat = self.moteurs.etat(Role::Embeddings);
        let url = match etat.url() {
            Some(u) => u,
            None => {
                // Not ready: ask for a start (no-op if one is in progress) but
                // do not block a memory write on a model load: report
                // unavailable, the vectorizer retries on its schedule.
                let manuel = self.moteurs.est_arrete_manuellement(Role::Embeddings);
                if !manuel && matches!(etat.phase, Phase::Arrete | Phase::Erreur) {
                    let m = self.moteurs.clone();
                    let cfg = self.config.clone();
                    tokio::spawn(async move {
                        let _ = m.demarrer(Role::Embeddings, cfg).await;
                    });
                }
                let quoi = match etat.phase {
                    _ if manuel => "local engine stopped by the user".to_string(),
                    Phase::Demarrage => "local engine starting".to_string(),
                    Phase::Chargement => "local engine loading the model".to_string(),
                    Phase::Erreur => format!(
                        "local engine failed: {}",
                        etat.message.clone().unwrap_or_default()
                    ),
                    _ => "local engine not running".to_string(),
                };
                return Err(anyhow::Error::new(laruche_memoire::EmbedErreur::Indisponible(quoi)));
            }
        };
        self.client_pour(&url).embed(text).await
    }
}

/// Boot: when the memory's embedder is the local engine, start it now rather
/// than at the first write, and wake the vectorizer when it is up.
pub(crate) fn spawn_demarrage_embeddings(state: &Arc<AppState>) {
    if state.embeddings.is_none() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let cfg = crate::embeddings_config::effective_de(&state).await.0;
        let Some(cfg_moteur) = crate::embeddings_config::config_moteur_embeddings_de(state.moteur_local.foyer(), &cfg) else { return };
        match state.moteur_local.demarrer(Role::Embeddings, cfg_moteur).await {
            Ok(url) => tracing::info!(url, "local embeddings engine up"),
            Err(e) => tracing::warn!(erreur = %e, "local embeddings engine did not start"),
        }
        if let Some(v) = &state.embeddings {
            v.reprendre();
        }
    });
}

/// Loads the chat engine ahead of the first message when the active model is a
/// local one: at startup and when the user picks a local model. Loading a 9B
/// model takes a few seconds on Apple silicon, and the first message used to
/// pay them on top of reading the prompt. Best effort: a failure here is the
/// same failure the first message would report, with the same message.
pub(crate) fn spawn_prechargement_chat(state: &Arc<AppState>) {
    let state = state.clone();
    tokio::spawn(async move {
        let actif = state.profiles.read().await.active_model.clone();
        if actif.profile_id != PROFIL_LOCAL_ID {
            return;
        }
        let Some(m) = trouver_modele_chat(&state, &actif.model) else { return };
        // `demarrer` is a no-op when the same configuration is already up.
        let cfg = config_chat_pour(&state, &m);
        match state.moteur_local.demarrer(Role::Chat, cfg).await {
            Ok(url) => tracing::info!(url, modele = %actif.model, "local chat engine preloaded"),
            Err(e) => tracing::warn!(erreur = %e, "local chat engine did not preload"),
        }
    });
}

/// Optional idle unload of the chat engine: checked every minute, the engine
/// is stopped (not manually: the next request restarts it) when nothing has
/// happened for the configured number of minutes and no run is in flight.
/// The embeddings engine is never unloaded this way: the memory writes at
/// any time and its model is small.
pub(crate) fn spawn_dechargement_inactif(state: &Arc<AppState>) {
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let minutes = *state.moteur_chat_inactif_min.read().await;
            if minutes == 0 {
                continue;
            }
            if state.moteur_local.etat(Role::Chat).phase != Phase::Pret {
                continue;
            }
            if !state.runs_actifs.read().await.is_empty() {
                continue;
            }
            let Some(inactif) = state.moteur_local.inactif_depuis(Role::Chat) else { continue };
            if inactif >= std::time::Duration::from_secs(minutes as u64 * 60) {
                tracing::info!(minutes, "local chat engine unloaded after inactivity");
                state.moteur_local.arreter(Role::Chat).await;
            }
        }
    });
}

/// GET/POST /api/local/moteur/reglages - the engine-wide options.
pub(crate) async fn api_reglages_get(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "inactif_min": *state.moteur_chat_inactif_min.read().await }))
}

pub(crate) async fn api_reglages_set(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    let m = corps["inactif_min"].as_u64().unwrap_or(0).min(24 * 60) as u32;
    *state.moteur_chat_inactif_min.write().await = m;
    crate::state::save_persistent_state(&state).await;
    Ok(Json(serde_json::json!({ "ok": true, "inactif_min": m })))
}

/// Relays engine phases to the event bus (`SystemStatus`, actor `moteur_local`).
pub(crate) fn spawn_evenements_moteur(state: &Arc<AppState>) {
    for role in [Role::Chat, Role::Embeddings] {
        let state = state.clone();
        tokio::spawn(async move {
            let mut rx = state.moteur_local.abonner(role);
            loop {
                if rx.changed().await.is_err() {
                    return;
                }
                let etat = rx.borrow_and_update().clone();
                let mut payload = serde_json::to_value(&etat).unwrap_or_default();
                payload["status"] = serde_json::json!("moteur_local");
                let _ = state.events.write().await.emit(
                    laruche_events::EventKind::SystemStatus,
                    "moteur_local",
                    payload,
                );
                if role == Role::Embeddings {
                    // The memory's composed state changed with the engine's
                    // phase: publish it as such, so the Memory page follows
                    // without a fetch.
                    if let Some(v) = &state.embeddings {
                        let mut composed = crate::memory_api::composer_etat_embeddings(&state, &v.etat()).await;
                        composed["status"] = serde_json::json!("embeddings");
                        let _ = state.events.write().await.emit(
                            laruche_events::EventKind::SystemStatus,
                            "embeddings",
                            composed,
                        );
                    }
                }
            }
        });
    }
}

fn resume_binaire(b: &Option<laruche_local::Binaire>) -> serde_json::Value {
    match b {
        Some(b) => serde_json::json!({
            "present": true,
            "chemin": b.chemin,
            "provenance": b.provenance,
            "version": b.version,
            "build": b.build,
            "cible": b.cible,
            "peripheriques": b.peripheriques,
            "acceleration": b.acceleration,
            "version_epinglee": laruche_local::VERSION_EPINGLEE,
        }),
        None => serde_json::json!({
            "present": false,
            "version_epinglee": laruche_local::VERSION_EPINGLEE,
            "candidats": laruche_local::binaire::candidats(std::path::Path::new("."))
                .into_iter()
                .map(|(p, prov)| serde_json::json!({ "chemin": p, "provenance": prov }))
                .collect::<Vec<_>>(),
        }),
    }
}

/// GET /api/local/moteur - the engine binary and both roles' states.
pub(crate) async fn api_get(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let m = state.moteur_local.clone();
    let (res_chat, res_emb) = tokio::task::spawn_blocking({
        let m = m.clone();
        move || (m.ressources(Role::Chat), m.ressources(Role::Embeddings))
    })
    .await
    .unwrap_or((None, None));
    Json(serde_json::json!({
        "binaire": resume_binaire(&m.binaire()),
        "inactif_min": *state.moteur_chat_inactif_min.read().await,
        "chat": m.etat(Role::Chat),
        "embeddings": m.etat(Role::Embeddings),
        "ressources_chat": res_chat,
        "ressources_embeddings": res_emb,
        "config_chat": m.config(Role::Chat).await,
        "config_embeddings": m.config(Role::Embeddings).await,
    }))
}

/// GET /api/local/moteur/:role/journal - last lines of the engine's output.
pub(crate) async fn api_journal(
    State(state): State<Arc<AppState>>,
    Path(role): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let role = Role::depuis(&role).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(serde_json::json!({ "role": role, "lignes": state.moteur_local.journal(role, 200) })))
}

/// POST /api/local/moteur/:role/arreter
pub(crate) async fn api_arreter(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(role): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    let role = Role::depuis(&role).ok_or((StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"unknown role"}))))?;
    state.moteur_local.arreter_manuellement(role).await;
    Ok(Json(serde_json::json!({ "ok": true, "etat": state.moteur_local.etat(role) })))
}

/// POST /api/local/moteur/:role/demarrer - (re)start with the configuration
/// in force for that role (embeddings: the memory setting).
pub(crate) async fn api_demarrer(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(role): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    let role = Role::depuis(&role).ok_or((StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"unknown role"}))))?;
    let cfg = match role {
        Role::Embeddings => {
            let cfg = crate::embeddings_config::effective_de(&state).await.0;
            crate::embeddings_config::config_moteur_embeddings_de(state.moteur_local.foyer(), &cfg)
        }
        Role::Chat => state.moteur_local.config(Role::Chat).await,
    };
    let Some(cfg) = cfg else {
        return Err((StatusCode::CONFLICT, Json(serde_json::json!({ "error": "no local model configured for this role" }))));
    };
    match state.moteur_local.demarrer(role, cfg).await {
        Ok(url) => {
            if role == Role::Embeddings {
                if let Some(v) = &state.embeddings {
                    v.reprendre();
                }
            }
            Ok(Json(serde_json::json!({ "ok": true, "url": url, "etat": state.moteur_local.etat(role) })))
        }
        Err(e) => Ok(Json(serde_json::json!({ "ok": false, "cause": e.cause, "error": e.message, "etat": state.moteur_local.etat(role) }))),
    }
}

/// POST /api/local/moteur/redetecter - look for the binary again.
pub(crate) async fn api_redetecter(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    let b = state.moteur_local.redetecter();
    Ok(Json(serde_json::json!({ "ok": true, "binaire": resume_binaire(&b) })))
}

pub(crate) async fn exiger_admin(state: &AppState, headers: &HeaderMap) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let users = state.users.read().await;
    if users.is_empty() || crate::auth_user::check_admin(headers, &state.cookie_secret, &users).1 {
        return Ok(());
    }
    Err((StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin required" }))))
}

// ── The "LaRuche local" chat provider ───────────────────────────────

pub(crate) const PROFIL_LOCAL_ID: &str = "laruche-local";
pub(crate) const CTX_CHAT_DEFAUT: u32 = 32768;

/// The name a local chat model has in the pickers: its file stem (readable,
/// unique in the folder), resolved back to the catalog entry at call time.
pub(crate) fn nom_de_modele_chat(m: &laruche_local::Modele) -> String {
    m.fichier.trim_end_matches(".gguf").trim_end_matches(".GGUF").to_string()
}

/// Chat-capable, ready files, as the profile lists them.
pub(crate) fn modeles_chat_disponibles(state: &AppState) -> Vec<laruche_local::Modele> {
    let mut v: Vec<_> = state
        .modeles_locaux
        .liste()
        .into_iter()
        .filter(|m| {
            m.etat == laruche_local::EtatFichier::Disponible
                && m.role == laruche_local::RoleProbable::Chat
                && m.doublon_de.is_none()
        })
        .collect();
    v.sort_by_key(|m| m.fichier.to_lowercase());
    v
}

fn trouver_modele_chat(state: &AppState, nom: &str) -> Option<laruche_local::Modele> {
    let voulu = nom.trim();
    modeles_chat_disponibles(state)
        .into_iter()
        .find(|m| nom_de_modele_chat(m) == voulu || m.id == voulu)
}

/// How the chat engine is started for a catalog entry: the file, its
/// projector when one is linked, the per-model settings (context and the
/// rest), and the file stem as API alias.
pub(crate) fn config_chat_pour(state: &AppState, m: &laruche_local::Modele) -> ConfigMoteur {
    let alias = nom_de_modele_chat(m);
    let ctx_modele = m.meta.as_ref().and_then(|x| x.contexte).unwrap_or(32768) as u32;
    // The agent's mandatory prompt (mission, memory, core tool schemas) needs
    // more than 8k tokens; the launchers ran llama.cpp at 32 768 and the
    // essaim lightens the toolset under 40k. Default: the model's own context
    // capped at 32 768, adjustable per model (the KV cache is what it costs).
    let mut cfg = ConfigMoteur::pour_chat(m.chemin.clone(), alias, ctx_modele.min(CTX_CHAT_DEFAUT));
    // Two slots sharing ONE KV buffer (`-kvu`): the conversation keeps its
    // slot, and its cached prompt, while the side requests LaRuche makes
    // between two turns (consolidation, titles, the arbiter) land on the
    // other slot instead of evicting it. Measured: with a single slot every
    // turn re-read the whole ten-thousand-token prompt. The shared buffer
    // costs no more memory than one context.
    cfg.parallel = Some(2);
    cfg.kv_unified = true;
    if let Some(pid) = &m.notes.projecteur {
        if let Some(p) = state.modeles_locaux.par_id(pid) {
            if p.etat == laruche_local::EtatFichier::Disponible {
                cfg.mmproj = Some(p.chemin.clone());
            }
        }
    }
    crate::reglages_moteur::appliquer(state.moteur_local.foyer(), &m.id, &mut cfg);
    cfg
}

fn langue(state: &AppState) -> String {
    let _ = state;
    crate::web::langue_du_foyer().unwrap_or_else(|| "fr".to_string())
}

fn message_cause(lang: &str, cause: laruche_local::Cause, detail: &str) -> String {
    use laruche_local::Cause;
    let cle = match cause {
        Cause::MoteurIntrouvable => "local.causeEngineMissing",
        Cause::ModeleIntrouvable => "local.causeModelMissing",
        Cause::PortOccupe => "local.causePort",
        Cause::MemoireInsuffisante => "local.causeMemory",
        Cause::ModeleIncompatible => "local.causeIncompatible",
        Cause::Delai => "local.causeTimeout",
        Cause::ArgumentInvalide => "local.causeArgs",
        Cause::CrashRepete => "local.causeCrash",
        Cause::Autre => "local.causeOther",
    };
    let phrase = laruche_essaim::i18n::tr(cle, lang);
    let prefixe = laruche_essaim::i18n::tr("local.chatEnginePrefix", lang);
    if detail.is_empty() {
        format!("{prefixe} {phrase}.")
    } else {
        format!("{prefixe} {phrase} ({detail}).")
    }
}

/// Installs the essaim's resolver: model name -> a ready engine's address.
/// Starting a model that is not the loaded one replaces it (one chat engine
/// at a time); the same model is served without a restart.
pub(crate) fn installer_resolveur(state: &Arc<AppState>) {
    let state = state.clone();
    laruche_essaim::providers::set_resolveur_local(Arc::new(move |demande: laruche_essaim::providers::DemandeLocale| {
        let state = state.clone();
        Box::pin(async move {
            let lang = langue(&state);
            let nom = demande.modele;
            let Some(m) = trouver_modele_chat(&state, &nom) else {
                let liste = modeles_chat_disponibles(&state)
                    .iter()
                    .map(nom_de_modele_chat)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(laruche_essaim::providers::RefusLocal {
                    status: 422,
                    message: laruche_essaim::i18n::t(
                        "local.chatModelUnknown",
                        &lang,
                        &[("m", nom.as_str()), ("liste", liste.as_str())],
                    ),
                });
            };
            let cfg = config_chat_pour(&state, &m);
            if demande.avec_images && cfg.mmproj.is_none() {
                // Said before the engine is even asked: the file has no vision
                // projector linked. As a 400 with the words the weather knows,
                // the loop drops the image, tells the model it cannot see it,
                // and goes on; the conversation keeps working afterwards.
                return Err(laruche_essaim::providers::RefusLocal {
                    status: 400,
                    message: laruche_essaim::i18n::t("local.chatNoVision", &lang, &[("m", nom.as_str())]),
                });
            }
            let alias = cfg.alias.clone();
            match state.moteur_local.demarrer(Role::Chat, cfg).await {
                Ok(base) => Ok(laruche_essaim::providers::ServeurLocal { base, alias }),
                Err(e) => Err(laruche_essaim::providers::RefusLocal {
                    status: 422,
                    message: message_cause(&lang, e.cause, &e.message),
                }),
            }
        })
    }));
}

/// Creates or refreshes the "LaRuche local" profile: present when an engine
/// binary is found, its model list following the folder. The active model is
/// never changed here (a user on Ollama stays on Ollama).
pub(crate) async fn synchroniser_profil_local(state: &Arc<AppState>) {
    let present = state.moteur_local.binaire().is_some();
    let disponibles = modeles_chat_disponibles(state);
    let noms: Vec<String> = disponibles.iter().map(nom_de_modele_chat).collect();
    let mut cfg = state.profiles.write().await;
    let mut change = false;
    // The window the essaim plans with must be the one the engine will
    // really open for the active local model.
    let ctx_actif = if cfg.active_model.profile_id == PROFIL_LOCAL_ID {
        disponibles
            .iter()
            .find(|m| nom_de_modele_chat(m) == cfg.active_model.model)
            .map(|m| config_chat_pour(state, m).ctx)
            .filter(|c| *c > 0)
    } else {
        None
    };
    match cfg.profiles.get_mut(PROFIL_LOCAL_ID) {
        Some(p) => {
            if p.models != noms {
                p.models = noms;
                change = true;
            }
            if p.provider != laruche_essaim::providers::PROVIDER_LARUCHE_LOCAL {
                p.provider = laruche_essaim::providers::PROVIDER_LARUCHE_LOCAL.into();
                change = true;
            }
            if let Some(c) = ctx_actif {
                if p.max_context_length != c {
                    p.max_context_length = c;
                    change = true;
                }
            }
        }
        None if present => {
            cfg.profiles.insert(
                PROFIL_LOCAL_ID.to_string(),
                crate::profiles::ProviderProfile {
                    provider: laruche_essaim::providers::PROVIDER_LARUCHE_LOCAL.into(),
                    name: "LaRuche local".into(),
                    base_url: String::new(),
                    api_key: String::new(),
                    models: noms,
                    visibilite: Default::default(),
                    allowed_peers: Vec::new(),
                    max_context_length: CTX_CHAT_DEFAUT,
                    modele_faible: false,
                },
            );
            change = true;
        }
        None => {}
    }
    if change {
        let _ = crate::profiles::save_profiles(&state.profiles_path, &cfg);
    }
    let actif_local = cfg.active_model.profile_id == PROFIL_LOCAL_ID;
    drop(cfg);
    if change && actif_local {
        crate::profiles_api::sync_essaim_from_profiles(state).await;
    }
}

/// Keeps the profile's model list in step with the folder (cheap: compares
/// names every 15 s).
pub(crate) fn spawn_synchronisation_profil(state: &Arc<AppState>) {
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            synchroniser_profil_local(&state).await;
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        }
    });
}
