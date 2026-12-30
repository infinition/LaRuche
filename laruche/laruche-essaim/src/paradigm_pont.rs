//! Paradigm bridge: a procedural-memory layer consulted before each model call.
//!
//! Paradigm (a separate local service) is asked, from the structured state of the
//! butinage, whether a trusted compiled reflex can decide the next tool call. If it
//! can, the model is not called for that decision. Otherwise the wrapped provider
//! answers exactly as before. After every tool execution the verified result is
//! reported back so Paradigm can learn from validated deliberative experience only.
//!
//! Two invariants come from the Paradigm experiments and must hold here:
//! 1. Paradigm only ever learns from `observe` calls carrying a verified result and
//!    from missions closed with a verified end. It never learns from a bare model
//!    action.
//! 2. Paradigm may answer "deliberate" for a state its reflex could handle. That is a
//!    normal result, not an error: capability is not authorization.
//!
//! The bridge fails open: any transport error, timeout or malformed answer means the
//! model decides, exactly as if Paradigm were absent. Enabled only when
//! `LARUCHE_PARADIGM_URL` is set (for example `http://127.0.0.1:8765`).

use async_trait::async_trait;
use laruche_butinage as but;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the provider decorator hands to the tool decorator for the next observation.
#[derive(Debug, Clone)]
struct Suspens {
    source: &'static str,
    usage: Option<Value>,
}

/// HTTP client for one mission (one Paradigm session).
#[derive(Debug, Clone)]
pub struct ParadigmClient {
    base: String,
    session: String,
    /// Working directory of the mission, so equivalent command phrasings canonicalize.
    workspace: Option<String>,
    http: reqwest::Client,
    suspens: Arc<Mutex<Option<Suspens>>>,
}

impl ParadigmClient {
    /// The local service is discovered by default. An explicitly empty URL disables it.
    pub fn service_url() -> Option<String> {
        let base = std::env::var("LARUCHE_PARADIGM_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8765".to_string());
        let base = base.trim().trim_end_matches('/');
        if base.is_empty() { return None; }
        Some(base.to_string())
    }

    pub fn depuis_env(session: impl Into<String>, workspace: Option<String>) -> Option<Self> {
        let base = Self::service_url()?;
        let mut client = Self::nouveau(base, session);
        client.workspace = workspace;
        Some(client)
    }

    pub fn nouveau(base: impl Into<String>, session: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_millis(1500))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base: base.into(),
            session: session.into(),
            workspace: None,
            http,
            suspens: Arc::new(Mutex::new(None)),
        }
    }

    async fn post(&self, chemin: &str, corps: Value) -> Option<Value> {
        let url = format!("{}{}", self.base, chemin);
        let reponse = self.http.post(&url).json(&corps).send().await.ok()?;
        if !reponse.status().is_success() {
            return None;
        }
        reponse.json::<Value>().await.ok()
    }

    /// Compact, provider-neutral view of the conversation: role, truncated text, tool name.
    /// Attachments and images are deliberately dropped; the reflex state is structural.
    fn messages_legers(messages: &[but::Message]) -> Vec<Value> {
        messages
            .iter()
            .map(|m| {
                let mut contenu = m.contenu.clone();
                if contenu.len() > 2000 {
                    let mut fin = 2000;
                    while !contenu.is_char_boundary(fin) {
                        fin -= 1;
                    }
                    contenu.truncate(fin);
                }
                json!({
                    "role": serde_json::to_value(m.role).unwrap_or(Value::Null),
                    "contenu": contenu,
                    "outil": m.outil,
                    "interne": m.interne,
                    "contenu_tronque": m.contenu.len() > 2000,
                })
            })
            .collect()
    }

    /// Ask Paradigm for a trusted reflex call. `None` means deliberate.
    async fn decider(&self, messages: &[but::Message], schemas: &[Value]) -> Option<but::Appel> {
        let corps = json!({
            "session": self.session,
            "workspace": self.workspace,
            "messages": Self::messages_legers(messages),
            "schemas": schemas,
        });
        let reponse = self.post("/v1/laruche/decide", corps).await?;
        if reponse["decision"]["source"].as_str()? != "reflex" {
            return None;
        }
        let appel = reponse.get("appel")?;
        let nom = appel["nom"].as_str()?.to_string();
        let args = appel.get("args").cloned().unwrap_or(json!({}));
        Some(but::Appel::nouveau(nom, args))
    }

    async fn observer(&self, appel: &but::Appel, resultat: &but::ResultatOutil, suspens: Option<Suspens>) {
        // Keep both ends of a long output: test summaries sit at the end, errors at the start.
        let sortie = if resultat.sortie.len() > 1600 {
            let mut debut = 800;
            while !resultat.sortie.is_char_boundary(debut) {
                debut -= 1;
            }
            let mut queue = resultat.sortie.len() - 800;
            while !resultat.sortie.is_char_boundary(queue) {
                queue += 1;
            }
            format!("{}\n...\n{}", &resultat.sortie[..debut], &resultat.sortie[queue..])
        } else {
            resultat.sortie.clone()
        };
        let (source, usage) = match suspens {
            Some(s) => (s.source, s.usage),
            None => ("deliberative", None),
        };
        let corps = json!({
            "session": self.session,
            "appel": {"id": appel.id, "nom": appel.nom, "args": appel.args},
            // The number of images is the verifiable postcondition of a capture.
            "result": {"ok": resultat.ok, "sortie": sortie, "incertain": resultat.incertain, "images": resultat.images.len()},
            "source": source,
            "usage": usage,
        });
        let _ = self.post("/v1/laruche/observe", corps).await;
    }

    /// Close the Paradigm episode with the verified mission end.
    pub async fn cloturer(&self, fin: &but::FinDeVol) {
        let nom = match fin {
            but::FinDeVol::Accomplie => "Accomplie",
            but::FinDeVol::Plafond => "Plafond",
            but::FinDeVol::Erreur(_) => "Erreur",
            but::FinDeVol::Interrompue => "Interrompue",
            but::FinDeVol::Clarification(_) => "Clarification",
            but::FinDeVol::AttenteEvenement(_) => "AttenteEvenement",
            but::FinDeVol::BoucleSterile(_) => "BoucleSterile",
            but::FinDeVol::Escalade(_) => "Escalade",
            but::FinDeVol::Budget => "Budget",
        };
        let corps = json!({"session": self.session, "fin": nom});
        let _ = self.post("/v1/laruche/close", corps).await;
    }
}

/// Provider decorator: reflex first, model otherwise.
pub struct FournisseurParadigm<'a> {
    pub inner: &'a dyn but::Fournisseur,
    pub client: ParadigmClient,
}

#[async_trait]
impl but::Fournisseur for FournisseurParadigm<'_> {
    fn tokens_consommees(&self) -> u64 {
        self.inner.tokens_consommees()
    }

    async fn repondre(
        &self,
        messages: &[but::Message],
        schemas: &[Value],
    ) -> Result<but::ReponseModele, but::ErreurFournisseur> {
        if let Some(appel) = self.client.decider(messages, schemas).await {
            *self.client.suspens.lock().unwrap() = Some(Suspens { source: "reflex", usage: None });
            return Ok(but::ReponseModele {
                texte: String::new(),
                stop: but::StopReason::Outils,
                appels: vec![appel],
                usage: None,
                reasoning: None,
                reasoning_model: None,
            });
        }
        let debut = Instant::now();
        let reponse = self.inner.repondre(messages, schemas).await?;
        let latence = debut.elapsed().as_millis() as u64;
        let usage = reponse.usage.map(|u| json!({"entree": u.entree, "sortie": u.sortie, "latency_ms": latence}));
        // Une reponse est comptee des qu elle revient, qu elle porte du texte,
        // un appel d outil ou plusieurs: c est le tour qui compte, pas ce qu il
        // contient. Le fournisseur ne rapporte pas toujours son usage; on
        // envoie alors la seule latence, qui est mesuree ici.
        let compte = usage.clone().unwrap_or_else(|| json!({"latency_ms": latence}));
        // Une panne de telemetrie ne doit pas casser une deliberation, mais
        // elle ne doit pas non plus disparaitre: sans cette trace, le comptage
        // cote Paradigm devenait faux en silence.
        if self
            .client
            .post(
                "/v1/laruche/model-response",
                json!({
                    "session": self.client.session,
                    "usage": compte,
                }),
            )
            .await
            .is_none()
        {
            tracing::warn!(
                session = %self.client.session,
                "Paradigm: reponse non comptabilisee, le total sera sous-evalue"
            );
        }
        *self.client.suspens.lock().unwrap() = Some(Suspens { source: "deliberative", usage });
        Ok(reponse)
    }
}

/// Tool decorator: execute exactly as before, then report the verified result.
pub struct OutilsParadigm<'a> {
    pub inner: &'a dyn but::Outils,
    pub client: ParadigmClient,
}

#[async_trait]
impl but::Outils for OutilsParadigm<'_> {
    async fn executer(&self, appel: &but::Appel) -> but::ResultatOutil {
        let resultat = self.inner.executer(appel).await;
        let suspens = self.client.suspens.lock().unwrap().take();
        self.client.observer(appel, &resultat, suspens).await;
        resultat
    }
    fn idempotent(&self, nom: &str) -> bool {
        self.inner.idempotent(nom)
    }
    fn idempotent_pour_vigie(&self, appel: &but::Appel) -> bool {
        self.inner.idempotent_pour_vigie(appel)
    }
    fn concurrence_sure(&self, appel: &but::Appel) -> bool {
        self.inner.concurrence_sure(appel)
    }
    fn timeout_secs(&self, nom: &str) -> Option<u64> {
        self.inner.timeout_secs(nom)
    }
    fn est_web(&self, appel: &but::Appel) -> bool {
        self.inner.est_web(appel)
    }
    fn poids_web(&self, appel: &but::Appel) -> usize {
        self.inner.poids_web(appel)
    }
    fn schemas(&self) -> Vec<Value> {
        self.inner.schemas()
    }
    fn nouvelles_capacites(&self) -> Option<String> {
        self.inner.nouvelles_capacites()
    }
}
