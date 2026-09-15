//! Real engine, real model: runs only when `LARUCHE_TEST_GGUF` points at a
//! GGUF and a `llama-server` is found (PATH, or `LARUCHE_LLAMA_SERVER`).
//! Ignored by default so CI without an engine stays green.
//!
//!   LARUCHE_TEST_GGUF=/chemin/modele.gguf cargo test -p laruche-local --test moteur_reel -- --ignored

use laruche_local::moteur::{ConfigMoteur, Gestionnaire, Phase, Role};
use std::path::PathBuf;
use std::time::Duration;

#[tokio::test]
#[ignore]
async fn un_vrai_llama_server_charge_un_modele_de_chat_puis_s_arrete() {
    let Some(gguf) = std::env::var_os("LARUCHE_TEST_GGUF_CHAT").map(PathBuf::from) else {
        eprintln!("LARUCHE_TEST_GGUF_CHAT unset: skipped");
        return;
    };
    let foyer = std::env::temp_dir().join(format!("laruche réel chat {}", std::process::id()));
    std::fs::create_dir_all(&foyer).unwrap();
    let g = Gestionnaire::nouveau(foyer.clone());
    let mut cfg = ConfigMoteur::pour_chat(gguf, "chat-test".into(), 2048);
    cfg.delai_pret_s = 300;
    let depart = std::time::Instant::now();
    let url = g.demarrer(Role::Chat, cfg).await.expect("start");
    eprintln!("chat ready in {:?} at {url}", depart.elapsed());
    let client = reqwest::Client::new();
    let r: serde_json::Value = client
        .post(format!("{url}/v1/chat/completions"))
        .json(&serde_json::json!({"model":"chat-test","messages":[{"role":"user","content":"Say OK"}],"max_tokens":8}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    eprintln!("chat answer: {}", r["choices"][0]["message"]);
    assert!(r["choices"].is_array(), "{r}");
    let pid = g.etat(Role::Chat).pid.unwrap();
    g.arreter(Role::Chat).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!laruche_local::processus::est_un_llama_server(pid), "process gone");
    let _ = std::fs::remove_dir_all(&foyer);
}

#[tokio::test]
#[ignore]
async fn un_vrai_llama_server_sert_des_embeddings_puis_s_arrete() {
    let Some(gguf) = std::env::var_os("LARUCHE_TEST_GGUF").map(PathBuf::from) else {
        eprintln!("LARUCHE_TEST_GGUF unset: skipped");
        return;
    };
    let foyer = std::env::temp_dir().join(format!("laruche réel {}", std::process::id()));
    std::fs::create_dir_all(&foyer).unwrap();
    let g = Gestionnaire::nouveau(foyer.clone());
    let b = g.binaire().expect("a llama-server on this machine");
    eprintln!("engine: {} ({:?}) {:?} devices={:?}", b.chemin.display(), b.provenance, b.version, b.peripheriques);
    let mut cfg = ConfigMoteur::pour_embeddings(gguf, "emb-test".into());
    cfg.delai_pret_s = 300;
    let depart = std::time::Instant::now();
    let url = g.demarrer(Role::Embeddings, cfg).await.expect("start");
    eprintln!("ready in {:?} at {url}", depart.elapsed());
    assert_eq!(g.etat(Role::Embeddings).phase, Phase::Pret);
    let client = reqwest::Client::new();
    let r: serde_json::Value = client
        .post(format!("{url}/v1/embeddings"))
        .json(&serde_json::json!({"model":"emb-test","input":"LaRuche garde la mémoire sur la machine."}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dims = r["data"][0]["embedding"].as_array().map(|a| a.len()).unwrap_or(0);
    eprintln!("embedding dims: {dims}");
    assert!(dims > 0, "{r}");
    let pid = g.etat(Role::Embeddings).pid.unwrap();
    g.arreter(Role::Embeddings).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!laruche_local::processus::est_un_llama_server(pid), "process gone");
    eprintln!("journal tail:\n{}", g.journal(Role::Embeddings, 8).join("\n"));
    let _ = std::fs::remove_dir_all(&foyer);
}
