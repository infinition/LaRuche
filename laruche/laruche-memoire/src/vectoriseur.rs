//! Background vectorizer: keeps every memory embedded, continuously.
//!
//! Replaces the one-shot catch-up (20 s after boot, 500 items, stop at the
//! first failure) with a task that owns the whole job:
//!
//! - works through EVERY eligible item, in bounded batches, memories first and
//!   system projections after;
//! - is woken by the backend (a write without vector, a model change, a retry)
//!   and by its own bounded backoff after an outage (5 s doubling to 5 min), so
//!   the memory catches up when the embedding server comes back without anyone
//!   restarting LaRuche or opening the Memory page;
//! - never holds the SQLite lock across a network call, never blocks a write;
//! - tells one row refused by the model (recorded, skipped) from a global
//!   outage (everything paused, retried later);
//! - publishes its state on a `watch` channel: the interface, the API and the
//!   event stream read the same numbers, counted in the database, never guessed.
//!
//! Races are settled at write-back by [`SqliteBackend::enregistrer_vecteur`]:
//! a vector is kept only if content, status, identity and generation are still
//! the ones it was computed for. The loop merely notices a generation change
//! early to drop a batch it knows is dead.

use crate::embed::{EmbedErreur, Embedder, SanteEmbedder};
use crate::sqlite::{ComptesEmbeddings, ElementAVectoriser, SqliteBackend};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// What the vectorizer is doing, as a word the interface maps to a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// No embedding model configured: keyword search only, nothing to do.
    SansEmbedder,
    /// Nothing eligible in the memory yet.
    Vide,
    /// Every eligible item carries a current vector.
    AJour,
    /// Working through a batch right now.
    EnCours,
    /// Service down: paused, a retry is scheduled (`prochaine_tentative_ts`).
    Indisponible,
    /// Nothing left to try automatically, but some items were refused by the
    /// model: needs a look (the retry action clears them).
    Erreurs,
    /// Stopped for good (shutdown).
    Arrete,
}

/// Availability of the embedding SERVICE, distinct from data coverage: a
/// memory can be 100% vectorized while the server is stopped, and then a new
/// question cannot be embedded, so semantic recall is off for that question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Moteur {
    Pret,
    Indisponible,
    Inconnu,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct EtatEmbeddings {
    pub phase: Phase,
    pub moteur: Moteur,
    /// Last failure message, for the diagnostic pane (never the primary text).
    pub moteur_detail: Option<String>,
    /// Epoch seconds of the last real contact with the service (success or failure).
    pub moteur_verifie_ts: Option<i64>,
    pub modele: Option<String>,
    pub identite: Option<String>,
    #[serde(flatten)]
    pub comptes: ComptesEmbeddings,
    pub en_attente: u64,
    /// 0..=100, from the counts; 100 when there is nothing to vectorize.
    pub couverture_pct: u32,
    /// Items per second, measured on this run (None until measured).
    pub debit_par_s: Option<f32>,
    /// `en_attente / debit`, an ESTIMATE from the measured rate (None until measured).
    pub restant_estime_s: Option<u64>,
    /// When the next automatic retry fires, while `Indisponible`.
    pub prochaine_tentative_ts: Option<i64>,
    /// Consecutive global failures, to explain the backoff.
    pub echecs_consecutifs: u32,
    pub generation: u64,
    pub maj_ts: i64,
}

impl EtatEmbeddings {
    fn initial() -> Self {
        Self {
            phase: Phase::Vide,
            moteur: Moteur::Inconnu,
            moteur_detail: None,
            moteur_verifie_ts: None,
            modele: None,
            identite: None,
            comptes: ComptesEmbeddings::default(),
            en_attente: 0,
            couverture_pct: 100,
            debit_par_s: None,
            restant_estime_s: None,
            prochaine_tentative_ts: None,
            echecs_consecutifs: 0,
            generation: 0,
            maj_ts: now(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OptionsVectoriseur {
    /// Items read from the base per pass.
    pub taille_lot: usize,
    /// Concurrent embed calls within a batch (2: enough to hide latency,
    /// small enough not to starve the chat on the same server).
    pub parallelisme: usize,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
}

impl Default for OptionsVectoriseur {
    fn default() -> Self {
        Self {
            taille_lot: 32,
            parallelisme: 2,
            backoff_min: Duration::from_secs(5),
            backoff_max: Duration::from_secs(300),
        }
    }
}

pub struct Vectoriseur {
    backend: Arc<SqliteBackend>,
    etat: watch::Sender<EtatEmbeddings>,
    reveil: Arc<tokio::sync::Notify>,
    arret: AtomicBool,
    reprise: AtomicBool,
    options: OptionsVectoriseur,
    /// Health as last observed by THIS task or a probe, kept beside the
    /// embedder's own view so a service check can be forced from the API.
    derniere_sante: Mutex<Option<SanteEmbedder>>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Vectoriseur {
    /// Spawns the background task. Needs a Tokio runtime.
    pub fn lancer(backend: Arc<SqliteBackend>, options: OptionsVectoriseur) -> Arc<Self> {
        let (tx, _rx) = watch::channel(EtatEmbeddings::initial());
        let ceci = Arc::new(Self {
            reveil: backend.reveil(),
            backend,
            etat: tx,
            arret: AtomicBool::new(false),
            reprise: AtomicBool::new(false),
            options,
            derniere_sante: Mutex::new(None),
        });
        let boucle = ceci.clone();
        tokio::spawn(async move { boucle.tourner().await });
        ceci
    }

    pub fn etat(&self) -> EtatEmbeddings {
        self.etat.borrow().clone()
    }

    /// The backend it keeps vectorized (to change its embedder, read its identity).
    pub fn backend(&self) -> Arc<SqliteBackend> {
        self.backend.clone()
    }

    pub fn abonner(&self) -> watch::Receiver<EtatEmbeddings> {
        self.etat.subscribe()
    }

    /// Wakes the loop (a write landed without a vector, the model changed).
    pub fn reveiller(&self) {
        self.reveil.notify_one();
    }

    /// The user's "retry": clears item errors, closes the breaker, forgets the
    /// backoff, and runs a pass now.
    pub fn reprendre(&self) {
        self.reprise.store(true, Ordering::SeqCst);
        self.reveil.notify_one();
    }

    /// Items the model refused, for the diagnostic pane.
    pub fn erreurs(&self, limite: usize) -> Vec<serde_json::Value> {
        self.backend.erreurs_embeddings(limite)
    }

    /// Graceful stop: the current batch's in-flight calls finish or are
    /// dropped, nothing is written afterwards.
    pub fn arreter(&self) {
        self.arret.store(true, Ordering::SeqCst);
        self.reveil.notify_one();
    }

    /// Asks the service for one tiny vector, right now, and publishes the
    /// answer. For the interface's "is semantic search available?" line when
    /// the loop has been idle (nothing pending) and its last contact is old.
    pub async fn verifier_moteur(&self) -> Moteur {
        let Some(embedder) = self.backend.embedder_courant() else {
            return Moteur::Inconnu;
        };
        embedder.reinitialiser_disjoncteur();
        let moteur = match embedder.embed("ping").await {
            Ok(_) => Moteur::Pret,
            Err(_) => Moteur::Indisponible,
        };
        self.publier_sante(&*embedder, moteur);
        if moteur == Moteur::Pret && self.etat().phase == Phase::Indisponible {
            // Back up: no need to wait for the scheduled retry.
            self.reveil.notify_one();
        }
        moteur
    }

    fn publier_sante(&self, embedder: &dyn Embedder, moteur: Moteur) {
        let sante = embedder.sante();
        if let Ok(mut d) = self.derniere_sante.lock() {
            *d = Some(sante.clone());
        }
        self.etat.send_modify(|e| {
            e.moteur = moteur;
            e.moteur_detail = match moteur {
                Moteur::Pret => None,
                _ => sante.derniere_erreur.clone(),
            };
            e.moteur_verifie_ts = sante.dernier_succes.max(sante.dernier_echec);
            e.maj_ts = now();
        });
    }

    /// Recounts from the base and republishes (phase and engine untouched).
    fn publier_comptes(&self, comptes: ComptesEmbeddings) {
        let en_attente = comptes.en_attente();
        let pct = (comptes.vectorises * 100)
            .checked_div(comptes.eligibles)
            .map(|p| p as u32)
            .unwrap_or(100);
        self.etat.send_modify(|e| {
            e.comptes = comptes;
            e.en_attente = en_attente;
            e.couverture_pct = pct;
            e.maj_ts = now();
        });
    }

    async fn tourner(self: Arc<Self>) {
        let mut backoff = self.options.backoff_min;
        let mut echecs: u32 = 0;
        // Throughput: items completed over the active time of this run.
        let mut debit: Option<f32> = None;
        // Log transitions only: an outage is one line, its end one line.
        let mut panne_journalisee = false;

        loop {
            if self.arret.load(Ordering::SeqCst) {
                self.etat.send_modify(|e| {
                    e.phase = Phase::Arrete;
                    e.maj_ts = now();
                });
                return;
            }
            let Some(embedder) = self.backend.embedder_courant() else {
                // Counts first, phase after, in one publication: a reader
                // seeing the phase must see the numbers that go with it.
                self.publier_comptes(self.backend.comptes_embeddings());
                self.etat.send_modify(|e| {
                    e.phase = Phase::SansEmbedder;
                    e.moteur = Moteur::Inconnu;
                    e.modele = None;
                    e.identite = None;
                    e.prochaine_tentative_ts = None;
                    e.maj_ts = now();
                });
                self.reveil.notified().await;
                continue;
            };
            let generation = self.backend.generation();
            let Some(identite) = self.backend.identite_courante() else {
                self.reveil.notified().await;
                continue;
            };
            self.etat.send_modify(|e| {
                if e.generation != generation {
                    // New model: previous rate and failures mean nothing now.
                    e.debit_par_s = None;
                    e.restant_estime_s = None;
                    e.echecs_consecutifs = 0;
                }
                e.generation = generation;
                e.modele = embedder.modele();
                e.identite = Some(identite.clone());
            });
            if self.reprise.swap(false, Ordering::SeqCst) {
                let n = self.backend.reinitialiser_erreurs_embeddings();
                embedder.reinitialiser_disjoncteur();
                backoff = self.options.backoff_min;
                echecs = 0;
                if n > 0 {
                    tracing::info!(items = n, "memory embeddings: retrying refused items");
                }
            }

            let comptes = self.backend.comptes_embeddings();
            self.publier_comptes(comptes.clone());
            let lot = self.backend.lot_a_vectoriser(self.options.taille_lot);
            if lot.is_empty() {
                let phase = if comptes.eligibles == 0 && comptes.projections_total == 0 {
                    Phase::Vide
                } else if comptes.en_erreur > 0 {
                    Phase::Erreurs
                } else {
                    Phase::AJour
                };
                self.etat.send_modify(|e| {
                    e.phase = phase;
                    e.prochaine_tentative_ts = None;
                    e.restant_estime_s = None;
                    e.maj_ts = now();
                });
                self.reveil.notified().await;
                continue;
            }

            self.etat.send_modify(|e| {
                e.phase = Phase::EnCours;
                e.prochaine_tentative_ts = None;
                e.maj_ts = now();
            });
            let depart = Instant::now();
            let issue = self
                .traiter_lot(&embedder, &identite, generation, lot)
                .await;
            let duree = depart.elapsed().as_secs_f32().max(0.001);

            match issue {
                IssueLot::Ok { faits } => {
                    if echecs > 0 || panne_journalisee {
                        tracing::info!("memory embeddings: service back, resuming");
                    }
                    echecs = 0;
                    panne_journalisee = false;
                    backoff = self.options.backoff_min;
                    if faits > 0 {
                        let mesure = faits as f32 / duree;
                        debit = Some(match debit {
                            Some(d) => 0.7 * d + 0.3 * mesure,
                            None => mesure,
                        });
                    }
                    self.publier_sante(&*embedder, Moteur::Pret);
                    let comptes = self.backend.comptes_embeddings();
                    let en_attente = comptes.en_attente();
                    self.publier_comptes(comptes);
                    self.etat.send_modify(|e| {
                        e.debit_par_s = debit;
                        e.restant_estime_s = debit
                            .filter(|d| *d > 0.0)
                            .map(|d| (en_attente as f32 / d).ceil() as u64);
                        e.echecs_consecutifs = 0;
                    });
                    // Let writes and recalls through between two batches.
                    tokio::task::yield_now().await;
                }
                IssueLot::Perime => {
                    // Model changed under us: loop around, the new generation
                    // recounts and starts over.
                    continue;
                }
                IssueLot::Indisponible(message) => {
                    echecs += 1;
                    if !panne_journalisee {
                        tracing::warn!(
                            erreur = %message,
                            "memory embeddings: service unavailable, will retry with backoff"
                        );
                        panne_journalisee = true;
                    }
                    self.publier_sante(&*embedder, Moteur::Indisponible);
                    let prochaine = now() + backoff.as_secs() as i64;
                    self.etat.send_modify(|e| {
                        e.phase = Phase::Indisponible;
                        e.moteur_detail = Some(message.clone());
                        e.prochaine_tentative_ts = Some(prochaine);
                        e.echecs_consecutifs = echecs;
                        e.restant_estime_s = None;
                        e.maj_ts = now();
                    });
                    // Sleep, unless woken early: a retry from the user, a model
                    // change, or a probe that saw the service back. A plain
                    // write does wake us too, which costs one bounded attempt.
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => {}
                        _ = self.reveil.notified() => {}
                    }
                    backoff = (backoff * 2).min(self.options.backoff_max);
                    // The breaker would refuse the retry we just waited for.
                    embedder.reinitialiser_disjoncteur();
                }
            }
        }
    }

    /// Embeds one batch with bounded concurrency, writes back each result under
    /// the guards, stops at the first global failure.
    async fn traiter_lot(
        &self,
        embedder: &Arc<dyn Embedder>,
        identite: &str,
        generation: u64,
        lot: Vec<ElementAVectoriser>,
    ) -> IssueLot {
        let mut faits = 0usize;
        let mut file = lot.into_iter();
        let mut en_vol = tokio::task::JoinSet::new();
        let lancer = |set: &mut tokio::task::JoinSet<(ElementAVectoriser, anyhow::Result<Vec<f32>>)>,
                      element: ElementAVectoriser| {
            let emb = embedder.clone();
            set.spawn(async move {
                let r = embed_avec_troncature(&*emb, &element.content).await;
                (element, r)
            });
        };
        for _ in 0..self.options.parallelisme.max(1) {
            if let Some(el) = file.next() {
                lancer(&mut en_vol, el);
            }
        }
        let mut panne: Option<String> = None;
        while let Some(fini) = en_vol.join_next().await {
            let Ok((element, resultat)) = fini else {
                continue;
            };
            if self.arret.load(Ordering::SeqCst) || self.backend.generation() != generation {
                return IssueLot::Perime;
            }
            match resultat {
                Ok(v) => {
                    if faits == 0 && self.etat.borrow().moteur != Moteur::Pret {
                        // First answer of the batch: the service is back, say so
                        // now rather than at the end of a long batch.
                        self.publier_sante(&**embedder, Moteur::Pret);
                    }
                    if self
                        .backend
                        .enregistrer_vecteur(&element, identite, generation, &v)
                    {
                        faits += 1;
                    }
                    // Progress is counted, not guessed: republish from the base
                    // every few items so the bar moves with real numbers.
                    if faits.is_multiple_of(8) {
                        self.publier_comptes(self.backend.comptes_embeddings());
                    }
                }
                Err(e) => match crate::embed::nature_erreur(&e) {
                    EmbedErreur::Element(m) => {
                        tracing::debug!(item = element.id, erreur = %m, "memory embeddings: item refused");
                        self.backend.noter_echec_element(element.id, &m);
                    }
                    EmbedErreur::Indisponible(m) => {
                        if panne.is_none() {
                            panne = Some(m);
                        }
                        // Do not feed the queue further; drain what is in flight.
                        continue;
                    }
                },
            }
            if panne.is_none() {
                if let Some(el) = file.next() {
                    lancer(&mut en_vol, el);
                }
            }
        }
        match panne {
            Some(m) => IssueLot::Indisponible(m),
            None => IssueLot::Ok { faits },
        }
    }
}

enum IssueLot {
    Ok { faits: usize },
    Perime,
    Indisponible(String),
}

/// Embeds the text; when the model refuses it for its LENGTH (context or
/// batch), retries with its beginning, twice shorter each time. A vector of
/// the first paragraphs beats no vector at all for recall; the stored text
/// is untouched. Any other refusal is returned as is.
async fn embed_avec_troncature(embedder: &dyn Embedder, texte: &str) -> anyhow::Result<Vec<f32>> {
    let mut essai = texte.to_string();
    let mut derniere: Option<anyhow::Error> = None;
    for limite in [usize::MAX, 8000usize, 4000, 2000, 1000] {
        if limite != usize::MAX {
            if texte.chars().count() <= limite {
                continue; // already shorter: the refusal was not about length
            }
            essai = texte.chars().take(limite).collect();
        }
        match embedder.embed(&essai).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                let trop_long = match crate::embed::nature_erreur(&e) {
                    EmbedErreur::Element(m) => {
                        let b = m.to_lowercase();
                        b.contains("too large") || b.contains("too long") || b.contains("exceed") || b.contains("context")
                    }
                    EmbedErreur::Indisponible(_) => false,
                };
                if !trop_long {
                    return Err(e);
                }
                derniere = Some(e);
            }
        }
    }
    Err(derniere.unwrap_or_else(|| anyhow::anyhow!("embedding refused")))
}
