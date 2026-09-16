//! End-to-end smoke test of the Paradigm bridge over a live local service.
//!
//! Runs the REAL butinage engine (`laruche_butinage::butiner`) through the real
//! `FournisseurParadigm` / `OutilsParadigm` decorators against a running Paradigm
//! service (`paradigm serve`). The language model is replaced by a FIXTURE provider
//! that always answers with the same three-step procedure; tools are mocked. No
//! reflex is trained by hand: the service learns only from what this loop reports.
//!
//! Skipped unless `PARADIGM_SMOKE_URL` is set, so `cargo test` never depends on it.

use async_trait::async_trait;
use laruche_butinage as but;
use laruche_essaim::paradigm_pont::{FournisseurParadigm, OutilsParadigm, ParadigmClient};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

/// FIXTURE stand-in for the LLM: decides from the number of observations so far.
struct FournisseurFixture {
    appels: AtomicUsize,
}

#[async_trait]
impl but::Fournisseur for FournisseurFixture {
    async fn repondre(
        &self,
        messages: &[but::Message],
        _schemas: &[serde_json::Value],
    ) -> Result<but::ReponseModele, but::ErreurFournisseur> {
        self.appels.fetch_add(1, Ordering::SeqCst);
        let observations = messages.iter().filter(|m| m.role == but::Role::Observation).count();
        let appel = match observations {
            0 => but::Appel::nouveau("shell_exec", json!({"command": "pytest -q"})),
            1 => but::Appel::nouveau("file_read", json!({"path": "README.md"})),
            _ => but::Appel::nouveau("mission_accomplie", json!({"resume": "suite verte", "confiance": 0.9})),
        };
        Ok(but::ReponseModele {
            texte: String::new(),
            stop: but::StopReason::Outils,
            appels: vec![appel],
            usage: Some(but::Usage { entree: 150, sortie: 20 }),
            reasoning: None,
            reasoning_model: None,
        })
    }
}

struct OutilsMock;

#[async_trait]
impl but::Outils for OutilsMock {
    async fn executer(&self, appel: &but::Appel) -> but::ResultatOutil {
        match appel.nom.as_str() {
            "shell_exec" => but::ResultatOutil::ok("3 passed in 0.02s"),
            "file_read" => but::ResultatOutil::ok("# README"),
            autre => but::ResultatOutil::echec(format!("outil inconnu: {autre}")),
        }
    }
    fn idempotent(&self, nom: &str) -> bool {
        nom == "file_read"
    }
    fn schemas(&self) -> Vec<serde_json::Value> {
        ["file_read", "shell_exec", "file_write", "task_complete"]
            .iter()
            .map(|n| json!({"name": n, "description": n, "parameters": {"type": "object"}}))
            .collect()
    }
}

fn t0() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

#[tokio::test]
async fn paradigm_bridge_learns_from_the_real_loop_and_takes_over_tool_decisions() {
    let Ok(url) = std::env::var("PARADIGM_SMOKE_URL") else {
        eprintln!("PARADIGM_SMOKE_URL unset: smoke test skipped");
        return;
    };
    let outils = OutilsMock;
    let mut appels_par_mission = Vec::new();
    for mission in 0..24 {
        let four = FournisseurFixture { appels: AtomicUsize::new(0) };
        let client = ParadigmClient::nouveau(url.clone(), format!("smoke-{mission}"));
        let four_p = FournisseurParadigm { inner: &four, client: client.clone() };
        let outils_p = OutilsParadigm { inner: &outils, client: client.clone() };
        let mut carnet = but::Carnet::ouvrir("Run the test suite and report", but::ModeMission::Standard, t0());
        let bilan = but::butiner(
            &mut carnet,
            &but::Reglages::default(),
            &four_p,
            &outils_p,
            &but::Silencieux,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(bilan.fin, but::FinDeVol::Accomplie, "mission {mission} did not complete");
        client.cloturer(&bilan.fin).await;
        appels_par_mission.push(four.appels.load(Ordering::SeqCst));
    }
    eprintln!("fixture LLM calls per mission: {appels_par_mission:?}");
    // Before any reflex exists every decision is deliberative: three fixture calls per mission.
    assert_eq!(appels_par_mission[0], 3);
    // After validated experience accumulates, the two whitelisted tool decisions move to the
    // reflex and only the mission end (never observed as a tool) still needs the model.
    let dernieres = &appels_par_mission[appels_par_mission.len() - 3..];
    assert!(
        dernieres.iter().all(|n| *n < 3),
        "no reflex takeover observed in the last missions: {dernieres:?}"
    );
    assert!(dernieres.iter().any(|n| *n == 1), "expected missions with a single model call: {dernieres:?}");
}
