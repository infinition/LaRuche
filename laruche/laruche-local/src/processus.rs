//! One `llama-server` child: spawned with an argument list (never a shell),
//! its output kept in a bounded journal (and an optional size-capped file),
//! its exit observed, stopped gracefully then killed. Nothing here decides
//! WHEN to start or restart: that is the manager's job (`moteur.rs`).

use anyhow::{anyhow, Result};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

/// Bounded log of a process: the last lines, capped in count and bytes, so a
/// chatty model cannot eat memory and the diagnostics pane still shows why a
/// start failed.
#[derive(Debug)]
pub struct Journal {
    lignes: VecDeque<String>,
    octets: usize,
    max_lignes: usize,
    max_octets: usize,
    fichier: Option<PathBuf>,
    max_octets_fichier: u64,
}

impl Journal {
    pub fn nouveau(fichier: Option<PathBuf>) -> Self {
        Self {
            lignes: VecDeque::new(),
            octets: 0,
            max_lignes: 400,
            max_octets: 256 * 1024,
            fichier,
            max_octets_fichier: 2 * 1024 * 1024,
        }
    }

    pub fn ajouter(&mut self, ligne: String) {
        // Never keep an API key or a token that a URL or an argument echoes.
        let ligne = masquer_secrets(&ligne);
        self.octets += ligne.len();
        self.lignes.push_back(ligne.clone());
        while self.lignes.len() > self.max_lignes || self.octets > self.max_octets {
            if let Some(v) = self.lignes.pop_front() {
                self.octets -= v.len();
            } else {
                break;
            }
        }
        if let Some(f) = &self.fichier {
            ecrire_fichier(f, &ligne, self.max_octets_fichier);
        }
    }

    pub fn dernieres(&self, n: usize) -> Vec<String> {
        self.lignes.iter().rev().take(n).rev().cloned().collect()
    }

    /// True when any recent line contains one of the patterns (case-insensitive).
    pub fn contient(&self, motifs: &[&str]) -> bool {
        self.lignes.iter().any(|l| {
            let bas = l.to_lowercase();
            motifs.iter().any(|m| bas.contains(&m.to_lowercase()))
        })
    }
}

/// Redacts `--api-key X`, `token=...`, `Bearer ...` and Hugging Face-style
/// tokens in a line before it is stored or written.
pub fn masquer_secrets(ligne: &str) -> String {
    let mut out = String::with_capacity(ligne.len());
    let mots: Vec<&str> = ligne.split(' ').collect();
    let mut cacher_suivant = false;
    for (i, mot) in mots.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if cacher_suivant {
            out.push_str("***");
            cacher_suivant = false;
            continue;
        }
        let bas = mot.to_lowercase();
        if bas == "--api-key" || bas == "bearer" {
            out.push_str(mot);
            cacher_suivant = true;
        } else if bas.starts_with("hf_") && mot.len() > 10 {
            out.push_str("hf_***");
        } else if let Some(i) = bas.find("token=").or_else(|| bas.find("api_key=")).or_else(|| bas.find("key=")) {
            let fin = mot[..i].len() + mot[i..].find('=').map(|j| j + 1).unwrap_or(0);
            out.push_str(&mot[..fin]);
            out.push_str("***");
        } else {
            out.push_str(mot);
        }
    }
    out
}

fn ecrire_fichier(chemin: &Path, ligne: &str, max: u64) {
    use std::io::Write;
    if let Ok(meta) = std::fs::metadata(chemin) {
        if meta.len() > max {
            // Rotate once: keep the previous file as `.1`, start fresh.
            let ancien = chemin.with_extension("log.1");
            let _ = std::fs::rename(chemin, ancien);
        }
    }
    if let Some(parent) = chemin.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(chemin) {
        let _ = writeln!(f, "{ligne}");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sortie {
    EnCours,
    /// Exit code (None: killed by a signal).
    Termine(Option<i32>),
}

enum Commande {
    Arreter { grace: Duration, fait: tokio::sync::oneshot::Sender<()> },
}

/// A running child. Dropping it kills the child (tokio `kill_on_drop`), so a
/// node that dies takes its engines with it; the manager also records the pid
/// on disk for the case where the node is killed without dropping anything.
pub struct Processus {
    pub pid: u32,
    pub port: u16,
    pub journal: Arc<Mutex<Journal>>,
    sortie: watch::Receiver<Sortie>,
    commandes: mpsc::Sender<Commande>,
    pub demarre: Instant,
    /// The stdout/stderr readers: they end at EOF, i.e. once the process has
    /// exited and everything it printed is in the journal.
    lecteurs: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl Processus {
    /// Spawns `binaire args...` with `env`, piping its output into the journal.
    pub fn lancer(
        binaire: &Path,
        args: &[String],
        env: &[(String, String)],
        port: u16,
        journal: Arc<Mutex<Journal>>,
    ) -> Result<Self> {
        let mut cmd = Command::new(binaire);
        cmd.args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in env {
            cmd.env(k, v);
        }
        if let Some(dir) = binaire.parent() {
            // Shared libraries shipped next to the binary (ggml-*.dylib/.so/.dll).
            cmd.current_dir(dir);
        }
        let mut enfant = cmd
            .spawn()
            .map_err(|e| anyhow!("cannot start {}: {e}", binaire.display()))?;
        let pid = enfant.id().ok_or_else(|| anyhow!("process exited at once"))?;
        {
            let mut j = journal.lock().unwrap();
            j.ajouter(format!(
                "[laruche] start pid {pid}: {} {}",
                binaire.display(),
                args.join(" ")
            ));
        }
        let mut lecteurs = Vec::new();
        for flux in [
            enfant.stdout.take().map(|s| Box::pin(s) as std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>),
            enfant.stderr.take().map(|s| Box::pin(s) as std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>),
        ]
        .into_iter()
        .flatten()
        {
            let j = journal.clone();
            lecteurs.push(tokio::spawn(async move {
                let mut lignes = BufReader::new(flux).lines();
                while let Ok(Some(l)) = lignes.next_line().await {
                    if let Ok(mut j) = j.lock() {
                        j.ajouter(l);
                    }
                }
            }));
        }
        let (tx_sortie, sortie) = watch::channel(Sortie::EnCours);
        let (commandes, mut rx_cmd) = mpsc::channel::<Commande>(4);
        let j2 = journal.clone();
        tokio::spawn(async move {
            let mut enfant = enfant;
            loop {
                tokio::select! {
                    statut = enfant.wait() => {
                        let code = statut.ok().and_then(|s| s.code());
                        if let Ok(mut j) = j2.lock() {
                            j.ajouter(format!("[laruche] exit pid {pid}: code {code:?}"));
                        }
                        let _ = tx_sortie.send(Sortie::Termine(code));
                        return;
                    }
                    cmd = rx_cmd.recv() => {
                        let Some(Commande::Arreter { grace, fait }) = cmd else { continue };
                        terminer_doucement(pid);
                        let attendu = tokio::time::timeout(grace, enfant.wait()).await;
                        let code = match attendu {
                            Ok(Ok(s)) => s.code(),
                            _ => {
                                if let Ok(mut j) = j2.lock() {
                                    j.ajouter(format!("[laruche] pid {pid} ignored the stop request, killing"));
                                }
                                let _ = enfant.kill().await;
                                None
                            }
                        };
                        if let Ok(mut j) = j2.lock() {
                            j.ajouter(format!("[laruche] stopped pid {pid}: code {code:?}"));
                        }
                        let _ = tx_sortie.send(Sortie::Termine(code));
                        let _ = fait.send(());
                        return;
                    }
                }
            }
        });
        Ok(Self {
            pid,
            port,
            journal,
            sortie,
            commandes,
            demarre: Instant::now(),
            lecteurs: Mutex::new(lecteurs),
        })
    }

    /// After an exit: waits (briefly) for the last lines to land in the journal,
    /// so a diagnosis reads what the process said before dying.
    pub async fn attendre_journal(&self) {
        let handles: Vec<_> = self.lecteurs.lock().map(|mut l| l.drain(..).collect()).unwrap_or_default();
        for h in handles {
            let _ = tokio::time::timeout(Duration::from_secs(1), h).await;
        }
    }

    pub fn sortie(&self) -> Sortie {
        self.sortie.borrow().clone()
    }

    pub fn abonner_sortie(&self) -> watch::Receiver<Sortie> {
        self.sortie.clone()
    }

    /// Polls `/health` until 200 (ready), or the process exits, or `delai`
    /// passes. 503 means "loading", reported through `en_chargement`. A 200 is
    /// trusted only if OUR process is still alive and, when the server names
    /// its model, the name is `alias`: another server that grabbed the same
    /// port in the meantime must not pass for ours.
    pub async fn attendre_pret(
        &self,
        delai: Duration,
        alias: &str,
        mut en_chargement: impl FnMut(),
    ) -> Result<(), AttentePret> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| AttentePret::Erreur(e.to_string()))?;
        let url = format!("http://127.0.0.1:{}/health", self.port);
        let depart = Instant::now();
        let mut sortie = self.sortie.clone();
        let mut chargement_signale = false;
        loop {
            if let Sortie::Termine(code) = sortie.borrow_and_update().clone() {
                return Err(AttentePret::Termine(code));
            }
            match client.get(&url).send().await {
                Ok(r) if r.status().is_success() => {
                    if let Sortie::Termine(code) = sortie.borrow_and_update().clone() {
                        return Err(AttentePret::Termine(code));
                    }
                    if self.repond_sous_le_nom(&client, alias).await {
                        return Ok(());
                    }
                    // Someone else answers on this port: our process will
                    // report its bind failure shortly; keep waiting for it.
                }
                Ok(r) if r.status().as_u16() == 503 && !chargement_signale => {
                    en_chargement();
                    chargement_signale = true;
                }
                _ => {}
            }
            if depart.elapsed() > delai {
                return Err(AttentePret::Delai);
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                _ = sortie.changed() => {}
            }
        }
    }

    /// `GET /v1/models`: the served model id must be our alias. A server that
    /// does not answer that endpoint is given the benefit of the doubt.
    async fn repond_sous_le_nom(&self, client: &reqwest::Client, alias: &str) -> bool {
        let url = format!("http://127.0.0.1:{}/v1/models", self.port);
        let Ok(r) = client.get(&url).send().await else { return true };
        if !r.status().is_success() {
            return true;
        }
        let Ok(v) = r.json::<serde_json::Value>().await else { return true };
        match v["data"].as_array() {
            Some(liste) if !liste.is_empty() => liste
                .iter()
                .any(|m| m["id"].as_str().map(|id| id == alias).unwrap_or(false)),
            _ => true,
        }
    }

    /// Graceful stop: SIGTERM (Unix) or TerminateProcess (Windows), then kill
    /// after `grace`. Resolves once the process is gone.
    pub async fn arreter(&self, grace: Duration) {
        let (fait, attente) = tokio::sync::oneshot::channel();
        if self
            .commandes
            .send(Commande::Arreter { grace, fait })
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(grace + Duration::from_secs(5), attente).await;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttentePret {
    /// Exited before answering (bad model, port taken, out of memory...).
    Termine(Option<i32>),
    Delai,
    Erreur(String),
}

#[cfg(unix)]
fn terminer_doucement(pid: u32) {
    // SIGTERM lets llama-server release its GPU buffers. No libc dependency:
    // `kill` exists on every Unix LaRuche runs on.
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
}

#[cfg(not(unix))]
fn terminer_doucement(_pid: u32) {
    // Windows has no gentle signal; the caller's `kill()` after the grace
    // period is the stop. llama-server saves nothing on exit, so nothing is lost.
}

/// Is a process with this pid alive AND running an executable called
/// llama-server? Used before killing a pid recorded by a previous run: a pid
/// gets reused, and a user's own server is never ours to stop.
pub fn est_un_llama_server(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
    sys.process(Pid::from_u32(pid))
        .map(|p| {
            // The short name is truncated on some systems (16 chars on macOS):
            // the executable path and the command line are checked too.
            let nom = p.name().to_string_lossy().to_lowercase();
            let exe = p
                .exe()
                .and_then(|e| e.file_name())
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let cmd0 = p
                .cmd()
                .first()
                .map(|c| c.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            [nom, exe, cmd0].iter().any(|s| s.contains("llama-server"))
        })
        .unwrap_or(false)
}

/// Kills a pid that `est_un_llama_server` confirmed.
pub fn tuer(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true);
    sys.process(Pid::from_u32(pid)).map(|p| p.kill()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_journal_reste_borne_et_masque_les_secrets() {
        let mut j = Journal::nouveau(None);
        j.max_lignes = 3;
        for i in 0..10 {
            j.ajouter(format!("ligne {i}"));
        }
        assert_eq!(j.dernieres(10), vec!["ligne 7", "ligne 8", "ligne 9"]);
        assert_eq!(masquer_secrets("--api-key sk-123 --port 1"), "--api-key *** --port 1");
        assert_eq!(masquer_secrets("GET /x?token=abc HTTP"), "GET /x?token=*** HTTP");
        assert_eq!(masquer_secrets("Authorization: Bearer abcdef"), "Authorization: Bearer ***");
        assert_eq!(masquer_secrets("hf_abcdefghijklmnop"), "hf_***");
    }
}
