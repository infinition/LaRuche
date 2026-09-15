//! The background vectorizer, against a controllable fake service: outages,
//! refused items, model changes and edits while a batch is in flight. Fully
//! simulated: no real embedding server is involved here.

use laruche_memoire::{
    EmbedErreur, Embedder, EtatEmbeddings, MemoireCognitive, MemoryItem, OptionsVectoriseur,
    Phase, SearchOpts, SqliteBackend, Vectoriseur,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A fake embedding service the test can bring down, make reject some texts,
/// or slow down. `identite` names the vector space, like a model name would.
struct Service {
    identite: String,
    panne: AtomicBool,
    appels: AtomicUsize,
    delai: Duration,
    /// Substring marking texts the model "refuses" (too long, say).
    refuse: Option<String>,
}

impl Service {
    fn neuf(identite: &str) -> Arc<Self> {
        Arc::new(Self {
            identite: identite.into(),
            panne: AtomicBool::new(false),
            appels: AtomicUsize::new(0),
            delai: Duration::from_millis(0),
            refuse: None,
        })
    }
}

#[async_trait::async_trait]
impl Embedder for Service {
    fn identite(&self) -> String {
        self.identite.clone()
    }
    fn modele(&self) -> Option<String> {
        Some(self.identite.clone())
    }
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        self.appels.fetch_add(1, Ordering::SeqCst);
        if !self.delai.is_zero() {
            tokio::time::sleep(self.delai).await;
        }
        if self.panne.load(Ordering::SeqCst) {
            return Err(anyhow::Error::new(EmbedErreur::Indisponible(
                "connection refused".into(),
            )));
        }
        if let Some(r) = &self.refuse {
            if text.contains(r.as_str()) {
                return Err(anyhow::Error::new(EmbedErreur::Element(
                    "input too long".into(),
                )));
            }
        }
        // A deterministic pseudo-random direction per text (so two different
        // facts are NOT near-duplicates for the write-time supersede check),
        // negated in space B so the two spaces are provably different.
        let mut h: u64 = 0xcbf29ce484222325;
        for b in text.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        // 64 dims of splitmix noise: two distinct texts land far below the
        // 0.83 near-duplicate bar, whatever their wording.
        let mut v = Vec::with_capacity(64);
        let mut z = h;
        for _ in 0..64 {
            z = z.wrapping_add(0x9e3779b97f4a7c15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            x ^= x >> 31;
            let f = (x & 0xffff) as f32 / 65535.0 * 2.0 - 1.0;
            v.push(if self.identite == "A" { f } else { -f });
        }
        Ok(v)
    }
}

fn base_temp(nom: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("laruche_vec_{nom}_{}_{stamp}.db", std::process::id()))
}

fn options_rapides() -> OptionsVectoriseur {
    OptionsVectoriseur {
        taille_lot: 16,
        parallelisme: 2,
        backoff_min: Duration::from_millis(30),
        backoff_max: Duration::from_millis(120),
    }
}

/// Waits until the published state satisfies `ok`, or fails after `max`.
async fn attendre(v: &Vectoriseur, max: Duration, ok: impl Fn(&EtatEmbeddings) -> bool) -> EtatEmbeddings {
    let depart = std::time::Instant::now();
    let mut rx = v.abonner();
    loop {
        let e = rx.borrow_and_update().clone();
        if ok(&e) {
            return e;
        }
        assert!(
            depart.elapsed() < max,
            "timeout waiting for state, last: {:?}",
            e
        );
        let _ = tokio::time::timeout(Duration::from_millis(50), rx.changed()).await;
    }
}

#[tokio::test]
async fn panne_puis_retour_rattrape_tout_sans_redemarrage() {
    let chemin = base_temp("panne");
    let service = Service::neuf("A");
    let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, service.clone()).unwrap());
    let v = Vectoriseur::lancer(backend.clone(), options_rapides());

    // The service is down: writes must still land, and stay findable by words.
    service.panne.store(true, Ordering::SeqCst);
    for i in 0..600 {
        let extra = if i == 42 { " et la propolis" } else { "" };
        backend
            .write(MemoryItem::new(
                "projects.x",
                format!("souvenir numero {i} sur les abeilles{extra}"),
            ))
            .await
            .unwrap();
    }
    let e = attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::Indisponible).await;
    assert_eq!(e.comptes.eligibles, 600);
    assert_eq!(e.comptes.vectorises, 0);
    assert_eq!(e.en_attente, 600);
    assert!(e.prochaine_tentative_ts.is_some(), "a retry must be scheduled");
    let pack = backend
        .search("propolis", SearchOpts::default())
        .await
        .unwrap();
    let texte = pack.to_prompt_text();
    assert!(texte.contains("numero 42"), "lexical recall must work during the outage: {texte}");

    // Service back: the loop resumes by itself (bounded backoff), and goes
    // through all 600, well past the old 500 cap.
    service.panne.store(false, Ordering::SeqCst);
    let e = attendre(&v, Duration::from_secs(20), |e| e.phase == Phase::AJour).await;
    assert_eq!(e.comptes.vectorises, 600);
    assert_eq!(e.en_attente, 0);
    assert_eq!(e.couverture_pct, 100);
    assert!(e.debit_par_s.is_some(), "rate is measured once work happened");

    v.arreter();
    let _ = std::fs::remove_file(&chemin);
}

#[tokio::test]
async fn un_element_refuse_ne_bloque_pas_les_autres_et_se_reessaie() {
    let chemin = base_temp("refus");
    let service = Arc::new(Service {
        identite: "A".into(),
        panne: AtomicBool::new(false),
        appels: AtomicUsize::new(0),
        delai: Duration::ZERO,
        refuse: Some("TROPLONG".into()),
    });
    let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, service.clone()).unwrap());
    // Written before the loop exists: proves the startup pass picks them up.
    for i in 0..20 {
        let c = if i == 7 {
            "un texte TROPLONG pour le modele".to_string()
        } else {
            format!("fait {i}")
        };
        backend.write(MemoryItem::new("people.a", c)).await.unwrap();
    }
    // The service was up, so write() embedded inline; force one row back to
    // "missing" to give the loop something, and keep the refused one missing.
    let v = Vectoriseur::lancer(backend.clone(), options_rapides());
    let e = attendre(&v, Duration::from_secs(5), |e| {
        e.phase == Phase::Erreurs || e.phase == Phase::AJour
    })
    .await;
    assert_eq!(e.phase, Phase::Erreurs);
    assert_eq!(e.comptes.eligibles, 20);
    assert_eq!(e.comptes.vectorises, 19);
    assert_eq!(e.comptes.en_erreur, 1);
    assert_eq!(e.en_attente, 0);
    let erreurs = backend.erreurs_embeddings(10);
    assert_eq!(erreurs.len(), 1);
    assert!(erreurs[0]["erreur"].as_str().unwrap().contains("too long"));

    // Idle now: no busy loop hammering the refused item.
    let avant = service.appels.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(service.appels.load(Ordering::SeqCst), avant, "idle loop must not call the service");

    // The user edits the item so the model accepts it: it gets a vector.
    let id = erreurs[0]["item_id"].as_str().unwrap().to_string();
    backend.update_item(&id, "un texte court").await.unwrap();
    let e = attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::AJour).await;
    assert_eq!(e.comptes.vectorises, 20);
    assert_eq!(e.comptes.en_erreur, 0);

    v.arreter();
    let _ = std::fs::remove_file(&chemin);
}

#[tokio::test]
async fn changement_de_modele_isole_les_anciens_vecteurs_et_reconstruit() {
    let chemin = base_temp("modele");
    let a = Service::neuf("A");
    let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, a.clone()).unwrap());
    for i in 0..40 {
        let extra = if i == 3 { " et le saxophone" } else { "" };
        backend
            .write(MemoryItem::new("decisions.d", format!("decision {i} sur le jazz{extra}")))
            .await
            .unwrap();
    }
    let v = Vectoriseur::lancer(backend.clone(), options_rapides());
    let e = attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::AJour).await;
    assert_eq!(e.comptes.vectorises, 40);
    assert_eq!(e.identite.as_deref(), Some("A"));

    // Switch to model B: nothing is destroyed, but nothing counts anymore.
    let b = Service::neuf("B");
    assert!(backend.definir_embedder(Some(b.clone())));
    let comptes = backend.comptes_embeddings();
    assert_eq!(comptes.eligibles, 40);
    assert_eq!(comptes.vectorises, 0, "A-space vectors are not valid for B");
    // Rebuild runs to completion in the new space.
    let e = attendre(&v, Duration::from_secs(5), |e| {
        e.identite.as_deref() == Some("B") && e.phase == Phase::AJour
    })
    .await;
    assert_eq!(e.comptes.vectorises, 40);
    assert_eq!(e.modele.as_deref(), Some("B"));
    assert!(b.appels.load(Ordering::SeqCst) >= 40);

    // Semantic recall only compares within the current space: a query embedded
    // by B ([0,1,l]) against A vectors ([1,0,l]) would be near-orthogonal noise;
    // against B vectors it is a match. Search must still find the fact.
    let pack = backend
        .search("saxophone", SearchOpts::default())
        .await
        .unwrap();
    assert!(pack.to_prompt_text().contains("decision 3"));

    v.arreter();
    let _ = std::fs::remove_file(&chemin);
}

#[tokio::test]
async fn un_resultat_perime_nest_jamais_enregistre() {
    let chemin = base_temp("perime");
    // Slow service: a batch is in flight while the world changes.
    let a = Arc::new(Service {
        identite: "A".into(),
        panne: AtomicBool::new(true), // down at write time: rows land without vectors
        appels: AtomicUsize::new(0),
        delai: Duration::from_millis(80),
        refuse: None,
    });
    let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, a.clone()).unwrap());
    let r1 = backend.write(MemoryItem::new("people.p", "premier texte")).await.unwrap();
    let r2 = backend.write(MemoryItem::new("people.p", "deuxieme texte")).await.unwrap();
    let r3 = backend.write(MemoryItem::new("people.p", "troisieme texte")).await.unwrap();
    let id1 = r1["item_id"].as_str().unwrap().to_string();
    let id2 = r2["item_id"].as_str().unwrap().to_string();
    let _ = r3;
    a.panne.store(false, Ordering::SeqCst);
    let v = Vectoriseur::lancer(
        backend.clone(),
        OptionsVectoriseur {
            parallelisme: 3,
            ..options_rapides()
        },
    );
    attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::EnCours).await;
    // While the three embeds are in flight (80 ms): edit one, delete one.
    // The write-back for the stale content/deleted row must be refused.
    backend.update_item(&id1, "premier texte, corrige").await.unwrap();
    backend.delete_item(&id2, Some("test")).await.unwrap();
    let e = attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::AJour && e.comptes.eligibles == 2).await;
    assert_eq!(e.comptes.vectorises, 2, "the edited row is re-embedded with its NEW content, the deleted one is gone");

    // Model swap while a batch is in flight: results computed under A must not
    // be filed as B vectors.
    a.panne.store(true, Ordering::SeqCst);
    let r4 = backend.write(MemoryItem::new("people.p", "quatrieme texte")).await.unwrap();
    let _ = r4;
    a.panne.store(false, Ordering::SeqCst);
    v.reprendre();
    attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::EnCours).await;
    let b = Service::neuf("B");
    backend.definir_embedder(Some(b.clone()));
    let e = attendre(&v, Duration::from_secs(5), |e| {
        e.identite.as_deref() == Some("B") && e.phase == Phase::AJour
    })
    .await;
    assert_eq!(e.comptes.eligibles, 3);
    assert_eq!(e.comptes.vectorises, 3);
    assert!(b.appels.load(Ordering::SeqCst) >= 3, "every row was recomputed by B");

    v.arreter();
    let _ = std::fs::remove_file(&chemin);
}

#[tokio::test]
async fn les_vecteurs_survivent_a_une_reouverture_et_les_anciens_sont_migres() {
    let chemin = base_temp("reprise");
    let a = Service::neuf("A");
    {
        let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, a.clone()).unwrap());
        for i in 0..10 {
            backend.write(MemoryItem::new("projects.p", format!("note {i}"))).await.unwrap();
        }
        let c = backend.comptes_embeddings();
        assert_eq!(c.vectorises, 10, "inline embedding at write time");
    }
    // Same model after a restart: nothing to redo.
    {
        let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, a.clone()).unwrap());
        assert_eq!(backend.comptes_embeddings().vectorises, 10);
        assert!(backend.lot_a_vectoriser(100).is_empty());
    }
    // Simulate a base written by the previous scheme: vectors without a tag,
    // one identity in embedding_metadata. They must count as valid for it.
    {
        let conn = rusqlite::Connection::open(&chemin).unwrap();
        conn.execute("UPDATE items SET embedding_identity=NULL", []).unwrap();
        conn.execute("UPDATE embedding_metadata SET identity='A'", []).unwrap();
    }
    {
        let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, a.clone()).unwrap());
        assert_eq!(backend.comptes_embeddings().vectorises, 10, "legacy vectors tagged with the stored identity");
    }
    // Another model after a restart: everything pending, texts intact.
    {
        let b = Service::neuf("B");
        let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, b.clone()).unwrap());
        let c = backend.comptes_embeddings();
        assert_eq!(c.eligibles, 10);
        assert_eq!(c.vectorises, 0);
        assert_eq!(backend.lot_a_vectoriser(100).len(), 10);
    }
    // No embedder at all: keyword search, nothing counted, nothing to do.
    {
        let backend = Arc::new(SqliteBackend::open(&chemin).unwrap());
        let v = Vectoriseur::lancer(backend.clone(), options_rapides());
        let e = attendre(&v, Duration::from_secs(5), |e| {
            e.phase == Phase::SansEmbedder && e.comptes.eligibles == 10
        })
        .await;
        assert_eq!(e.comptes.eligibles, 10);
        assert_eq!(e.comptes.vectorises, 0);
        assert!(backend.lot_a_vectoriser(100).is_empty());
        v.arreter();
    }
    let _ = std::fs::remove_file(&chemin);
}

#[tokio::test]
async fn les_projections_systeme_ne_comptent_pas_dans_la_couverture() {
    let chemin = base_temp("projections");
    let a = Service::neuf("A");
    a.panne.store(true, Ordering::SeqCst);
    let backend = Arc::new(SqliteBackend::open_with_embedder(&chemin, a.clone()).unwrap());
    backend.write(MemoryItem::new("capacities.skills.x", "# SKILL x")).await.unwrap();
    backend.write(MemoryItem::new("system.prompt", "prompt")).await.unwrap();
    backend.write(MemoryItem::new("people.moi", "je m'appelle Elaine")).await.unwrap();
    let c = backend.comptes_embeddings();
    assert_eq!(c.eligibles, 1);
    assert_eq!(c.projections_total, 2);
    // Memories first in the queue, projections after.
    let lot = backend.lot_a_vectoriser(10);
    assert_eq!(lot.len(), 3);
    assert!(!lot[0].projection);
    assert!(lot[1].projection && lot[2].projection);
    a.panne.store(false, Ordering::SeqCst);
    let v = Vectoriseur::lancer(backend.clone(), options_rapides());
    let e = attendre(&v, Duration::from_secs(5), |e| e.phase == Phase::AJour).await;
    assert_eq!(e.comptes.vectorises, 1);
    assert_eq!(e.couverture_pct, 100);
    assert_eq!(e.comptes.projections_vectorisees, 2);
    v.arreter();
    let _ = std::fs::remove_file(&chemin);
}
