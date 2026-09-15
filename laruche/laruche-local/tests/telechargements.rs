//! The download queue against a tiny in-process HTTP server: success with
//! sha256 verification, HTML instead of a model, HTTP error, wrong content,
//! interruption then resumption with Range/If-Range, cancellation, size
//! mismatch. No network, no real model.

use laruche_local::modeles::DossierModeles;
use laruche_local::telechargements::{sha256_fichier, CauseErreur, EtatTache, Reprise, Telechargements};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn foyer(nom: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("laruche dl é {nom} {stamp}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A valid GGUF header followed by `n` bytes of payload.
fn corps_gguf(n: usize) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(b"GGUF");
    b.extend_from_slice(&3u32.to_le_bytes());
    b.extend_from_slice(&1u64.to_le_bytes());
    b.extend_from_slice(&1u64.to_le_bytes());
    let k = "general.architecture";
    b.extend_from_slice(&(k.len() as u64).to_le_bytes());
    b.extend_from_slice(k.as_bytes());
    b.extend_from_slice(&8u32.to_le_bytes());
    let v = "qwen3";
    b.extend_from_slice(&(v.len() as u64).to_le_bytes());
    b.extend_from_slice(v.as_bytes());
    b.extend((0..n).map(|i| (i % 251) as u8));
    b
}

/// What the server does for a request path.
#[derive(Clone)]
enum Comportement {
    /// Serves `corps` with Range support; `couper_a`: close the connection
    /// after that many bytes on the FIRST request only.
    Fichier { corps: Vec<u8>, couper_a: Option<usize>, etag: &'static str },
    Html,
    Statut(u16),
    /// Streams slowly (for cancellation).
    Lent { corps: Vec<u8> },
}

async fn serveur(comportement: Comportement) -> (String, Arc<AtomicUsize>) {
    let ecoute = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = ecoute.local_addr().unwrap().port();
    let requetes = Arc::new(AtomicUsize::new(0));
    let r2 = requetes.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut flux, _)) = ecoute.accept().await else { return };
            let n_req = r2.fetch_add(1, Ordering::SeqCst);
            let c = comportement.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = flux.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let range = req
                    .lines()
                    .find(|l| l.to_lowercase().starts_with("range:"))
                    .and_then(|l| l.split("bytes=").nth(1))
                    .and_then(|r| r.trim().trim_end_matches('-').parse::<usize>().ok());
                match c {
                    Comportement::Html => {
                        let corps = b"<!doctype html><html><body>Sign in</body></html>";
                        let _ = flux.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", corps.len()).as_bytes()).await;
                        let _ = flux.write_all(corps).await;
                    }
                    Comportement::Statut(s) => {
                        let _ = flux.write_all(format!("HTTP/1.1 {s} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await;
                    }
                    Comportement::Lent { corps } => {
                        let _ = flux.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", corps.len()).as_bytes()).await;
                        for chunk in corps.chunks(64) {
                            if flux.write_all(chunk).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(30)).await;
                        }
                    }
                    Comportement::Fichier { corps, couper_a, etag } => {
                        let depuis = range.unwrap_or(0).min(corps.len());
                        let (statut, en_tete) = if range.is_some() {
                            ("206 Partial Content", format!("Content-Range: bytes {depuis}-{}/{}\r\n", corps.len() - 1, corps.len()))
                        } else {
                            ("200 OK", String::new())
                        };
                        let _ = flux
                            .write_all(
                                format!(
                                    "HTTP/1.1 {statut}\r\nContent-Type: application/octet-stream\r\nETag: \"{etag}\"\r\n{en_tete}Content-Length: {}\r\nConnection: close\r\n\r\n",
                                    corps.len() - depuis
                                )
                                .as_bytes(),
                            )
                            .await;
                        let fin = match couper_a {
                            Some(c) if n_req == 0 => c.min(corps.len()),
                            _ => corps.len(),
                        };
                        let _ = flux.write_all(&corps[depuis..fin]).await;
                        let _ = flux.flush().await;
                        // Closing early = the interruption.
                    }
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), requetes)
}

async fn attendre_fin(t: &Telechargements, id: &str, max: Duration) -> laruche_local::EtatTelechargement {
    let depart = std::time::Instant::now();
    let mut rx = t.abonner();
    loop {
        let liste = rx.borrow_and_update().clone();
        if let Some(e) = liste.iter().find(|e| e.id == id) {
            if matches!(e.etat, EtatTache::Termine | EtatTache::Erreur | EtatTache::EnPause) {
                return e.clone();
            }
        }
        assert!(depart.elapsed() < max, "timeout: {:?}", liste);
        let _ = tokio::time::timeout(Duration::from_millis(100), rx.changed()).await;
    }
}

fn reprise(url: String, nom: &str) -> Reprise {
    Reprise {
        url,
        nom: nom.into(),
        taille_attendue: None,
        sha256_attendu: None,
        etag: None,
        last_modified: None,
        source_catalogue: None,
        libelle: None,
        projecteur_de: None,
    }
}

#[tokio::test]
async fn un_telechargement_reussi_est_verifie_puis_publie_atomiquement() {
    let f = foyer("ok");
    let d = Arc::new(DossierModeles::ouvrir(&f));
    let corps = corps_gguf(300_000);
    let tmp = f.join("attendu.bin");
    std::fs::write(&tmp, &corps).unwrap();
    let sha = sha256_fichier(&tmp).unwrap();
    let (base, _) = serveur(Comportement::Fichier { corps: corps.clone(), couper_a: None, etag: "v1" }).await;
    let t = Telechargements::nouveau(d.clone());
    let mut r = reprise(format!("{base}/modele%20t%C3%A9l%C3%A9charg%C3%A9.gguf?token=secret"), "modèle téléchargé.gguf");
    r.taille_attendue = Some(corps.len() as u64);
    r.sha256_attendu = Some(sha);
    r.source_catalogue = Some("test".into());
    let id = t.ajouter(r).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.etat, EtatTache::Termine, "{e:?}");
    assert_eq!(e.verification, Some("sha256"));
    assert!(!e.url_affichee.contains("secret"), "tokens never shown");
    let dest = d.racine().join("modèle téléchargé.gguf");
    assert!(dest.exists());
    assert!(!d.racine().join("modèle téléchargé.gguf.part").exists());
    assert!(!d.racine().join("modèle téléchargé.gguf.part.json").exists());
    assert_eq!(std::fs::read(&dest).unwrap(), corps);
    d.scanner();
    let m = d.par_id(&id).unwrap();
    assert!(m.notes.checksum_verifie);
    assert_eq!(m.etat, laruche_local::EtatFichier::Disponible);
    assert!(m.notes.source_url.as_deref().unwrap().starts_with(&base));
    let _ = std::fs::remove_dir_all(&f);
}

trait AwaitId {
    fn await_id(self) -> String;
}
impl AwaitId for anyhow::Result<String> {
    fn await_id(self) -> String {
        self.expect("queued")
    }
}

#[tokio::test]
async fn les_mauvaises_reponses_sont_nommees() {
    let f = foyer("mauvais");
    let d = Arc::new(DossierModeles::ouvrir(&f));
    let t = Telechargements::nouveau(d.clone());
    let (html, _) = serveur(Comportement::Html).await;
    let id = t.ajouter(reprise(format!("{html}/m.gguf"), "html.gguf")).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.cause, Some(CauseErreur::PageHtml), "{e:?}");
    let (nf, _) = serveur(Comportement::Statut(404)).await;
    let id = t.ajouter(reprise(format!("{nf}/m.gguf"), "quatre.gguf")).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.cause, Some(CauseErreur::Http));
    assert!(e.message.as_deref().unwrap().contains("not found"));
    let (pas, _) = serveur(Comportement::Fichier { corps: b"PK\x03\x04 not a gguf at all".to_vec(), couper_a: None, etag: "z" }).await;
    let id = t.ajouter(reprise(format!("{pas}/m.gguf"), "zip.gguf")).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.cause, Some(CauseErreur::PasUnGguf));
    assert!(!d.racine().join("zip.gguf").exists());
    assert!(!d.racine().join("zip.gguf.part").exists(), "a rejected file is not kept");
    // Size announced by the server differs from the catalog's: refused before writing.
    let (taille, _) = serveur(Comportement::Fichier { corps: corps_gguf(1000), couper_a: None, etag: "s" }).await;
    let mut r = reprise(format!("{taille}/m.gguf"), "taille.gguf");
    r.taille_attendue = Some(999_999);
    let id = t.ajouter(r).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.cause, Some(CauseErreur::TailleInattendue));
    // Bad checksum: downloaded, then refused and removed.
    let (ck, _) = serveur(Comportement::Fichier { corps: corps_gguf(1000), couper_a: None, etag: "c" }).await;
    let mut r = reprise(format!("{ck}/m.gguf"), "checksum.gguf");
    r.sha256_attendu = Some("0".repeat(64));
    let id = t.ajouter(r).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.cause, Some(CauseErreur::ChecksumInvalide));
    assert!(!d.racine().join("checksum.gguf").exists());
    assert!(t.ajouter(reprise("file:///etc/passwd".into(), "x.gguf")).is_err());
    assert!(t.ajouter(reprise(format!("{ck}/m.gguf"), "../x.gguf")).is_err());
    let _ = std::fs::remove_dir_all(&f);
}

#[tokio::test]
async fn une_interruption_reprend_la_ou_elle_en_etait() {
    let f = foyer("reprise");
    let d = Arc::new(DossierModeles::ouvrir(&f));
    let corps = corps_gguf(400_000);
    let (base, requetes) = serveur(Comportement::Fichier { corps: corps.clone(), couper_a: Some(150_000), etag: "v7" }).await;
    let t = Telechargements::nouveau(d.clone());
    let mut r = reprise(format!("{base}/m.gguf"), "coupé.gguf");
    r.taille_attendue = Some(corps.len() as u64);
    let id = t.ajouter(r).await_id();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    // Cut mid-way: not an error the user has to fix, a pause to resume.
    assert_eq!(e.etat, EtatTache::EnPause, "{e:?}");
    assert!(e.reprise_possible);
    let part = d.racine().join("coupé.gguf.part");
    let deja = std::fs::metadata(&part).unwrap().len();
    assert!(deja > 0 && deja < corps.len() as u64);
    assert!(part.with_extension("part.json").exists(), "resumption facts saved");
    // A restart: a new queue finds the leftover as a paused task.
    drop(t);
    let t2 = Telechargements::nouveau(d.clone());
    let liste = t2.liste();
    assert_eq!(liste.len(), 1);
    assert_eq!(liste[0].etat, EtatTache::EnPause);
    assert_eq!(liste[0].recu, deja);
    t2.reprendre(&id).unwrap();
    let e = attendre_fin(&t2, &id, Duration::from_secs(10)).await;
    assert_eq!(e.etat, EtatTache::Termine, "{e:?}");
    assert_eq!(std::fs::read(d.racine().join("coupé.gguf")).unwrap(), corps);
    assert_eq!(requetes.load(Ordering::SeqCst), 2, "one initial request, one resumed with Range");
    let _ = std::fs::remove_dir_all(&f);
}

#[tokio::test]
async fn une_annulation_garde_le_partiel_et_une_suppression_l_enleve() {
    let f = foyer("annule");
    let d = Arc::new(DossierModeles::ouvrir(&f));
    let (base, _) = serveur(Comportement::Lent { corps: corps_gguf(20_000) }).await;
    let t = Telechargements::nouveau(d.clone());
    let id = t.ajouter(reprise(format!("{base}/m.gguf"), "lent.gguf")).await_id();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(t.liste()[0].etat, EtatTache::EnCours);
    // The folder shows it as downloading, never as a model.
    d.scanner();
    assert!(d.liste().iter().all(|m| m.fichier != "lent.gguf"), "no .gguf yet, only the .part");
    t.annuler(&id).unwrap();
    let e = attendre_fin(&t, &id, Duration::from_secs(10)).await;
    assert_eq!(e.etat, EtatTache::EnPause);
    assert_eq!(e.cause, Some(CauseErreur::Annule));
    assert!(d.racine().join("lent.gguf.part").exists());
    t.supprimer(&id).unwrap();
    assert!(!d.racine().join("lent.gguf.part").exists());
    assert!(t.liste().is_empty());
    let _ = std::fs::remove_dir_all(&f);
}
