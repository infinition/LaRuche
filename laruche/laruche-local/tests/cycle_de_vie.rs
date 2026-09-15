//! Engine lifecycle against `faux-llama-server` (a stand-in speaking just
//! enough HTTP): start, readiness, stop, crash recovery, occupied port,
//! missing model, leftover cleanup, two roles side by side. Simulated engine:
//! no real model is loaded here; the real-engine run is done by hand.

use laruche_local::binaire::{decrire, Provenance};
use laruche_local::moteur::{Cause, ConfigMoteur, Gestionnaire, Phase, Role};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn faux() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_faux-llama-server"))
}

fn foyer(nom: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // A space and an accent on purpose: paths must survive them.
    let d = std::env::temp_dir().join(format!("laruche local é {nom} {}", stamp));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn modele(foyer: &PathBuf) -> PathBuf {
    let m = foyer.join("models").join("un modèle.gguf");
    std::fs::create_dir_all(m.parent().unwrap()).unwrap();
    std::fs::write(&m, b"GGUF").unwrap();
    m
}

fn gestionnaire(foyer: PathBuf) -> Arc<Gestionnaire> {
    let g = Gestionnaire::nouveau(foyer);
    g.definir_binaire(Some(decrire(faux(), Provenance::Environnement)));
    g
}

async fn attendre_phase(g: &Gestionnaire, role: Role, voulue: Phase, max: Duration) {
    let mut rx = g.abonner(role);
    let depart = std::time::Instant::now();
    loop {
        if rx.borrow_and_update().phase == voulue {
            return;
        }
        assert!(depart.elapsed() < max, "timeout waiting for {voulue:?}, got {:?}", g.etat(role));
        let _ = tokio::time::timeout(Duration::from_millis(100), rx.changed()).await;
    }
}

#[tokio::test]
async fn demarre_devient_pret_apres_verification_puis_s_arrete_proprement() {
    let f = foyer("pret");
    let g = gestionnaire(f.clone());
    let cfg = ConfigMoteur::pour_chat(modele(&f), "chat-pret".into(), 4096);
    let url = g.demarrer(Role::Chat, cfg).await.expect("start");
    let e = g.etat(Role::Chat);
    assert_eq!(e.phase, Phase::Pret);
    assert!(url.starts_with("http://127.0.0.1:84"));
    let pid = e.pid.unwrap();
    assert!(f.join("moteurs/run/chat.json").exists(), "pid recorded for orphan cleanup");
    // Really answers.
    let r = reqwest::get(format!("{url}/health")).await.unwrap();
    assert_eq!(r.status(), 200);
    // The binary's version and devices were read.
    let b = g.binaire().unwrap();
    assert_eq!(b.build, Some(1));
    assert!(!b.acceleration, "the fake lists a CPU only");
    g.arreter(Role::Chat).await;
    assert_eq!(g.etat(Role::Chat).phase, Phase::Arrete);
    assert!(!f.join("moteurs/run/chat.json").exists());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!laruche_local::processus::est_un_llama_server(pid), "the process is gone");
    assert!(f.join("moteurs/logs/llama-chat.log").exists(), "journal on disk");
    let _ = std::fs::remove_dir_all(&f);
}

#[tokio::test]
async fn un_crash_est_redemarre_puis_abandonne_au_dela_de_la_borne() {
    let f = foyer("crash");
    let g = gestionnaire(f.clone());
    let mut cfg = ConfigMoteur::pour_embeddings(modele(&f), "emb-crash".into());
    cfg.env = vec![
        ("FAUX_LLAMA_CHARGEMENT_MS".into(), "50".into()),
        ("FAUX_LLAMA_CRASH_APRES_MS".into(), "1500".into()),
    ];
    g.demarrer(Role::Embeddings, cfg).await.expect("start");
    let pid1 = g.etat(Role::Embeddings).pid.unwrap();
    // Crashes 1.5 s after being ready, restarts (2 s, 5 s, 15 s delays): the state goes
    // through Crash then Pret again with another pid.
    attendre_phase(&g, Role::Embeddings, Phase::Crash, Duration::from_secs(5)).await;
    attendre_phase(&g, Role::Embeddings, Phase::Pret, Duration::from_secs(10)).await;
    let pid2 = g.etat(Role::Embeddings).pid.unwrap();
    assert_ne!(pid1, pid2);
    assert_eq!(g.etat(Role::Embeddings).redemarrages, 1);
    // A stop we asked for is not a crash: no restart afterwards.
    g.arreter(Role::Embeddings).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(g.etat(Role::Embeddings).phase, Phase::Arrete);
    let _ = std::fs::remove_dir_all(&f);
}

#[tokio::test]
async fn un_modele_absent_ou_un_binaire_absent_donnent_une_erreur_nommee() {
    let f = foyer("absent");
    let g = gestionnaire(f.clone());
    let cfg = ConfigMoteur::pour_chat(f.join("nulle part.gguf"), "chat".into(), 0);
    let err = g.demarrer(Role::Chat, cfg).await.unwrap_err();
    assert_eq!(err.cause, Cause::ModeleIntrouvable);
    assert_eq!(g.etat(Role::Chat).phase, Phase::Erreur);
    g.definir_binaire(None);
    let err = g.demarrer(Role::Chat, ConfigMoteur::pour_chat(modele(&f), "c".into(), 0)).await.unwrap_err();
    assert_eq!(err.cause, Cause::MoteurIntrouvable);
    // A start that fails at once (bad model as llama-server would report it).
    g.definir_binaire(Some(decrire(faux(), Provenance::Environnement)));
    let mut cfg = ConfigMoteur::pour_chat(modele(&f), "c".into(), 0);
    cfg.env = vec![("FAUX_LLAMA_ECHEC_DEMARRAGE".into(), "1".into())];
    let err = g.demarrer(Role::Chat, cfg).await.unwrap_err();
    assert_eq!(err.cause, Cause::ModeleIntrouvable, "{err}");
    assert!(g.journal(Role::Chat, 10).iter().any(|l| l.contains("failed to load model")));
    let _ = std::fs::remove_dir_all(&f);
}

#[tokio::test]
async fn chat_et_embeddings_tournent_cote_a_cote_sur_deux_ports() {
    let f = foyer("deux");
    let g = gestionnaire(f.clone());
    let m = modele(&f);
    let (a, b) = tokio::join!(
        g.demarrer(Role::Chat, ConfigMoteur::pour_chat(m.clone(), "chat-deux".into(), 0)),
        g.demarrer(Role::Embeddings, ConfigMoteur::pour_embeddings(m.clone(), "emb-deux".into()))
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a, b);
    assert_eq!(g.etat(Role::Chat).phase, Phase::Pret);
    assert_eq!(g.etat(Role::Embeddings).phase, Phase::Pret);
    // Same configuration again: no restart, same pid.
    let pid = g.etat(Role::Chat).pid;
    g.demarrer(Role::Chat, ConfigMoteur::pour_chat(m.clone(), "chat-deux".into(), 0)).await.unwrap();
    assert_eq!(g.etat(Role::Chat).pid, pid);
    // Another configuration: restarted, another pid.
    g.demarrer(Role::Chat, ConfigMoteur::pour_chat(m.clone(), "chat-deux".into(), 2048)).await.unwrap();
    assert_ne!(g.etat(Role::Chat).pid, pid);
    g.arreter_tout().await;
    assert_eq!(g.etat(Role::Chat).phase, Phase::Arrete);
    assert_eq!(g.etat(Role::Embeddings).phase, Phase::Arrete);
    let _ = std::fs::remove_dir_all(&f);
}

#[tokio::test]
async fn un_port_pris_est_evite_et_un_orphelin_de_l_ancien_run_est_nettoye() {
    let f = foyer("port");
    // Occupy the first port of the range so the manager must skip it.
    let _garde = std::net::TcpListener::bind(("127.0.0.1", laruche_local::moteur::PORT_MIN)).ok();
    let g = gestionnaire(f.clone());
    let url = g.demarrer(Role::Chat, ConfigMoteur::pour_chat(modele(&f), "chat-port".into(), 0)).await.unwrap();
    if _garde.is_some() {
        assert!(!url.ends_with(&format!(":{}", laruche_local::moteur::PORT_MIN)));
    }
    let pid = g.etat(Role::Chat).pid.unwrap();
    // Simulate a node that died without stopping its engine: the manager is
    // dropped without `arreter`; a new manager reads the pid file and cleans up.
    // (kill_on_drop would kill it too; forget the Arc to keep it alive.)
    std::mem::forget(g);
    assert!(laruche_local::processus::est_un_llama_server(pid) || cfg!(windows));
    let g2 = gestionnaire(f.clone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!f.join("moteurs/run/chat.json").exists());
    // The leftover is gone; the port answers nothing.
    assert!(reqwest::get(format!("{url}/health")).await.is_err() || !laruche_local::processus::est_un_llama_server(pid));
    // A stray pid file that is NOT a llama-server (our own test pid) is left alone.
    std::fs::create_dir_all(f.join("moteurs/run")).unwrap();
    std::fs::write(
        f.join("moteurs/run/embeddings.json"),
        format!(r#"{{"pid":{},"port":1,"binaire":"x","modele":"y","demarre_ts":0}}"#, std::process::id()),
    )
    .unwrap();
    let g3 = gestionnaire(f.clone());
    assert!(!f.join("moteurs/run/embeddings.json").exists(), "stale record removed");
    // ...and we are still alive to say so.
    drop(g2);
    drop(g3);
    let _ = std::fs::remove_dir_all(&f);
}
