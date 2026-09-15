//! Embedding layer for semantic search (T1 of the fusion).
//!
//! A minimal [`Embedder`] trait: any provider implements it. The [`SqliteBackend`]
//! uses it to move from purely lexical recall to **semantic** recall.
//!
//! [`HttpEmbedder`] is the universal implementation: it auto-detects the endpoint
//! format - Ollama (`/api/embed`) or OpenAI-compatible (`/v1/embeddings`, e.g. a
//! llama.cpp `llama-server --embeddings`) - remembers what worked, and opens a
//! CIRCUIT BREAKER when the server is down so a dead embedder costs one failed
//! probe every few minutes instead of a timeout per memory operation.

use anyhow::Result;
use async_trait::async_trait;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::Mutex;

/// Why an embedding call failed, seen from the caller that has to decide what
/// to do next. The background vectorizer needs this distinction: a server that
/// is down means "stop and retry later, nothing is wrong with the data", while
/// a text the model refuses (too long for its context, malformed) means "skip
/// this one item, keep going with the others". Mixing the two either stalls the
/// whole rebuild on one bad row, or marks every row as broken during an outage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedErreur {
    /// The service cannot serve ANY request right now: unreachable, timeout,
    /// 5xx, unknown model, breaker open. Retry later, with backoff.
    Indisponible(String),
    /// The service is up but rejects THIS input. Retrying the same text will
    /// fail again; record the error on the item and move on.
    Element(String),
}

impl std::fmt::Display for EmbedErreur {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EmbedErreur::Indisponible(m) => write!(f, "embedder unavailable: {m}"),
            EmbedErreur::Element(m) => write!(f, "embedder rejected the input: {m}"),
        }
    }
}

impl std::error::Error for EmbedErreur {}

/// Classifies any embedding error. Errors raised by [`HttpEmbedder`] carry an
/// [`EmbedErreur`]; anything else (a test double, a foreign implementation) is
/// treated as a global outage, the conservative reading: an outage retries,
/// while an item error is final for that row.
pub fn nature_erreur(e: &anyhow::Error) -> EmbedErreur {
    match e.downcast_ref::<EmbedErreur>() {
        Some(n) => n.clone(),
        None => EmbedErreur::Indisponible(e.to_string()),
    }
}

/// What the embedder knows about its own service, from the calls it made.
/// `pret == None` means it has not been asked anything yet.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SanteEmbedder {
    pub pret: Option<bool>,
    /// Epoch seconds of the last successful call.
    pub dernier_succes: Option<i64>,
    /// Epoch seconds of the last failed call.
    pub dernier_echec: Option<i64>,
    /// Message of the last failure, for the diagnostic pane.
    pub derniere_erreur: Option<String>,
    /// Epoch seconds until which the circuit breaker refuses calls (None: closed).
    pub disjoncteur_jusqua: Option<i64>,
}

/// Where a model puts "unrelated" and "same fact, reworded" on the cosine scale.
///
/// Every relevance and near-duplicate threshold of the memory was calibrated on
/// nomic-embed-text (unrelated facts ~0.48, a paraphrase ~0.86). Other models
/// live on other scales: embeddinggemma measures ~0.22 and ~0.84 for the same
/// pairs, so a fixed 0.62 relevance floor made its semantic recall mute. The
/// thresholds are therefore expressed as POSITIONS between these two anchors,
/// and a model is measured at configuration time ([`mesurer_calibration`]).
/// The default reproduces the historical constants exactly.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Calibration {
    /// Mean cosine between unrelated sentences.
    pub bruit: f32,
    /// Mean cosine between a sentence and its paraphrase.
    pub paraphrase: f32,
}

impl Calibration {
    pub const DEFAUT: Calibration = Calibration {
        bruit: 0.48,
        paraphrase: 0.86,
    };

    /// A threshold at `k` of the way from noise to paraphrase.
    fn position(&self, k: f32) -> f32 {
        let ecart = (self.paraphrase - self.bruit).max(0.05);
        (self.bruit + k * ecart).clamp(0.0, 0.999)
    }

    /// Relevance floor of the recall: below it a similarity counts for nothing
    /// (historically 0.62, a one-word query compares higher than fact-to-fact noise).
    pub fn plancher_pertinence(&self) -> f32 {
        self.position((0.62 - 0.48) / (0.86 - 0.48))
    }
    /// Near-duplicate on the same node: the old fact is superseded (0.83).
    pub fn seuil_doublon_meme_noeud(&self) -> f32 {
        self.position((0.83 - 0.48) / (0.86 - 0.48))
    }
    /// Near-duplicate across the root domain, slightly stricter (0.85).
    pub fn seuil_doublon_domaine(&self) -> f32 {
        self.position((0.85 - 0.48) / (0.86 - 0.48))
    }
    /// Lower bound of the ambiguity band handed to the LLM arbiter (0.62).
    pub fn bande_ambigue(&self) -> f32 {
        self.position((0.62 - 0.48) / (0.86 - 0.48))
    }

    /// Sanity: anchors in range and ordered; a broken probe must not produce a
    /// calibration that admits everything or nothing.
    pub fn plausible(&self) -> bool {
        self.bruit.is_finite()
            && self.paraphrase.is_finite()
            && self.bruit > -0.5
            && self.bruit < 0.9
            && self.paraphrase > self.bruit + 0.1
            && self.paraphrase <= 1.0
    }
}

impl Default for Calibration {
    fn default() -> Self {
        Self::DEFAUT
    }
}

/// Measures a model's [`Calibration`] with a fixed multilingual sample: six
/// sentences on unrelated topics (noise = mean over the 15 pairs) and three
/// paraphrase pairs (paraphrase = their mean). Ten embed calls; run at
/// configuration time, never on the hot path. Fails if the service is down.
pub async fn mesurer_calibration(embedder: &dyn Embedder) -> Result<Calibration> {
    const SANS_RAPPORT: [&str; 6] = [
        "Le chat dort sur le canapé du salon.",
        "The quarterly budget was approved by the board on Tuesday.",
        "La photosynthèse transforme la lumière en énergie chimique.",
        "My graphics card is an RTX 4070 Ti with 12 GB of memory.",
        "Il code en tongs en écoutant du jazz.",
        "The train to Lyon leaves at 8:15 tomorrow morning.",
    ];
    const PARAPHRASES: [(&str, &str); 3] = [
        (
            "Il code en tongs en écoutant du jazz.",
            "Il programme en sandales, du jazz en fond sonore.",
        ),
        (
            "My graphics card is an RTX 4070 Ti with 12 GB of memory.",
            "My GPU is a GeForce RTX 4070 Ti, 12 GB VRAM.",
        ),
        (
            "The train to Lyon leaves at 8:15 tomorrow morning.",
            "Tomorrow's train for Lyon departs at a quarter past eight in the morning.",
        ),
    ];
    let mut vecteurs = Vec::with_capacity(SANS_RAPPORT.len());
    for s in SANS_RAPPORT {
        vecteurs.push(embedder.embed(s).await?);
    }
    let mut somme = 0.0f32;
    let mut n = 0usize;
    for i in 0..vecteurs.len() {
        for j in (i + 1)..vecteurs.len() {
            somme += cosine(&vecteurs[i], &vecteurs[j]);
            n += 1;
        }
    }
    let bruit = somme / n.max(1) as f32;
    let mut somme_p = 0.0f32;
    for (a, b) in PARAPHRASES {
        let va = embedder.embed(a).await?;
        let vb = embedder.embed(b).await?;
        somme_p += cosine(&va, &vb);
    }
    let paraphrase = somme_p / PARAPHRASES.len() as f32;
    let c = Calibration { bruit, paraphrase };
    if !c.plausible() {
        return Err(anyhow::anyhow!(
            "implausible calibration (noise {bruit:.2}, paraphrase {paraphrase:.2})"
        ));
    }
    Ok(c)
}

/// Produces an embedding vector for a text.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// Identity of the vector space, changed whenever model or normalization changes.
    fn identite(&self) -> String {
        std::any::type_name::<Self>().to_string()
    }
    /// Human-readable model name, for the interface. Default: none.
    fn modele(&self) -> Option<String> {
        None
    }
    /// Where this model puts noise and paraphrase on the cosine scale. Default:
    /// the historical nomic-embed-text anchors.
    fn calibration(&self) -> Calibration {
        Calibration::DEFAUT
    }
    /// Observed health, without making any call. Default: unknown.
    fn sante(&self) -> SanteEmbedder {
        SanteEmbedder::default()
    }
    /// Closes the circuit breaker so the NEXT call really reaches the server.
    /// The background vectorizer calls this before each scheduled retry: its
    /// own bounded backoff is the retry policy, the breaker only protects the
    /// hot paths (chat recall, writes) between two of its probes.
    fn reinitialiser_disjoncteur(&self) {}
    async fn embed(&self, text: &str) -> Result<Vec<f32>>;
}

/// Cosine similarity (0 if dimensions mismatch or vectors are empty/zero).
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}

const MODE_INCONNU: u8 = 0;
const MODE_OLLAMA: u8 = 1;
const MODE_OPENAI: u8 = 2;
/// Circuit-breaker cooldown after consecutive failures (seconds).
const DISJONCTEUR_SECS: i64 = 300;

/// Universal HTTP embedder: Ollama `/api/embed` or OpenAI-compat `/v1/embeddings`
/// (llama.cpp llama-server, LM Studio...). Format detected on first success.
pub struct HttpEmbedder {
    client: reqwest::Client,
    url: String,
    model: String,
    /// Vector-space identity. Defaults to the provisional `emb:<model>`; the
    /// node refines it with the dimension and the model digest once known
    /// (see `with_identite`), so the same model reached through another URL
    /// keeps its vectors while a re-pulled model does not.
    identite: String,
    calibration: Calibration,
    /// Detected wire format (sticky after first success).
    mode: AtomicU8,
    /// Epoch seconds until which the breaker is open (0 = closed).
    down_until: AtomicI64,
    dernier_succes: AtomicI64,
    dernier_echec: AtomicI64,
    derniere_erreur: Mutex<Option<String>>,
}

impl HttpEmbedder {
    pub fn new(url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(8))
                .build()
                .unwrap_or_default(),
            url: url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            identite: String::new(),
            calibration: Calibration::DEFAUT,
            mode: AtomicU8::new(MODE_INCONNU),
            down_until: AtomicI64::new(0),
            dernier_succes: AtomicI64::new(0),
            dernier_echec: AtomicI64::new(0),
            derniere_erreur: Mutex::new(None),
        }
    }

    /// Provisional identity of a model known only by name. `x` and `x:latest`
    /// are the same Ollama tag, so they get the same identity.
    pub fn identite_provisoire(model: &str) -> String {
        format!("emb:{}", Self::nom_normalise(model))
    }

    pub fn nom_normalise(model: &str) -> &str {
        let m = model.trim();
        m.strip_suffix(":latest").unwrap_or(m)
    }

    pub fn with_identite(mut self, identite: impl Into<String>) -> Self {
        self.identite = identite.into();
        self
    }

    pub fn with_calibration(mut self, calibration: Calibration) -> Self {
        self.calibration = calibration;
        self
    }

    /// Wire format detected on the first successful call: "ollama", "openai",
    /// or None before any success.
    pub fn format_detecte(&self) -> Option<&'static str> {
        match self.mode.load(Ordering::Relaxed) {
            MODE_OLLAMA => Some("ollama"),
            MODE_OPENAI => Some("openai"),
            _ => None,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Turns a transport/HTTP outcome into the typed error the vectorizer needs.
    /// 4xx on the request body (400, 413, 422) is the model refusing THIS text;
    /// everything else (unreachable, timeout, 404 unknown model, 5xx) is global.
    /// llama.cpp reports an over-long input as a 500 whose message says so, so
    /// the message is read too.
    fn classer(status: Option<reqwest::StatusCode>, message: String) -> EmbedErreur {
        let bas = message.to_lowercase();
        let trop_long = bas.contains("too large")
            || bas.contains("too long")
            || bas.contains("exceed")
            || bas.contains("context length")
            || bas.contains("input length");
        match status {
            Some(s) if s == reqwest::StatusCode::BAD_REQUEST
                || s == reqwest::StatusCode::PAYLOAD_TOO_LARGE
                || s == reqwest::StatusCode::UNPROCESSABLE_ENTITY =>
            {
                EmbedErreur::Element(message)
            }
            Some(s) if s.is_server_error() && trop_long => EmbedErreur::Element(message),
            _ => EmbedErreur::Indisponible(message),
        }
    }

    async fn poster(&self, chemin: &str, body: serde_json::Value) -> Result<serde_json::Value> {
        let resp = self
            .client
            .post(format!("{}{chemin}", self.url))
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::Error::new(EmbedErreur::Indisponible(e.to_string())))?;
        let status = resp.status();
        let texte = resp
            .text()
            .await
            .map_err(|e| anyhow::Error::new(EmbedErreur::Indisponible(e.to_string())))?;
        if !status.is_success() {
            // Servers answer errors as JSON `{"error": ...}`; keep it short and
            // never echo a whole HTML page into the logs.
            let message = serde_json::from_str::<serde_json::Value>(&texte)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .map(|e| match e.as_str() {
                            Some(s) => s.to_string(),
                            None => e
                                .get("message")
                                .and_then(|m| m.as_str())
                                .map(|m| m.to_string())
                                .unwrap_or_else(|| e.to_string()),
                        })
                })
                .unwrap_or_else(|| texte.chars().take(160).collect());
            return Err(anyhow::Error::new(Self::classer(
                Some(status),
                format!("HTTP {}: {message}", status.as_u16()),
            )));
        }
        serde_json::from_str(&texte).map_err(|e| {
            anyhow::Error::new(EmbedErreur::Indisponible(format!(
                "unexpected response (not JSON): {e}"
            )))
        })
    }

    async fn essayer_ollama(&self, text: &str) -> Result<Vec<f32>> {
        let body = self
            .poster(
                "/api/embed",
                serde_json::json!({ "model": self.model, "input": text }),
            )
            .await?;
        // Recent Ollama format: {"embeddings":[[...]]} ; older: {"embedding":[...]}
        let arr = body["embeddings"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_array())
            .or_else(|| body["embedding"].as_array())
            .ok_or_else(|| {
                anyhow::Error::new(EmbedErreur::Indisponible(
                    "unexpected ollama embed response".into(),
                ))
            })?;
        Ok(arr
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect())
    }

    async fn essayer_openai(&self, text: &str) -> Result<Vec<f32>> {
        let body = self
            .poster(
                "/v1/embeddings",
                serde_json::json!({ "model": self.model, "input": text }),
            )
            .await?;
        let arr = body["data"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|d| d["embedding"].as_array())
            .ok_or_else(|| {
                anyhow::Error::new(EmbedErreur::Indisponible(
                    "unexpected openai embed response".into(),
                ))
            })?;
        Ok(arr
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect())
    }
}

#[async_trait]
impl Embedder for HttpEmbedder {
    fn identite(&self) -> String {
        if self.identite.is_empty() {
            Self::identite_provisoire(&self.model)
        } else {
            self.identite.clone()
        }
    }
    fn modele(&self) -> Option<String> {
        Some(self.model.clone())
    }
    fn calibration(&self) -> Calibration {
        self.calibration
    }
    fn sante(&self) -> SanteEmbedder {
        let succes = self.dernier_succes.load(Ordering::Relaxed);
        let echec = self.dernier_echec.load(Ordering::Relaxed);
        let down = self.down_until.load(Ordering::Relaxed);
        SanteEmbedder {
            pret: if succes == 0 && echec == 0 {
                None
            } else {
                Some(succes >= echec)
            },
            dernier_succes: (succes > 0).then_some(succes),
            dernier_echec: (echec > 0).then_some(echec),
            derniere_erreur: self.derniere_erreur.lock().ok().and_then(|e| e.clone()),
            disjoncteur_jusqua: (down > chrono::Utc::now().timestamp()).then_some(down),
        }
    }
    fn reinitialiser_disjoncteur(&self) {
        self.down_until.store(0, Ordering::Relaxed);
    }
    async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let now = chrono::Utc::now().timestamp();
        if self.down_until.load(Ordering::Relaxed) > now {
            return Err(anyhow::Error::new(EmbedErreur::Indisponible(
                "embedder circuit open (server down, retrying later)".into(),
            )));
        }
        let mode = self.mode.load(Ordering::Relaxed);
        let res = match mode {
            MODE_OLLAMA => self.essayer_ollama(text).await,
            MODE_OPENAI => self.essayer_openai(text).await,
            _ => match self.essayer_ollama(text).await {
                Ok(v) => {
                    self.mode.store(MODE_OLLAMA, Ordering::Relaxed);
                    Ok(v)
                }
                Err(_) => match self.essayer_openai(text).await {
                    Ok(v) => {
                        self.mode.store(MODE_OPENAI, Ordering::Relaxed);
                        Ok(v)
                    }
                    Err(e) => Err(e),
                },
            },
        };
        let res = res.and_then(|v| {
            if v.is_empty() {
                Err(anyhow::Error::new(EmbedErreur::Indisponible(
                    "empty embedding".into(),
                )))
            } else {
                Ok(v)
            }
        });
        match &res {
            Ok(_) => {
                self.down_until.store(0, Ordering::Relaxed);
                self.dernier_succes.store(now, Ordering::Relaxed);
            }
            Err(e) => {
                self.dernier_echec.store(now, Ordering::Relaxed);
                if let Ok(mut d) = self.derniere_erreur.lock() {
                    *d = Some(e.to_string());
                }
                // Only a GLOBAL failure opens the breaker: the server refusing one
                // over-long text says nothing about the next request.
                if matches!(nature_erreur(e), EmbedErreur::Indisponible(_)) {
                    self.down_until
                        .store(now + DISJONCTEUR_SECS, Ordering::Relaxed);
                }
            }
        }
        res
    }
}

/// Embedder via Ollama (kept for API compatibility; prefer [`HttpEmbedder`]).
pub type OllamaEmbedder = HttpEmbedder;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_basique() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
    }

    #[test]
    fn la_calibration_par_defaut_rend_les_seuils_historiques() {
        let c = Calibration::DEFAUT;
        assert!((c.plancher_pertinence() - 0.62).abs() < 1e-4);
        assert!((c.seuil_doublon_meme_noeud() - 0.83).abs() < 1e-4);
        assert!((c.seuil_doublon_domaine() - 0.85).abs() < 1e-4);
        assert!((c.bande_ambigue() - 0.62).abs() < 1e-4);
    }

    #[test]
    fn une_calibration_basse_abaisse_les_seuils_dans_le_meme_rapport() {
        // embeddinggemma as measured: noise 0.22, paraphrase 0.84.
        let c = Calibration { bruit: 0.22, paraphrase: 0.84 };
        assert!(c.plausible());
        let p = c.plancher_pertinence();
        assert!(p > 0.40 && p < 0.46, "{p}");
        assert!(c.seuil_doublon_meme_noeud() < c.seuil_doublon_domaine());
        assert!(!Calibration { bruit: 0.8, paraphrase: 0.85 }.plausible());
        assert!(!Calibration { bruit: f32::NAN, paraphrase: 0.85 }.plausible());
    }

    #[tokio::test]
    async fn disjoncteur_ouvre_apres_echec() {
        // Nothing listens on this port: the first call fails (fast), the second is
        // rejected instantly by the open breaker.
        let e = HttpEmbedder::new("http://127.0.0.1:9", "x");
        assert!(e.embed("test").await.is_err());
        let t0 = std::time::Instant::now();
        assert!(e.embed("test").await.is_err());
        assert!(
            t0.elapsed().as_millis() < 100,
            "breaker must reject instantly"
        );
    }
}
