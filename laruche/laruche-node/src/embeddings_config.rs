//! The memory's embedding model: how it is chosen, persisted, turned into an
//! embedder, refined once the service answers, and changed from the settings.
//!
//! Precedence of the effective configuration:
//!
//! 1. the setting saved from the interface (`laruche-state.json`), an explicit
//!    user choice;
//! 2. `LARUCHE_EMBED_URL` / `LARUCHE_EMBED_MODEL`, what the launchers set;
//! 3. the historical default (Ollama on loopback, nomic-embed-text).
//!
//! The interface shows which one applies. A user who runs an external server
//! through a launcher keeps it until they pick something else themselves.
//!
//! Identity of a vector space: `emb:<model>:<dims>[:<digest>]`. The URL is not
//! part of it (the same model reached through another address keeps its
//! vectors), the digest is when the transport gives one (Ollama: a re-pulled
//! model with the same tag is another space). Before the first successful
//! call only `emb:<model>` is known; once the dimension is learned the
//! vectors computed so far are re-tagged, not rebuilt: they came from the
//! very same model.

use crate::state::{save_persistent_state, AppState};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use laruche_local::{ConfigMoteur, Gestionnaire};
use laruche_memoire::{Calibration, Embedder, HttpEmbedder, SqliteBackend};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

pub(crate) const MODE_AUCUN: &str = "aucun";
pub(crate) const MODE_OLLAMA: &str = "ollama";
/// Any OpenAI-compatible `/v1/embeddings` server: llama.cpp, LM Studio, vLLM...
pub(crate) const MODE_OPENAI: &str = "openai";
/// Taken from the environment: wire format auto-detected, like before.
pub(crate) const MODE_AUTO: &str = "auto";
/// The engine LaRuche ships and drives (llama.cpp): `model` is the GGUF path.
pub(crate) const MODE_LOCAL: &str = "laruche_local";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct EmbeddingsConfig {
    pub mode: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub model: String,
    /// Learned from the first vector; part of the identity.
    #[serde(default)]
    pub dims: Option<usize>,
    /// Model digest when the transport provides one (Ollama).
    #[serde(default)]
    pub empreinte: Option<String>,
    /// Where this model puts noise and paraphrase (measured at configuration).
    #[serde(default)]
    pub calibration: Option<Calibration>,
    /// Parameters that change the vectors themselves (the pooling of a local
    /// model): part of the identity, so changing them rebuilds.
    #[serde(default)]
    pub variante: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Source {
    Reglage,
    Environnement,
    Defaut,
}

impl EmbeddingsConfig {
    pub fn actif(&self) -> bool {
        if self.mode == MODE_AUCUN || self.model.trim().is_empty() {
            return false;
        }
        self.mode == MODE_LOCAL || !self.url.trim().is_empty()
    }

    pub fn est_local(&self) -> bool {
        self.mode == MODE_LOCAL
    }

    /// The name the identity and the interface use: the model tag, or the
    /// file stem of a local GGUF.
    pub fn nom_modele(&self) -> String {
        if self.est_local() {
            Path::new(self.model.trim())
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.model.trim().to_string())
        } else {
            self.model.trim().to_string()
        }
    }

    /// `emb:<model>:<dims>[:<digest>]`, or the provisional `emb:<model>`.
    pub fn identite(&self) -> String {
        let nom = self.nom_modele();
        match self.dims {
            Some(d) => {
                let mut id = format!("emb:{}:{d}", HttpEmbedder::nom_normalise(&nom));
                if let Some(e) = &self.empreinte {
                    id.push(':');
                    id.push_str(e);
                }
                if let Some(v) = &self.variante {
                    id.push('@');
                    id.push_str(v);
                }
                id
            }
            None => HttpEmbedder::identite_provisoire(&nom),
        }
    }

    /// Re-reads what changes the vectors of a local model (pooling) from the
    /// per-model settings, so a change there is a change of identity.
    pub fn relire_variante(&mut self, foyer: &Path) {
        if !self.est_local() {
            self.variante = None;
            return;
        }
        let id = laruche_local::modeles::identifiant_dans(foyer, Path::new(self.model.trim()));
        let r = crate::reglages_moteur::pour(foyer, &id);
        self.variante = r.pooling.as_ref().map(|p| format!("pooling={p}"));
    }

    /// A provisional configuration (dimension unknown: the service could not
    /// be probed, or the facts were not saved) inherits the facts carried by a
    /// complete identity of the SAME model: `emb:<model>:<dims>[:<digest>]`.
    /// Keeps the identity the vectors already have instead of downgrading to
    /// the provisional one, which would look like another space. Returns true
    /// when something was inherited.
    pub fn heriter_de(&mut self, identite: &str) -> bool {
        if self.dims.is_some() {
            return false;
        }
        let prefixe = format!("emb:{}:", HttpEmbedder::nom_normalise(&self.nom_modele()));
        let Some(reste) = identite.strip_prefix(&prefixe) else {
            return false;
        };
        // The variant suffix (`@pooling=...`) belongs to the settings, not to
        // the learned facts: it is re-read from them.
        let reste = reste.split('@').next().unwrap_or(reste);
        let mut parts = reste.splitn(2, ':');
        let Some(dims) = parts.next().and_then(|d| d.parse::<usize>().ok()) else {
            return false;
        };
        self.dims = Some(dims);
        self.empreinte = parts.next().map(|e| e.to_string());
        true
    }

    /// The embedder for this configuration: an HTTP client for a server, or
    /// the shipped engine's rider (which starts it on demand).
    pub fn embedder(&self, moteurs: &Arc<Gestionnaire>) -> Option<Arc<dyn Embedder>> {
        if !self.actif() {
            return None;
        }
        let calibration = self.calibration.filter(|c| c.plausible()).unwrap_or_default();
        if self.est_local() {
            let cfg = config_moteur_embeddings_de(moteurs.foyer(), self)?;
            return Some(Arc::new(crate::moteur_local_api::EmbedderLocal::nouveau(
                moteurs.clone(),
                cfg,
                self.identite(),
                self.nom_modele(),
                calibration,
            )));
        }
        let e = HttpEmbedder::new(self.url.trim(), self.model.trim())
            .with_identite(self.identite())
            .with_calibration(calibration);
        Some(Arc::new(e))
    }
}

/// How the shipped engine is started for the memory: the GGUF path, an alias
/// derived from the file name, the model's own context, all layers the
/// backend can take (`-ngl auto`), embeddings only.
pub(crate) fn config_moteur_embeddings(cfg: &EmbeddingsConfig) -> Option<ConfigMoteur> {
    if !cfg.est_local() || cfg.model.trim().is_empty() {
        return None;
    }
    let chemin = PathBuf::from(cfg.model.trim());
    let alias: String = cfg
        .nom_modele()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' })
        .collect();
    let mut m = ConfigMoteur::pour_embeddings(chemin, alias);
    // One slot with the model's whole context, and a physical batch large
    // enough for a long memory: an embedding model must see a text in ONE
    // batch, and llama-server's default of 512 refused anything longer (a
    // tool descriptor of 2 800 tokens, say). Texts beyond 4 096 tokens are
    // embedded from their beginning by the vectorizer's truncation retry.
    m.parallel = Some(1);
    m.batch = Some(4096);
    m.ubatch = Some(4096);
    Some(m)
}

/// Same, with the per-model settings of the catalog entry for this file laid
/// over the defaults (the settings page edits them). `foyer`: LaRuche's data folder.
pub(crate) fn config_moteur_embeddings_de(foyer: &Path, cfg: &EmbeddingsConfig) -> Option<ConfigMoteur> {
    let mut m = config_moteur_embeddings(cfg)?;
    let id = laruche_local::modeles::identifiant_dans(foyer, &m.modele);
    crate::reglages_moteur::appliquer(foyer, &id, &mut m);
    Some(m)
}

/// A cheap, stable fingerprint of a model file: size plus a hash of its first
/// mebibyte and last 64 KiB. A file replaced in place (same name, other
/// weights) changes it; a rename does not. Full hashing of a multi-gigabyte
/// file is left to explicit verification (see the downloads).
pub(crate) fn empreinte_fichier(chemin: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(chemin).ok()?;
    let taille = f.metadata().ok()?.len();
    let mut h = blake3::Hasher::new();
    h.update(&taille.to_le_bytes());
    let mut tete = vec![0u8; (1024 * 1024).min(taille as usize)];
    f.read_exact(&mut tete).ok()?;
    h.update(&tete);
    if taille > 1024 * 1024 + 65536 {
        f.seek(SeekFrom::End(-65536)).ok()?;
        let mut queue = vec![0u8; 65536];
        f.read_exact(&mut queue).ok()?;
        h.update(&queue);
    }
    Some(h.finalize().to_hex().chars().take(12).collect())
}

fn depuis_environnement() -> Option<EmbeddingsConfig> {
    let url = std::env::var("LARUCHE_EMBED_URL").ok().filter(|s| !s.trim().is_empty());
    let model = std::env::var("LARUCHE_EMBED_MODEL").ok().filter(|s| !s.trim().is_empty());
    if url.is_none() && model.is_none() {
        return None;
    }
    Some(EmbeddingsConfig {
        mode: MODE_AUTO.into(),
        url: url.unwrap_or_else(|| "http://127.0.0.1:11434".into()),
        model: model.unwrap_or_else(|| "nomic-embed-text".into()),
        dims: None,
        empreinte: None,
        calibration: None,
        variante: None,
    })
}

fn par_defaut() -> EmbeddingsConfig {
    EmbeddingsConfig {
        mode: MODE_OLLAMA.into(),
        url: "http://127.0.0.1:11434".into(),
        model: "nomic-embed-text".into(),
        dims: None,
        empreinte: None,
        calibration: None,
        variante: None,
    }
}

/// The configuration in force and where it comes from. `resolu` carries what a
/// previous run learned (dimension, digest, calibration); it applies only to
/// the same url+model, so a changed launcher variable starts clean.
pub(crate) fn effective(
    persistee: Option<&EmbeddingsConfig>,
    resolu: Option<&EmbeddingsConfig>,
) -> (EmbeddingsConfig, Source) {
    effective_avec_foyer(persistee, resolu, None)
}

pub(crate) fn effective_avec_foyer(
    persistee: Option<&EmbeddingsConfig>,
    resolu: Option<&EmbeddingsConfig>,
    foyer: Option<&Path>,
) -> (EmbeddingsConfig, Source) {
    let (mut cfg, source) = if let Some(p) = persistee {
        (p.clone(), Source::Reglage)
    } else if let Some(e) = depuis_environnement() {
        (e, Source::Environnement)
    } else {
        (par_defaut(), Source::Defaut)
    };
    if cfg.dims.is_none() {
        if let Some(r) = resolu {
            if r.url.trim_end_matches('/') == cfg.url.trim_end_matches('/') && r.model.trim() == cfg.model.trim() {
                cfg.dims = r.dims;
                cfg.empreinte = r.empreinte.clone();
                cfg.calibration = r.calibration;
            }
        }
    }
    if let Some(f) = foyer {
        cfg.relire_variante(f);
    }
    (cfg, source)
}

pub(crate) async fn effective_de(state: &AppState) -> (EmbeddingsConfig, Source) {
    let p = state.embeddings_config.read().await;
    let r = state.embeddings_resolu.read().await;
    effective_avec_foyer(p.as_ref(), r.as_ref(), Some(state.moteur_local.foyer()))
}

/// True when `ancienne` names the same model as `cfg` under an older or less
/// precise scheme: the legacy `http:<url>:<model>:v1`, or the provisional
/// `emb:<model>`. Vectors under it were computed by this very model and can be
/// re-tagged into `cfg.identite()` instead of rebuilt.
pub(crate) fn meme_modele_affine(ancienne: &str, cfg: &EmbeddingsConfig) -> bool {
    let modele = cfg.model.trim();
    if modele.is_empty() {
        return false;
    }
    if ancienne == HttpEmbedder::identite_provisoire(modele) {
        return true;
    }
    if let Some(reste) = ancienne.strip_prefix(&format!("emb:{}:", HttpEmbedder::nom_normalise(modele))) {
        // A complete identity `emb:<model>:<dims>[:<digest>]` of this same model
        // (the segment after the name is the dimension, so `x:q4` does not pass
        // for `x`): same space when this configuration has no facts yet.
        let dims_ok = reste.split(':').next().map(|d| d.parse::<usize>().is_ok()).unwrap_or(false);
        return dims_ok && (cfg.dims.is_none() || ancienne == cfg.identite());
    }
    if let Some(reste) = ancienne.strip_prefix("http:") {
        // `http:<url>:<model>:v1` - the URL itself contains colons, so read
        // from the end.
        if let Some(sans_v) = reste.strip_suffix(":v1") {
            if let Some((url, m)) = sans_v.rsplit_once(':') {
                return m == modele && url.trim_end_matches('/') == cfg.url.trim().trim_end_matches('/');
            }
        }
    }
    false
}

/// What a probe of the service learned.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Sonde {
    pub dims: usize,
    pub latence_ms: u64,
    pub format: Option<&'static str>,
    pub empreinte: Option<String>,
    pub calibration: Option<Calibration>,
}

/// One real vector (dimension, latency, wire format), the Ollama digest when
/// reachable, and the calibration. Ten-odd calls: configuration time only.
pub(crate) async fn sonder(cfg: &EmbeddingsConfig, moteurs: &Arc<Gestionnaire>, avec_calibration: bool) -> anyhow::Result<Sonde> {
    let embedder = cfg
        .embedder(moteurs)
        .ok_or_else(|| anyhow::anyhow!("no embedding model configured"))?;
    if cfg.est_local() {
        // A probe of the local engine waits for it: this is the explicit
        // "test" or "apply" of the settings, where a model load is expected.
        let cfg_moteur = config_moteur_embeddings_de(moteurs.foyer(), cfg).ok_or_else(|| anyhow::anyhow!("no local model"))?;
        moteurs
            .demarrer(laruche_local::Role::Embeddings, cfg_moteur)
            .await
            .map_err(|e| anyhow::anyhow!("{} ({:?})", e.message, e.cause))?;
    }
    let depart = std::time::Instant::now();
    let v = embedder.embed("ping").await?;
    let latence_ms = depart.elapsed().as_millis() as u64;
    let format = if cfg.est_local() { Some("llama.cpp") } else { None };
    let empreinte = if cfg.est_local() {
        empreinte_fichier(Path::new(cfg.model.trim()))
    } else {
        // Ollama names its models; the digest tells re-pulled tags apart.
        // An OpenAI-compatible server gives nothing usable.
        empreinte_ollama(cfg.url.trim(), cfg.model.trim()).await
    };
    let calibration = if avec_calibration {
        match laruche_memoire::mesurer_calibration(&*embedder).await {
            Ok(c) => Some(c),
            Err(e) => {
                warn!(erreur = %e, "embeddings: calibration failed, keeping defaults");
                None
            }
        }
    } else {
        None
    };
    Ok(Sonde {
        dims: v.len(),
        latence_ms,
        format,
        empreinte,
        calibration,
    })
}

/// Digest of an Ollama model from `/api/tags` (`sha256:...` shortened), so a
/// re-pulled tag reads as another space. None when unknown or unreachable.
async fn empreinte_ollama(url: &str, model: &str) -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()?;
    let body: serde_json::Value = client
        .get(format!("{}/api/tags", url.trim_end_matches('/')))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let voulu_latest = if model.contains(':') {
        model.to_string()
    } else {
        format!("{model}:latest")
    };
    body["models"].as_array()?.iter().find_map(|m| {
        let nom = m["name"].as_str()?;
        if nom == model || nom == voulu_latest {
            let d = m["digest"].as_str()?;
            Some(d.chars().take(12).collect())
        } else {
            None
        }
    })
}

/// Models an Ollama server offers, embedding-looking names first.
pub(crate) async fn modeles_ollama(url: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()?;
    let body: serde_json::Value = client
        .get(format!("{}/api/tags", url.trim_end_matches('/')))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut liste: Vec<serde_json::Value> = body["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    let nom = m["name"].as_str()?.to_string();
                    let bas = nom.to_lowercase();
                    let embed = bas.contains("embed") || bas.contains("bge") || bas.contains("minilm") || bas.contains("e5");
                    Some(serde_json::json!({
                        "name": nom,
                        "size": m["size"],
                        "embed_probable": embed,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    liste.sort_by_key(|m| !m["embed_probable"].as_bool().unwrap_or(false));
    Ok(liste)
}

/// The SQLite backend behind the vectorizer (None on other memory backends).
fn backend(state: &AppState) -> Option<Arc<SqliteBackend>> {
    state.embeddings.as_ref().map(|v| v.backend())
}

/// Boot: the vectors recorded under a legacy or provisional identity for this
/// same model are re-tagged into the current one, so an upgrade or a first
/// probe does not rebuild what is already right.
pub(crate) fn reconcilier_au_demarrage(backend: &SqliteBackend, moteurs: &Arc<Gestionnaire>, ancienne: Option<String>, cfg: &mut EmbeddingsConfig) {
    let Some(anc) = ancienne else { return };
    if cfg.heriter_de(&anc) {
        // The facts were learned last run but not carried by this
        // configuration: keep that identity, and hand it to the embedder.
        if let Some(e) = cfg.embedder(moteurs) {
            backend.definir_embedder_equivalent(e);
        }
        return;
    }
    let nouvelle = cfg.identite();
    if anc != nouvelle && meme_modele_affine(&anc, cfg) {
        let n = backend.retagger_vecteurs(&anc, &nouvelle);
        if n > 0 {
            info!(vecteurs = n, de = %anc, vers = %nouvelle, "memory embeddings: same model, vectors re-tagged");
        }
    }
}

/// Runtime refinement: a configuration that never met its service (no
/// dimension known) is completed the first time the service answers, then
/// persisted, and the vectors computed meanwhile are re-tagged. Exits once done.
pub(crate) fn spawn_affinage(state: &Arc<AppState>) {
    let Some(v) = state.embeddings.clone() else { return };
    let state = state.clone();
    tokio::spawn(async move {
        let mut rx = v.abonner();
        loop {
            let cfg = effective_de(&state).await.0;
            if !cfg.actif() || cfg.dims.is_some() {
                // Nothing to refine (or it was done by the settings). A later
                // change from the settings runs its own probe.
                if rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let pret = rx.borrow_and_update().moteur == laruche_memoire::Moteur::Pret;
            if !pret {
                if rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
            match sonder(&cfg, &state.moteur_local, true).await {
                Ok(s) => {
                    let mut affinee = cfg.clone();
                    affinee.dims = Some(s.dims);
                    affinee.empreinte = s.empreinte;
                    affinee.calibration = s.calibration;
                    appliquer_equivalent(&state, affinee).await;
                    return;
                }
                Err(e) => {
                    warn!(erreur = %e, "embeddings: refinement probe failed, will retry when the service answers");
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
            }
        }
    });
}

/// Installs a refined configuration for the SAME model: re-tag, no rebuild.
/// The learned facts go to `embeddings_resolu`; the user's setting, when there
/// is one, is completed too; a launcher configuration stays the launcher's.
async fn appliquer_equivalent(state: &Arc<AppState>, cfg: EmbeddingsConfig) {
    let Some(b) = backend(state) else { return };
    let Some(e) = cfg.embedder(&state.moteur_local) else { return };
    let n = b.definir_embedder_equivalent(e);
    info!(identite = %cfg.identite(), retagues = n, "memory embeddings: identity refined");
    *state.embeddings_resolu.write().await = Some(cfg.clone());
    {
        let mut reglage = state.embeddings_config.write().await;
        if reglage.is_some() {
            *reglage = Some(cfg);
        }
    }
    save_persistent_state(state).await;
}

// ── API ─────────────────────────────────────────────────────────────

fn config_publique(cfg: &EmbeddingsConfig) -> serde_json::Value {
    serde_json::json!({
        "mode": cfg.mode,
        "url": cfg.url,
        "model": cfg.model,
        "dims": cfg.dims,
        "empreinte": cfg.empreinte,
        "calibration": cfg.calibration,
        "identite": cfg.identite(),
    })
}

/// GET /api/memory/embeddings/config
pub(crate) async fn api_get(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let (cfg, source) = effective_de(&state).await;
    let env = depuis_environnement();
    Json(serde_json::json!({
        "supporte": state.embeddings.is_some(),
        "config": config_publique(&cfg),
        "source": source,
        "environnement": env.map(|e| serde_json::json!({ "url": e.url, "model": e.model })),
        "identite_active": backend(&state).and_then(|b| b.identite_courante()),
    }))
}

#[derive(Debug, Deserialize)]
pub(crate) struct CorpsConfig {
    pub mode: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub model: String,
}

fn valider(corps: &CorpsConfig) -> Result<EmbeddingsConfig, String> {
    let mode = corps.mode.trim().to_string();
    if ![MODE_AUCUN, MODE_OLLAMA, MODE_OPENAI, MODE_LOCAL].contains(&mode.as_str()) {
        return Err("unknown mode".into());
    }
    let url = corps.url.trim().trim_end_matches('/').to_string();
    let model = corps.model.trim().to_string();
    if mode == MODE_LOCAL {
        // A GGUF file on this machine, by absolute path (the models page
        // hands catalog entries over as paths).
        let p = Path::new(&model);
        if !p.is_absolute() || !p.is_file() {
            return Err("model must be the absolute path of an existing GGUF file".into());
        }
        if !model.to_lowercase().ends_with(".gguf") {
            return Err("model must be a .gguf file".into());
        }
        return Ok(EmbeddingsConfig { mode, url: String::new(), model, dims: None, empreinte: None, calibration: None, variante: None });
    }
    if mode != MODE_AUCUN {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("url must start with http:// or https://".into());
        }
        if reqwest::Url::parse(&url).is_err() {
            return Err("invalid url".into());
        }
        if model.is_empty() || model.len() > 200 {
            return Err("model name required".into());
        }
    }
    Ok(EmbeddingsConfig {
        mode,
        url,
        model,
        dims: None,
        empreinte: None,
        calibration: None,
        variante: None,
    })
}

/// POST /api/memory/embeddings/config/tester - probe a candidate without
/// applying it: dimension, latency, format, digest, calibration.
pub(crate) async fn api_tester(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<CorpsConfig>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    let cfg = valider(&corps).map_err(erreur_400)?;
    if !cfg.actif() {
        return Ok(Json(serde_json::json!({ "ok": true, "aucun": true })));
    }
    match sonder(&cfg, &state.moteur_local, true).await {
        Ok(s) => Ok(Json(serde_json::json!({
            "ok": true, "dims": s.dims, "latence_ms": s.latence_ms, "format": s.format,
            "empreinte": s.empreinte, "calibration": s.calibration,
        }))),
        Err(e) => Ok(Json(serde_json::json!({ "ok": false, "error": e.to_string() }))),
    }
}

/// POST /api/memory/embeddings/modeles - list an Ollama server's models.
pub(crate) async fn api_modeles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    let url = corps["url"].as_str().unwrap_or("").trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) || reqwest::Url::parse(&url).is_err() {
        return Err(erreur_400("invalid url".into()));
    }
    match modeles_ollama(&url).await {
        Ok(m) => Ok(Json(serde_json::json!({ "ok": true, "models": m }))),
        Err(e) => Ok(Json(serde_json::json!({ "ok": false, "error": e.to_string(), "models": [] }))),
    }
}

/// POST /api/memory/embeddings/config - apply. Probes the service when it
/// answers (identity complete at once); otherwise applies with a provisional
/// identity that the refinement task completes later. Another model means a
/// rebuild: old vectors stay isolated under their identity, texts untouched.
pub(crate) async fn api_set(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(corps): Json<CorpsConfig>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    appliquer(&state, corps).await.map(Json)
}

/// Applies a configuration (the settings card, or the models page's "use for
/// embeddings"). Returns the JSON the callers hand back.
pub(crate) async fn appliquer(
    state: &Arc<AppState>,
    corps: CorpsConfig,
) -> Result<serde_json::Value, (StatusCode, Json<serde_json::Value>)> {
    let Some(b) = backend(state) else {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "embeddings unsupported by this memory backend" })),
        ));
    };
    let mut cfg = valider(&corps).map_err(erreur_400)?;
    cfg.relire_variante(state.moteur_local.foyer());
    let mut sonde_ok = false;
    let mut avertissement: Option<String> = None;
    if cfg.actif() {
        match sonder(&cfg, &state.moteur_local, true).await {
            Ok(s) => {
                cfg.dims = Some(s.dims);
                cfg.empreinte = s.empreinte;
                cfg.calibration = s.calibration;
                sonde_ok = true;
            }
            Err(e) => avertissement = Some(e.to_string()),
        }
    }
    let ancienne = b.identite_courante();
    if let Some(a) = &ancienne {
        // Service down but same model as the one in place: keep its identity.
        cfg.heriter_de(a);
    }
    let state = state.clone();
    let nouvelle = if cfg.actif() { Some(cfg.identite()) } else { None };
    let changement_espace = ancienne != nouvelle;
    let reconstruction = if changement_espace {
        // Same model, refined name (a provisional identity now complete): keep.
        let equivalent = ancienne
            .as_deref()
            .map(|a| meme_modele_affine(a, &cfg))
            .unwrap_or(false);
        if equivalent {
            if let Some(e) = cfg.embedder(&state.moteur_local) {
                b.definir_embedder_equivalent(e);
            }
            false
        } else {
            b.definir_embedder(cfg.embedder(&state.moteur_local));
            true
        }
    } else {
        // Same space: swap the client anyway (new URL, new calibration), no rebuild.
        if let Some(e) = cfg.embedder(&state.moteur_local) {
            b.definir_embedder_equivalent(e);
        }
        false
    };
    if !cfg.est_local() {
        // Leaving the local engine: it has no reason to keep a model loaded.
        state.moteur_local.arreter(laruche_local::Role::Embeddings).await;
    }
    if let Some(v) = &state.embeddings {
        v.reprendre();
    }
    let comptes = b.comptes_embeddings();
    info!(mode = %cfg.mode, modele = %cfg.model, reconstruction, "memory embeddings: configuration applied");
    *state.embeddings_config.write().await = Some(cfg.clone());
    if sonde_ok {
        *state.embeddings_resolu.write().await = Some(cfg.clone());
    }
    save_persistent_state(&state).await;
    Ok(serde_json::json!({
        "ok": true,
        "config": config_publique(&cfg),
        "sonde": sonde_ok,
        "avertissement": avertissement,
        "reconstruction": reconstruction,
        "eligibles": comptes.eligibles,
        "vectorises": comptes.vectorises,
    }))
}

/// DELETE /api/memory/embeddings/config - forget the saved setting and fall
/// back to the environment or the default.
pub(crate) async fn api_reset(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    exiger_admin(&state, &headers).await?;
    *state.embeddings_config.write().await = None;
    let (mut cfg, source) = effective_de(&state).await;
    if let Some(b) = backend(&state) {
        let ancienne = b.identite_courante();
        if let Some(a) = &ancienne {
            cfg.heriter_de(a);
        }
        let equivalent = ancienne.as_deref().map(|a| meme_modele_affine(a, &cfg)).unwrap_or(false);
        match cfg.embedder(&state.moteur_local) {
            Some(e) if equivalent || ancienne.as_deref() == Some(cfg.identite().as_str()) => {
                b.definir_embedder_equivalent(e);
            }
            other => {
                b.definir_embedder(other);
            }
        }
        if !cfg.est_local() {
            state.moteur_local.arreter(laruche_local::Role::Embeddings).await;
        }
    }
    save_persistent_state(&state).await;
    Ok(Json(serde_json::json!({ "ok": true, "config": config_publique(&cfg), "source": source })))
}

async fn exiger_admin(state: &AppState, headers: &HeaderMap) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    // Same rule as the rest of the settings: once an account exists, only an
    // admin changes the node's configuration.
    let users = state.users.read().await;
    if users.is_empty() {
        return Ok(());
    }
    if crate::auth_user::check_admin(headers, &state.cookie_secret, &users).1 {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": "admin required" })),
    ))
}

fn erreur_400(m: String) -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": m })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(model: &str, url: &str) -> EmbeddingsConfig {
        EmbeddingsConfig {
            mode: MODE_OLLAMA.into(),
            url: url.into(),
            model: model.into(),
            dims: None,
            empreinte: None,
            calibration: None,
            variante: None,
        }
    }

    #[test]
    fn identite_provisoire_puis_complete() {
        let mut c = cfg("nomic-embed-text", "http://127.0.0.1:11434");
        assert_eq!(c.identite(), "emb:nomic-embed-text");
        c.dims = Some(768);
        assert_eq!(c.identite(), "emb:nomic-embed-text:768");
        c.empreinte = Some("0a109f422b47".into());
        assert_eq!(c.identite(), "emb:nomic-embed-text:768:0a109f422b47");
    }

    #[test]
    fn le_meme_modele_sous_un_ancien_nom_est_reconnu() {
        let c = cfg("nomic-embed-text", "http://localhost:11434/");
        assert!(meme_modele_affine("emb:nomic-embed-text", &c));
        assert!(meme_modele_affine("http:http://localhost:11434:nomic-embed-text:v1", &c));
        // Another model, or the legacy identity of another server: rebuild.
        assert!(!meme_modele_affine("emb:embeddinggemma", &c));
        assert!(!meme_modele_affine("http:http://10.0.0.2:11434:nomic-embed-text:v1", &c));
        assert!(!meme_modele_affine("emb:nomic-embed-text:768", &c) || c.dims.is_none());
        let mut latest = cfg("nomic-embed-text:latest", "http://h");
        latest.dims = Some(768);
        assert_eq!(latest.identite(), "emb:nomic-embed-text:768");
        // A quantized sibling is another model, not a spelling of this one.
        let x = cfg("x", "http://h");
        assert!(meme_modele_affine("emb:x:768:abc", &x));
        assert!(!meme_modele_affine("emb:x:q4:768", &x));
    }

    #[test]
    fn une_config_provisoire_herite_des_faits_du_meme_modele() {
        let mut c = cfg("embeddinggemma", "http://127.0.0.1:11434");
        assert!(c.heriter_de("emb:embeddinggemma:768:85462619ee72"));
        assert_eq!(c.identite(), "emb:embeddinggemma:768:85462619ee72");
        let mut d = cfg("nomic-embed-text", "http://127.0.0.1:11434");
        assert!(!d.heriter_de("emb:embeddinggemma:768:85462619ee72"));
        assert!(!d.heriter_de("http:http://x:nomic-embed-text:v1"));
        assert_eq!(d.identite(), "emb:nomic-embed-text");
        let mut e = cfg("m", "http://h");
        assert!(e.heriter_de("emb:m:1024"));
        assert_eq!(e.identite(), "emb:m:1024");
    }

    #[test]
    fn la_validation_refuse_les_url_douteuses() {
        let ok = valider(&CorpsConfig { mode: "ollama".into(), url: "http://127.0.0.1:11434/".into(), model: "x".into() }).unwrap();
        assert_eq!(ok.url, "http://127.0.0.1:11434");
        assert!(valider(&CorpsConfig { mode: "ollama".into(), url: "file:///etc".into(), model: "x".into() }).is_err());
        assert!(valider(&CorpsConfig { mode: "ollama".into(), url: "http://h".into(), model: "".into() }).is_err());
        assert!(valider(&CorpsConfig { mode: "magic".into(), url: "".into(), model: "".into() }).is_err());
        assert!(valider(&CorpsConfig { mode: "aucun".into(), url: "".into(), model: "".into() }).unwrap().mode == MODE_AUCUN);
    }
}
