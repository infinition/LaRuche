//! The download queue: model files fetched by the node, with real progress,
//! resumption, cancellation, validation, and an atomic hand-over to the
//! models folder.
//!
//! One task per file. `<nom>.part` receives the bytes, `<nom>.part.json`
//! keeps what a resumption needs (URL, ETag/Last-Modified, expected size and
//! checksum). Nothing is ever executed; the file becomes a model only after
//! it passed every check: size when known, sha256 when the catalog gave one,
//! GGUF header always. Then one rename. Two downloads at a time at most.
//!
//! Errors are named, not numbered: an HTML page instead of a model, a server
//! that refused, a disk too small, a checksum that does not match.

use crate::modeles::DossierModeles;
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Semaphore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EtatTache {
    EnAttente,
    EnCours,
    /// Stopped (by the user, an error, or a restart): `.part` kept, resumable.
    EnPause,
    Verification,
    Termine,
    Erreur,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CauseErreur {
    UrlInvalide,
    Http,
    PageHtml,
    PasUnGguf,
    DisqueInsuffisant,
    TailleInattendue,
    ChecksumInvalide,
    Reseau,
    Annule,
    Autre,
}

/// What survives a restart, next to the `.part`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reprise {
    pub url: String,
    pub nom: String,
    #[serde(default)]
    pub taille_attendue: Option<u64>,
    #[serde(default)]
    pub sha256_attendu: Option<String>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub source_catalogue: Option<String>,
    #[serde(default)]
    pub libelle: Option<String>,
    /// Files to link once both are down (the projector of a vision model).
    #[serde(default)]
    pub projecteur_de: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EtatTelechargement {
    pub id: String,
    pub nom: String,
    pub url_affichee: String,
    pub etat: EtatTache,
    pub cause: Option<CauseErreur>,
    pub message: Option<String>,
    pub recu: u64,
    /// None: the server did not say (indeterminate progress).
    pub total: Option<u64>,
    pub vitesse_o_s: Option<f64>,
    pub restant_estime_s: Option<u64>,
    /// "sha256" when a trusted checksum will be (or was) checked; None: the
    /// file is validated as a GGUF only, never authenticated.
    pub verification: Option<&'static str>,
    pub source_catalogue: Option<String>,
    pub reprise_possible: bool,
    pub debut_ts: i64,
    pub maj_ts: i64,
}

struct Tache {
    etat: EtatTelechargement,
    reprise: Reprise,
    annuler: Arc<AtomicBool>,
    destination: PathBuf,
}

pub struct Telechargements {
    dossier: Arc<DossierModeles>,
    taches: Mutex<HashMap<String, Tache>>,
    publication: watch::Sender<Vec<EtatTelechargement>>,
    semaphore: Arc<Semaphore>,
    client: reqwest::Client,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The URL as shown in the interface and the logs: no query string (tokens
/// travel there), no credentials.
pub fn url_affichable(url: &str) -> String {
    let sans_query = url.split(['?', '#']).next().unwrap_or(url);
    match sans_query.find("://") {
        Some(i) => {
            let (schema, reste) = sans_query.split_at(i + 3);
            let reste = reste.split_once('@').map(|(_, r)| r).unwrap_or(reste);
            format!("{schema}{reste}")
        }
        None => sans_query.to_string(),
    }
}

/// http(s) only, with a host: no file://, no data:, no shell ever sees it.
pub fn valider_url(url: &str) -> Result<reqwest::Url> {
    let u = reqwest::Url::parse(url.trim()).map_err(|e| anyhow!("invalid url: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err(anyhow!("only http and https are accepted"));
    }
    if u.host_str().map(|h| h.is_empty()).unwrap_or(true) {
        return Err(anyhow!("url without host"));
    }
    Ok(u)
}

/// A file name for a URL: its last path segment, decoded, or None when it
/// is not an acceptable GGUF name.
pub fn nom_depuis_url(u: &reqwest::Url) -> Option<String> {
    let dernier = u.path_segments()?.rfind(|s| !s.is_empty())?;
    let decode = percent_decode(dernier);
    if crate::modeles::nom_valide(&decode) {
        Some(decode)
    } else {
        None
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Telechargements {
    pub fn nouveau(dossier: Arc<DossierModeles>) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .user_agent(format!("LaRuche/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                // Up to 5 hops, http(s) only: a redirect to file:// or a
                // private scheme is refused rather than followed.
                if attempt.previous().len() >= 5 {
                    return attempt.error("too many redirects");
                }
                match attempt.url().scheme() {
                    "http" | "https" => attempt.follow(),
                    _ => attempt.error("redirect to a non-http scheme"),
                }
            }))
            .build()
            .unwrap_or_default();
        let (tx, _) = watch::channel(Vec::new());
        let t = Arc::new(Self {
            dossier,
            taches: Mutex::new(HashMap::new()),
            publication: tx,
            semaphore: Arc::new(Semaphore::new(2)),
            client,
        });
        t.reprendre_les_restes();
        t
    }

    /// Leftover `.part.json` files from a previous run become paused tasks
    /// the user can resume.
    fn reprendre_les_restes(&self) {
        let Ok(rd) = std::fs::read_dir(self.dossier.racine()) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let nom = e.file_name().to_string_lossy().to_string();
            if !nom.ends_with(".part.json") {
                continue;
            }
            let Ok(texte) = std::fs::read_to_string(&p) else { continue };
            let Ok(r) = serde_json::from_str::<Reprise>(&texte) else { continue };
            let part = self.dossier.racine().join(format!("{}.part", r.nom));
            let recu = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            let id = crate::modeles::identifiant(&self.dossier.racine().join(&r.nom));
            let etat = EtatTelechargement {
                id: id.clone(),
                nom: r.nom.clone(),
                url_affichee: url_affichable(&r.url),
                etat: EtatTache::EnPause,
                cause: None,
                message: None,
                recu,
                total: r.taille_attendue,
                vitesse_o_s: None,
                restant_estime_s: None,
                verification: r.sha256_attendu.as_ref().map(|_| "sha256"),
                source_catalogue: r.source_catalogue.clone(),
                reprise_possible: true,
                debut_ts: now(),
                maj_ts: now(),
            };
            self.dossier.marquer_telechargement(&self.dossier.racine().join(&r.nom), true);
            self.taches.lock().unwrap().insert(
                id,
                Tache {
                    etat,
                    destination: self.dossier.racine().join(&r.nom),
                    reprise: r,
                    annuler: Arc::new(AtomicBool::new(false)),
                },
            );
        }
        self.publier();
    }

    pub fn liste(&self) -> Vec<EtatTelechargement> {
        let mut v: Vec<_> = self.taches.lock().unwrap().values().map(|t| t.etat.clone()).collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.debut_ts));
        v
    }

    pub fn abonner(&self) -> watch::Receiver<Vec<EtatTelechargement>> {
        self.publication.subscribe()
    }

    fn publier(&self) {
        let _ = self.publication.send(self.liste());
    }

    fn modifier(&self, id: &str, f: impl FnOnce(&mut EtatTelechargement)) {
        if let Some(t) = self.taches.lock().unwrap().get_mut(id) {
            f(&mut t.etat);
            t.etat.maj_ts = now();
        }
        self.publier();
    }

    /// Queues a download. `nom` defaults to the URL's file name. Returns the
    /// task id. Refuses a name already in the folder or already queued.
    pub fn ajouter(self: &Arc<Self>, reprise: Reprise) -> Result<String> {
        valider_url(&reprise.url)?;
        let destination = self.dossier.chemin_pour(&reprise.nom)?;
        if destination.exists() {
            return Err(anyhow!("a file named {} already exists in the models folder", reprise.nom));
        }
        let id = crate::modeles::identifiant(&destination);
        {
            let mut taches = self.taches.lock().unwrap();
            if let Some(t) = taches.get(&id) {
                if matches!(t.etat.etat, EtatTache::EnAttente | EtatTache::EnCours | EtatTache::Verification) {
                    return Err(anyhow!("already downloading"));
                }
            }
            let etat = EtatTelechargement {
                id: id.clone(),
                nom: reprise.nom.clone(),
                url_affichee: url_affichable(&reprise.url),
                etat: EtatTache::EnAttente,
                cause: None,
                message: None,
                recu: std::fs::metadata(destination.with_extension("gguf.part")).map(|m| m.len()).unwrap_or(0),
                total: reprise.taille_attendue,
                vitesse_o_s: None,
                restant_estime_s: None,
                verification: reprise.sha256_attendu.as_ref().map(|_| "sha256"),
                source_catalogue: reprise.source_catalogue.clone(),
                reprise_possible: false,
                debut_ts: now(),
                maj_ts: now(),
            };
            taches.insert(
                id.clone(),
                Tache {
                    etat,
                    reprise,
                    annuler: Arc::new(AtomicBool::new(false)),
                    destination: destination.clone(),
                },
            );
        }
        self.dossier.marquer_telechargement(&destination, true);
        self.publier();
        self.lancer(id.clone());
        Ok(id)
    }

    /// Resumes a paused task (after a cancel, an error, or a restart).
    pub fn reprendre(self: &Arc<Self>, id: &str) -> Result<()> {
        {
            let mut taches = self.taches.lock().unwrap();
            let t = taches.get_mut(id).ok_or_else(|| anyhow!("unknown download"))?;
            if matches!(t.etat.etat, EtatTache::EnCours | EtatTache::Verification | EtatTache::EnAttente) {
                return Ok(());
            }
            t.annuler.store(false, Ordering::SeqCst);
            t.etat.etat = EtatTache::EnAttente;
            t.etat.cause = None;
            t.etat.message = None;
        }
        self.publier();
        self.lancer(id.to_string());
        Ok(())
    }

    /// Stops a running task; the `.part` stays for a later resumption.
    pub fn annuler(&self, id: &str) -> Result<()> {
        let taches = self.taches.lock().unwrap();
        let t = taches.get(id).ok_or_else(|| anyhow!("unknown download"))?;
        t.annuler.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Forgets a task and deletes its partial file.
    pub fn supprimer(&self, id: &str) -> Result<()> {
        let t = {
            let mut taches = self.taches.lock().unwrap();
            let t = taches.get(id).ok_or_else(|| anyhow!("unknown download"))?;
            if matches!(t.etat.etat, EtatTache::EnCours | EtatTache::Verification) {
                t.annuler.store(true, Ordering::SeqCst);
                return Err(anyhow!("cancelling first; delete again once stopped"));
            }
            taches.remove(id).unwrap()
        };
        let part = t.destination.with_extension("gguf.part");
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(part.with_extension("part.json"));
        self.dossier.marquer_telechargement(&t.destination, false);
        self.publier();
        Ok(())
    }

    fn lancer(self: &Arc<Self>, id: String) {
        let ceci = self.clone();
        tokio::spawn(async move {
            let permis = ceci.semaphore.clone().acquire_owned().await;
            let (reprise, destination, annuler) = {
                let taches = ceci.taches.lock().unwrap();
                let Some(t) = taches.get(&id) else { return };
                (t.reprise.clone(), t.destination.clone(), t.annuler.clone())
            };
            if annuler.load(Ordering::SeqCst) {
                ceci.modifier(&id, |e| {
                    e.etat = EtatTache::EnPause;
                    e.reprise_possible = true;
                });
                return;
            }
            let issue = ceci.executer(&id, &reprise, &destination, annuler.clone()).await;
            drop(permis);
            match issue {
                Ok(()) => {
                    ceci.dossier.marquer_telechargement(&destination, false);
                    ceci.dossier.marquer_valide(&destination);
                    ceci.dossier.scanner();
                    let mid = crate::modeles::identifiant(&destination);
                    ceci.dossier.modifier_notes(&mid, |n| {
                        n.source_url = Some(url_affichable(&reprise.url));
                        n.checksum = reprise.sha256_attendu.clone().map(|s| format!("sha256:{s}"));
                        n.checksum_verifie = reprise.sha256_attendu.is_some();
                        n.ajoute_ts = Some(now());
                        n.libelle = reprise.libelle.clone();
                    });
                    if let Some(parent) = &reprise.projecteur_de {
                        // The vision pair: link the projector to its model,
                        // unverified until a load confirms it.
                        let _ = ceci.dossier.associer_projecteur(parent, Some(&mid));
                    }
                    ceci.dossier.scanner();
                    ceci.modifier(&id, |e| {
                        e.etat = EtatTache::Termine;
                        e.recu = e.total.unwrap_or(e.recu);
                        e.vitesse_o_s = None;
                        e.restant_estime_s = None;
                    });
                    tracing::info!(fichier = %reprise.nom, "model downloaded and validated");
                }
                Err((cause, message)) => {
                    let pause = cause == CauseErreur::Annule || cause == CauseErreur::Reseau || cause == CauseErreur::Http;
                    if !pause {
                        // A file that failed validation is worthless: drop it
                        // so a retry starts clean.
                        let part = destination.with_extension("gguf.part");
                        let _ = std::fs::remove_file(&part);
                        let _ = std::fs::remove_file(part.with_extension("part.json"));
                    }
                    tracing::warn!(fichier = %reprise.nom, cause = ?cause, message = %message, "model download failed");
                    let recu = std::fs::metadata(destination.with_extension("gguf.part")).map(|m| m.len()).unwrap_or(0);
                    ceci.modifier(&id, |e| {
                        // A cut or a refusal by the server is a pause: the
                        // bytes are kept and the task resumes. A bad file is
                        // an error: nothing to resume from.
                        e.etat = if pause { EtatTache::EnPause } else { EtatTache::Erreur };
                        e.cause = Some(cause);
                        e.message = Some(message);
                        e.vitesse_o_s = None;
                        e.restant_estime_s = None;
                        e.reprise_possible = pause;
                        e.recu = if pause { recu } else { 0 };
                    });
                }
            }
        });
    }

    async fn executer(
        &self,
        id: &str,
        reprise: &Reprise,
        destination: &Path,
        annuler: Arc<AtomicBool>,
    ) -> std::result::Result<(), (CauseErreur, String)> {
        let part = destination.with_extension("gguf.part");
        let meta_part = part.with_extension("part.json");
        let deja = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let mut reprise = reprise.clone();
        let url = valider_url(&reprise.url).map_err(|e| (CauseErreur::UrlInvalide, e.to_string()))?;

        // Request, resuming when we have bytes AND a validator to check them against.
        let mut req = self.client.get(url.clone());
        let mut depuis = 0u64;
        if deja > 0 {
            if let Some(v) = reprise.etag.clone().or_else(|| reprise.last_modified.clone()) {
                req = req.header("Range", format!("bytes={deja}-")).header("If-Range", v);
                depuis = deja;
            }
        }
        self.modifier(id, |e| {
            e.etat = EtatTache::EnCours;
            e.recu = depuis;
        });
        let resp = req.send().await.map_err(|e| (CauseErreur::Reseau, e.to_string()))?;
        let statut = resp.status();
        if statut.as_u16() == 206 {
            // Server honoured the range: keep what we have.
        } else if statut.is_success() {
            depuis = 0; // full body: start over
        } else {
            let m = match statut.as_u16() {
                401 | 403 => "access denied by the server (gated model? a token is required)".to_string(),
                404 => "file not found on the server".to_string(),
                429 => "rate limited by the server, retry later".to_string(),
                s => format!("HTTP {s}"),
            };
            return Err((CauseErreur::Http, m));
        }
        let type_contenu = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        if type_contenu.starts_with("text/html") {
            return Err((CauseErreur::PageHtml, "the server sent a web page instead of a model file (login page? wrong link?)".into()));
        }
        let longueur = resp.content_length();
        let total = if depuis > 0 {
            // Content-Range: bytes a-b/total
            resp.headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.rsplit('/').next())
                .and_then(|t| t.parse::<u64>().ok())
                .or_else(|| longueur.map(|l| l + depuis))
        } else {
            longueur
        }
        .or(reprise.taille_attendue);
        if let (Some(t), Some(att)) = (total, reprise.taille_attendue) {
            if t != att {
                return Err((CauseErreur::TailleInattendue, format!("server announces {t} bytes, catalog expects {att}")));
            }
        }
        reprise.etag = resp.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
        reprise.last_modified = resp
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        // Disk: what remains to write, plus a margin, must fit.
        if let Some(t) = total {
            let restant = t.saturating_sub(depuis);
            if let Some(libre) = self.dossier.espace_libre() {
                if libre < restant + 200 * 1024 * 1024 {
                    return Err((
                        CauseErreur::DisqueInsuffisant,
                        format!("{} MiB needed, {} MiB free", restant / 1048576, libre / 1048576),
                    ));
                }
            }
        }
        let _ = std::fs::write(&meta_part, serde_json::to_string_pretty(&reprise).unwrap_or_default());
        self.modifier(id, |e| e.total = total);

        let mut fichier = if depuis > 0 {
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(&part)
                .await
                .map_err(|e| (CauseErreur::Autre, e.to_string()))?
        } else {
            tokio::fs::File::create(&part)
                .await
                .map_err(|e| (CauseErreur::Autre, e.to_string()))?
        };
        let mut flux = resp.bytes_stream();
        let mut recu = depuis;
        let mut premiers = Vec::new();
        let depart = Instant::now();
        let mut derniere_pub = Instant::now();
        let mut recu_pub = recu;
        let mut vitesse: Option<f64> = None;
        while let Some(morceau) = flux.next().await {
            if annuler.load(Ordering::SeqCst) {
                let _ = fichier.flush().await;
                return Err((CauseErreur::Annule, "cancelled".into()));
            }
            let b = morceau.map_err(|e| (CauseErreur::Reseau, e.to_string()))?;
            if depuis == 0 && premiers.len() < 4 {
                premiers.extend_from_slice(&b[..b.len().min(4 - premiers.len())]);
                if premiers.len() == 4 && premiers != b"GGUF" {
                    return Err((CauseErreur::PasUnGguf, "the file does not start with the GGUF signature".into()));
                }
            }
            fichier.write_all(&b).await.map_err(|e| (CauseErreur::Autre, format!("write failed: {e}")))?;
            recu += b.len() as u64;
            if derniere_pub.elapsed() >= Duration::from_millis(500) {
                let dt = derniere_pub.elapsed().as_secs_f64();
                let inst = (recu - recu_pub) as f64 / dt;
                vitesse = Some(match vitesse {
                    Some(v) => 0.7 * v + 0.3 * inst,
                    None => inst,
                });
                derniere_pub = Instant::now();
                recu_pub = recu;
                let v = vitesse;
                self.modifier(id, |e| {
                    e.recu = recu;
                    e.vitesse_o_s = v;
                    e.restant_estime_s = match (e.total, v) {
                        (Some(t), Some(v)) if v > 1.0 => Some(((t.saturating_sub(recu)) as f64 / v) as u64),
                        _ => None,
                    };
                });
            }
        }
        fichier.flush().await.map_err(|e| (CauseErreur::Autre, e.to_string()))?;
        drop(fichier);
        let _ = depart;
        self.modifier(id, |e| {
            e.recu = recu;
            e.etat = EtatTache::Verification;
        });
        // Size.
        if let Some(t) = total {
            if recu != t {
                return Err((CauseErreur::TailleInattendue, format!("received {recu} bytes, expected {t}")));
            }
        }
        // Checksum, when the catalog gave one: the file is read once more.
        if let Some(att) = &reprise.sha256_attendu {
            let p = part.clone();
            let calcule = tokio::task::spawn_blocking(move || sha256_fichier(&p))
                .await
                .map_err(|e| (CauseErreur::Autre, e.to_string()))?
                .map_err(|e| (CauseErreur::Autre, e.to_string()))?;
            if &calcule != att {
                return Err((CauseErreur::ChecksumInvalide, format!("sha256 {calcule} does not match {att}")));
            }
        }
        // Header.
        crate::gguf::lire(&part).map_err(|e| (CauseErreur::PasUnGguf, e.to_string()))?;
        // Publish: one rename, then the sidecar goes.
        std::fs::rename(&part, destination).map_err(|e| (CauseErreur::Autre, format!("rename failed: {e}")))?;
        let _ = std::fs::remove_file(&meta_part);
        Ok(())
    }
}

pub fn sha256_fichier(chemin: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(chemin)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_url_sont_filtrees_et_masquees() {
        assert!(valider_url("https://huggingface.co/x/y/resolve/main/m.gguf").is_ok());
        assert!(valider_url("file:///etc/passwd").is_err());
        assert!(valider_url("ftp://h/x.gguf").is_err());
        assert!(valider_url("http://").is_err());
        assert_eq!(url_affichable("https://user:tok@h/x.gguf?token=abc"), "https://h/x.gguf");
        let u = valider_url("https://h/a/b/Mon%20mod%C3%A8le.gguf?download=true").unwrap();
        assert_eq!(nom_depuis_url(&u).as_deref(), Some("Mon modèle.gguf"));
        let u = valider_url("https://h/a/b/page.html").unwrap();
        assert!(nom_depuis_url(&u).is_none());
    }
}
