//! The engine manager: one `llama-server` per role (chat, embeddings), started
//! on demand, watched, restarted within bounds, stopped cleanly, never
//! orphaned, never confused with a server the user runs themselves.
//!
//! Phases, as the interface shows them:
//!   Arrete -> Demarrage (process spawned) -> Chargement (/health says 503,
//!   the model is being read) -> Pret (/health 200, verified) -> Arret ->
//!   Arrete; or Erreur (start failed: the message says why) or Crash (exited
//!   while ready: restarted up to 3 times in 10 minutes, then Erreur).
//!
//! Ports are picked on loopback in 8420..8499, one per role; a port grabbed
//! between the check and the spawn is detected in the log and another one
//! is tried. Each start records `<foyer>/moteurs/run/<role>.json` (pid, port,
//! model); the next start finds a leftover of a previous, unclean exit and
//! kills it only if that pid still runs a `llama-server` on that port.

use crate::binaire::{self, Binaire};
use crate::processus::{AttentePret, Journal, Processus, Sortie};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Chat,
    Embeddings,
}

impl Role {
    pub fn nom(&self) -> &'static str {
        match self {
            Role::Chat => "chat",
            Role::Embeddings => "embeddings",
        }
    }
    pub fn depuis(s: &str) -> Option<Role> {
        match s {
            "chat" => Some(Role::Chat),
            "embeddings" => Some(Role::Embeddings),
            _ => None,
        }
    }
}

/// Everything the process is started with. Load-time settings only: the
/// generation settings (temperature...) travel with each request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigMoteur {
    pub modele: PathBuf,
    /// Multimodal projector (vision), when the model has one.
    #[serde(default)]
    pub mmproj: Option<PathBuf>,
    /// Name the OpenAI-compatible API answers to.
    pub alias: String,
    /// 0: the model's own training context.
    #[serde(default)]
    pub ctx: u32,
    /// "auto", "all", or a number of layers.
    #[serde(default = "ngl_auto")]
    pub ngl: String,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub batch: Option<u32>,
    #[serde(default)]
    pub ubatch: Option<u32>,
    #[serde(default)]
    pub parallel: Option<u32>,
    /// One KV buffer shared by the slots (`-kvu`): several slots without
    /// multiplying the cache, each able to use the whole context. Emitted with
    /// `--no-cache-idle-slots`: by default a unified server clears every idle
    /// slot when another one starts a task and only keeps a RAM copy that it
    /// restores when at least a quarter of it is still a prefix of the new
    /// prompt. A conversation whose prompt grew in the middle (a tool learned
    /// mid-session) fell just under that bar and was re-read in full; with the
    /// slots left alone, the conversation keeps its KV and reuses whatever
    /// prefix still matches. When the buffer is full the server purges an idle
    /// slot on its own.
    #[serde(default)]
    pub kv_unified: bool,
    /// "on" | "off" | "auto"
    #[serde(default)]
    pub flash_attn: Option<String>,
    #[serde(default)]
    pub cache_type_k: Option<String>,
    #[serde(default)]
    pub cache_type_v: Option<String>,
    /// Embedding server (`--embeddings`), with an optional pooling override.
    #[serde(default)]
    pub embeddings: bool,
    #[serde(default)]
    pub pooling: Option<String>,
    /// Expert options, one token each, validated against the allowlist.
    #[serde(default)]
    pub args_experts: Vec<String>,
    /// How long a start may take before it is declared failed.
    #[serde(default = "delai_pret_defaut")]
    pub delai_pret_s: u64,
    /// Extra environment for the process (backend selection such as
    /// `CUDA_VISIBLE_DEVICES`, or a test double's switches). Not exposed in
    /// the interface.
    #[serde(default)]
    pub env: Vec<(String, String)>,
}

fn ngl_auto() -> String {
    "auto".into()
}
fn delai_pret_defaut() -> u64 {
    180
}

impl ConfigMoteur {
    pub fn pour_embeddings(modele: PathBuf, alias: String) -> Self {
        Self {
            modele,
            mmproj: None,
            alias,
            ctx: 0,
            ngl: "auto".into(),
            threads: None,
            batch: None,
            ubatch: None,
            parallel: None,
            kv_unified: false,
            flash_attn: None,
            cache_type_k: None,
            cache_type_v: None,
            embeddings: true,
            pooling: None,
            args_experts: Vec::new(),
            delai_pret_s: 180,
            env: Vec::new(),
        }
    }

    pub fn pour_chat(modele: PathBuf, alias: String, ctx: u32) -> Self {
        Self {
            modele,
            mmproj: None,
            alias,
            ctx,
            ngl: "auto".into(),
            threads: None,
            batch: None,
            ubatch: None,
            parallel: None,
            kv_unified: false,
            flash_attn: None,
            cache_type_k: None,
            cache_type_v: None,
            embeddings: false,
            pooling: None,
            args_experts: Vec::new(),
            delai_pret_s: 180,
            env: Vec::new(),
        }
    }
}

/// Options an expert may not pass: they would take the process out of
/// LaRuche's hands (address, port, model, network downloads, key, log file).
pub const OPTIONS_RESERVEES: &[&str] = &[
    "--host", "--port", "-m", "--model", "-mm", "--mmproj", "-mmu", "--mmproj-url", "-mu", "--model-url",
    "-hf", "-hfr", "--hf-repo", "-hff", "--hf-file", "--hf-token", "--api-key", "--api-key-file",
    "--log-file", "--models-dir", "--models-preset", "--models-max", "--models-autoload",
    "--ui", "--webui", "--no-ui", "--no-webui", "--props", "--embedding", "--embeddings",
    "--alias", "-a", "--ui-mcp-proxy", "--webui-mcp-proxy", "--path", "--api-prefix",
];

/// Refuses reserved options and anything that is not a plain token (no
/// shell metacharacters ever reach a shell, since there is no shell, but a
/// stray `;` in an argument is still a sign of confusion).
pub fn valider_args_experts(args: &[String]) -> Result<()> {
    for a in args {
        let a = a.trim();
        if a.is_empty() {
            return Err(anyhow!("empty argument"));
        }
        let cle = a.split('=').next().unwrap_or(a);
        if OPTIONS_RESERVEES.contains(&cle) {
            return Err(anyhow!("option managed by LaRuche, not accepted: {cle}"));
        }
        if a.chars().any(|c| c.is_control()) {
            return Err(anyhow!("control character in argument"));
        }
    }
    Ok(())
}

/// The argument list handed to llama-server, in order, no shell involved.
pub fn construire_args(cfg: &ConfigMoteur, port: u16) -> Result<Vec<String>> {
    valider_args_experts(&cfg.args_experts)?;
    let mut a: Vec<String> = vec![
        "-m".into(),
        cfg.modele.to_string_lossy().into_owned(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--no-webui".into(),
        "--alias".into(),
        cfg.alias.clone(),
        "-ngl".into(),
        cfg.ngl.clone(),
    ];
    if cfg.ctx > 0 {
        a.push("-c".into());
        a.push(cfg.ctx.to_string());
    }
    if let Some(t) = cfg.threads {
        a.push("-t".into());
        a.push(t.to_string());
    }
    if let Some(b) = cfg.batch {
        a.push("-b".into());
        a.push(b.to_string());
    }
    if let Some(u) = cfg.ubatch {
        a.push("-ub".into());
        a.push(u.to_string());
    }
    if let Some(p) = cfg.parallel {
        a.push("-np".into());
        a.push(p.to_string());
    }
    if cfg.kv_unified {
        a.push("-kvu".into());
        a.push("--no-cache-idle-slots".into());
        // Hybrid/recurrent models need intermediate states to reuse a prefix.
        // The default 8192-token spacing misses our ~5k stable prefix entirely.
        a.push("--checkpoint-min-step".into());
        a.push("1024".into());
    }
    if let Some(f) = &cfg.flash_attn {
        a.push("-fa".into());
        a.push(f.clone());
    }
    if let Some(k) = &cfg.cache_type_k {
        a.push("-ctk".into());
        a.push(k.clone());
    }
    if let Some(v) = &cfg.cache_type_v {
        a.push("-ctv".into());
        a.push(v.clone());
    }
    if let Some(m) = &cfg.mmproj {
        a.push("--mmproj".into());
        a.push(m.to_string_lossy().into_owned());
    }
    if cfg.embeddings {
        a.push("--embeddings".into());
        if let Some(p) = &cfg.pooling {
            a.push("--pooling".into());
            a.push(p.clone());
        }
    }
    a.extend(cfg.args_experts.iter().map(|s| s.trim().to_string()));
    Ok(a)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Arrete,
    Demarrage,
    Chargement,
    Pret,
    Arret,
    Erreur,
    Crash,
}

/// Why a start failed, in terms the interface can translate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    MoteurIntrouvable,
    ModeleIntrouvable,
    PortOccupe,
    MemoireInsuffisante,
    ModeleIncompatible,
    Delai,
    ArgumentInvalide,
    CrashRepete,
    Autre,
}

#[derive(Debug, Clone, Serialize)]
pub struct EtatMoteur {
    pub role: Role,
    pub phase: Phase,
    pub cause: Option<Cause>,
    pub message: Option<String>,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub modele: Option<PathBuf>,
    pub alias: Option<String>,
    pub depuis_ts: Option<i64>,
    pub redemarrages: u32,
    pub maj_ts: i64,
}

impl EtatMoteur {
    fn arrete(role: Role) -> Self {
        Self {
            role,
            phase: Phase::Arrete,
            cause: None,
            message: None,
            port: None,
            pid: None,
            modele: None,
            alias: None,
            depuis_ts: None,
            redemarrages: 0,
            maj_ts: now(),
        }
    }
    pub fn url(&self) -> Option<String> {
        match (self.phase, self.port) {
            (Phase::Pret, Some(p)) => Some(format!("http://127.0.0.1:{p}")),
            _ => None,
        }
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// What a previous run recorded about a started engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Marque {
    pid: u32,
    port: u16,
    binaire: PathBuf,
    modele: PathBuf,
    demarre_ts: i64,
}

struct Instance {
    processus: Arc<Processus>,
    config: ConfigMoteur,
    /// Set when WE asked it to stop: an exit then is not a crash.
    arret_demande: Arc<std::sync::atomic::AtomicBool>,
    generation: u64,
}

pub struct Gestionnaire {
    foyer: PathBuf,
    binaire: RwLock<Option<Binaire>>,
    instances: tokio::sync::Mutex<HashMap<Role, Instance>>,
    etats: HashMap<Role, watch::Sender<EtatMoteur>>,
    journaux: HashMap<Role, Arc<Mutex<Journal>>>,
    generation: std::sync::atomic::AtomicU64,
    /// Restart timestamps per role, to bound crash recovery.
    redemarrages: Mutex<HashMap<Role, Vec<Instant>>>,
    /// One start at a time per role: a second caller waits, then finds the
    /// engine ready with the same configuration and returns at once.
    verrous: HashMap<Role, tokio::sync::Mutex<()>>,
    /// Roles the USER stopped: an on-demand start (a memory write, a chat
    /// request) must not undo that; only an explicit start or a new
    /// configuration does.
    arrets_manuels: Mutex<std::collections::HashSet<Role>>,
    /// Last time each role was asked for (a request routed to it): what the
    /// idle unload measures.
    utilisations: Mutex<HashMap<Role, Instant>>,
}

pub const PORT_MIN: u16 = 8420;
pub const PORT_MAX: u16 = 8499;
const REDEMARRAGES_MAX: usize = 3;
const FENETRE_REDEMARRAGES: Duration = Duration::from_secs(600);

impl Gestionnaire {
    /// `foyer` is LaRuche's data directory (`moteurs/run` and `moteurs/logs` live under it).
    pub fn nouveau(foyer: PathBuf) -> Arc<Self> {
        let mut etats = HashMap::new();
        let mut journaux = HashMap::new();
        let mut verrous = HashMap::new();
        for role in [Role::Chat, Role::Embeddings] {
            etats.insert(role, watch::channel(EtatMoteur::arrete(role)).0);
            verrous.insert(role, tokio::sync::Mutex::new(()));
            let fichier = foyer.join("moteurs").join("logs").join(format!("llama-{}.log", role.nom()));
            journaux.insert(role, Arc::new(Mutex::new(Journal::nouveau(Some(fichier)))));
        }
        let g = Arc::new(Self {
            binaire: RwLock::new(binaire::localiser(&foyer)),
            foyer,
            instances: tokio::sync::Mutex::new(HashMap::new()),
            etats,
            journaux,
            generation: std::sync::atomic::AtomicU64::new(1),
            redemarrages: Mutex::new(HashMap::new()),
            verrous,
            arrets_manuels: Mutex::new(std::collections::HashSet::new()),
            utilisations: Mutex::new(HashMap::new()),
        });
        g.nettoyer_marques();
        g
    }

    pub fn foyer(&self) -> &Path {
        &self.foyer
    }

    pub fn binaire(&self) -> Option<Binaire> {
        self.binaire.read().unwrap().clone()
    }

    /// Looks for the engine again (after an install, or a changed variable).
    pub fn redetecter(&self) -> Option<Binaire> {
        let b = binaire::localiser(&self.foyer);
        *self.binaire.write().unwrap() = b.clone();
        b
    }

    /// Uses a specific binary (tests, or a path chosen in the settings).
    pub fn definir_binaire(&self, b: Option<Binaire>) {
        *self.binaire.write().unwrap() = b;
    }

    pub fn etat(&self, role: Role) -> EtatMoteur {
        self.etats[&role].borrow().clone()
    }

    pub fn abonner(&self, role: Role) -> watch::Receiver<EtatMoteur> {
        self.etats[&role].subscribe()
    }

    /// What the engine process really uses right now: resident memory and CPU
    /// share, from the OS. None when not running. "Ready" says the process
    /// answers; this says whether it is actually working (or idle).
    pub fn ressources(&self, role: Role) -> Option<serde_json::Value> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = self.etat(role).pid?;
        let mut sys = System::new();
        let p = Pid::from_u32(pid);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[p]), true, ProcessRefreshKind::everything());
        // CPU usage needs two samples: a short second refresh.
        std::thread::sleep(std::time::Duration::from_millis(120));
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[p]), true, ProcessRefreshKind::everything());
        let proc_ = sys.process(p)?;
        Some(serde_json::json!({
            "memoire_residente": proc_.memory(),
            "cpu_pct": proc_.cpu_usage(),
            "depuis_s": proc_.run_time(),
        }))
    }

    pub fn journal(&self, role: Role, n: usize) -> Vec<String> {
        self.journaux[&role].lock().map(|j| j.dernieres(n)).unwrap_or_default()
    }

    pub async fn config(&self, role: Role) -> Option<ConfigMoteur> {
        self.instances.lock().await.get(&role).map(|i| i.config.clone())
    }

    fn publier(&self, role: Role, f: impl FnOnce(&mut EtatMoteur)) {
        self.etats[&role].send_modify(|e| {
            f(e);
            e.maj_ts = now();
        });
    }

    fn chemin_marque(&self, role: Role) -> PathBuf {
        self.foyer.join("moteurs").join("run").join(format!("{}.json", role.nom()))
    }

    /// Kills leftovers of a previous run that died without stopping its engines:
    /// only a pid we recorded, still running a llama-server. Anything else
    /// (pid reused by another program, a server the user started) is left alone.
    fn nettoyer_marques(&self) {
        for role in [Role::Chat, Role::Embeddings] {
            let chemin = self.chemin_marque(role);
            let Ok(texte) = std::fs::read_to_string(&chemin) else { continue };
            if let Ok(m) = serde_json::from_str::<Marque>(&texte) {
                if crate::processus::est_un_llama_server(m.pid) {
                    tracing::warn!(pid = m.pid, port = m.port, role = role.nom(), "local engine: leftover of a previous run, stopping it");
                    crate::processus::tuer(m.pid);
                }
            }
            let _ = std::fs::remove_file(&chemin);
        }
    }

    fn ecrire_marque(&self, role: Role, m: &Marque) {
        let chemin = self.chemin_marque(role);
        if let Some(p) = chemin.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::write(&chemin, serde_json::to_string_pretty(m).unwrap_or_default());
    }

    /// A free loopback port in the range, skipping `exclure` (the other role's
    /// port, ports that just failed). The scan starts at an offset derived from
    /// our pid so two LaRuche processes on one machine do not both grab the
    /// first free port at the same instant.
    async fn choisir_port(&self, exclure: &[u16]) -> Option<u16> {
        let n = (PORT_MAX - PORT_MIN + 1) as u32;
        let depart = std::process::id() % n;
        for i in 0..n {
            let p = PORT_MIN + ((depart + i) % n) as u16;
            if exclure.contains(&p) {
                continue;
            }
            if std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
                return Some(p);
            }
        }
        None
    }

    /// Starts (or restarts with a new configuration) the engine of `role` and
    /// waits until it answers `/health`. Returns the base URL when ready.
    pub async fn demarrer(self: &Arc<Self>, role: Role, cfg: ConfigMoteur) -> Result<String, ErreurMoteur> {
        let _verrou = self.verrous[&role].lock().await;
        self.arrets_manuels.lock().unwrap().remove(&role);
        self.utilisations.lock().unwrap().insert(role, Instant::now());
        // Same model, same settings, already ready: nothing to do.
        {
            let inst = self.instances.lock().await;
            if let Some(i) = inst.get(&role) {
                let e = self.etat(role);
                if i.config == cfg && e.phase == Phase::Pret && i.processus.sortie() == Sortie::EnCours {
                    return Ok(e.url().unwrap_or_default());
                }
            }
        }
        self.arreter(role).await;
        let Some(binaire) = self.binaire() else {
            let err = ErreurMoteur { cause: Cause::MoteurIntrouvable, message: "llama-server not found".into() };
            self.publier(role, |e| {
                e.phase = Phase::Erreur;
                e.cause = Some(err.cause);
                e.message = Some(err.message.clone());
            });
            return Err(err);
        };
        if !cfg.modele.is_file() {
            let err = ErreurMoteur {
                cause: Cause::ModeleIntrouvable,
                message: format!("model file not found: {}", cfg.modele.display()),
            };
            self.publier(role, |e| {
                e.phase = Phase::Erreur;
                e.cause = Some(err.cause);
                e.message = Some(err.message.clone());
                e.modele = Some(cfg.modele.clone());
            });
            return Err(err);
        }
        if let Some(m) = &cfg.mmproj {
            if !m.is_file() {
                let err = ErreurMoteur {
                    cause: Cause::ModeleIntrouvable,
                    message: format!("projector file not found: {}", m.display()),
                };
                self.publier(role, |e| {
                    e.phase = Phase::Erreur;
                    e.cause = Some(err.cause);
                    e.message = Some(err.message.clone());
                });
                return Err(err);
            }
        }
        let generation = self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let mut exclure: Vec<u16> = {
            let inst = self.instances.lock().await;
            inst.values().map(|i| i.processus.port).collect()
        };
        let mut derniere = ErreurMoteur { cause: Cause::Autre, message: "no attempt".into() };
        for tentative in 0..5 {
            let Some(port) = self.choisir_port(&exclure).await else {
                derniere = ErreurMoteur { cause: Cause::PortOccupe, message: "no free port in 8420..8499".into() };
                break;
            };
            let args = match construire_args(&cfg, port) {
                Ok(a) => a,
                Err(e) => {
                    derniere = ErreurMoteur { cause: Cause::ArgumentInvalide, message: e.to_string() };
                    break;
                }
            };
            let journal = self.journaux[&role].clone();
            self.publier(role, |e| {
                e.phase = Phase::Demarrage;
                e.cause = None;
                e.message = None;
                e.port = Some(port);
                e.pid = None;
                e.modele = Some(cfg.modele.clone());
                e.alias = Some(cfg.alias.clone());
                e.depuis_ts = Some(now());
            });
            let processus = match Processus::lancer(&binaire.chemin, &args, &cfg.env, port, journal.clone()) {
                Ok(p) => Arc::new(p),
                Err(e) => {
                    derniere = ErreurMoteur { cause: Cause::MoteurIntrouvable, message: e.to_string() };
                    break;
                }
            };
            self.publier(role, |e| e.pid = Some(processus.pid));
            self.ecrire_marque(
                role,
                &Marque {
                    pid: processus.pid,
                    port,
                    binaire: binaire.chemin.clone(),
                    modele: cfg.modele.clone(),
                    demarre_ts: now(),
                },
            );
            let arret_demande = Arc::new(std::sync::atomic::AtomicBool::new(false));
            {
                let mut inst = self.instances.lock().await;
                inst.insert(
                    role,
                    Instance {
                        processus: processus.clone(),
                        config: cfg.clone(),
                        arret_demande: arret_demande.clone(),
                        generation,
                    },
                );
            }
            let ceci = self.clone();
            let issue = processus
                .attendre_pret(Duration::from_secs(cfg.delai_pret_s.max(5)), &cfg.alias, || {
                    ceci.publier(role, |e| e.phase = Phase::Chargement);
                })
                .await;
            match issue {
                Ok(()) => {
                    self.publier(role, |e| {
                        e.phase = Phase::Pret;
                        e.cause = None;
                        e.message = None;
                    });
                    self.surveiller(role, processus.clone(), arret_demande, generation, cfg.clone());
                    tracing::info!(role = role.nom(), port, modele = %cfg.modele.display(), "local engine ready");
                    return Ok(format!("http://127.0.0.1:{port}"));
                }
                Err(AttentePret::Termine(code)) => {
                    processus.attendre_journal().await;
                    let (cause, message) = self.diagnostiquer(role, code);
                    self.instances.lock().await.remove(&role);
                    let _ = std::fs::remove_file(self.chemin_marque(role));
                    derniere = ErreurMoteur { cause, message };
                    if cause == Cause::PortOccupe && tentative < 4 {
                        exclure.push(port);
                        continue; // another port
                    }
                    break;
                }
                Err(AttentePret::Delai) => {
                    processus.arreter(Duration::from_secs(5)).await;
                    self.instances.lock().await.remove(&role);
                    let _ = std::fs::remove_file(self.chemin_marque(role));
                    derniere = ErreurMoteur {
                        cause: Cause::Delai,
                        message: format!("not ready after {} s", cfg.delai_pret_s),
                    };
                    break;
                }
                Err(AttentePret::Erreur(m)) => {
                    processus.arreter(Duration::from_secs(5)).await;
                    self.instances.lock().await.remove(&role);
                    derniere = ErreurMoteur { cause: Cause::Autre, message: m };
                    break;
                }
            }
        }
        let err = derniere;
        self.publier(role, |e| {
            e.phase = Phase::Erreur;
            e.cause = Some(err.cause);
            e.message = Some(err.message.clone());
            e.pid = None;
        });
        tracing::warn!(role = role.nom(), cause = ?err.cause, message = %err.message, "local engine failed to start");
        Err(err)
    }

    /// Reads the tail of the journal to name the failure.
    fn diagnostiquer(&self, role: Role, code: Option<i32>) -> (Cause, String) {
        let j = self.journaux[&role].lock().unwrap();
        // The FIRST error line names the cause ("wrong number of tensors",
        // "couldn't bind"); the later ones are wrappers ("failed to load
        // model", "exiting due to model loading error").
        let derniere_erreur = j
            .dernieres(60)
            .into_iter()
            .find(|l| {
                let b = l.to_lowercase();
                (b.contains("error") || b.contains("fatal") || b.contains("failed")) && !b.starts_with("[laruche]")
            })
            .map(|l| l.chars().take(300).collect::<String>())
            .unwrap_or_else(|| format!("exited with code {code:?}"));
        let cause = if j.contient(&["couldn't bind", "address already in use", "bind failed"]) {
            Cause::PortOccupe
        } else if j.contient(&["no such file", "failed to open", "does not exist", "file not found"]) {
            Cause::ModeleIntrouvable
        } else if j.contient(&["out of memory", "failed to allocate", "insufficient memory", "cannot allocate"]) {
            Cause::MemoireInsuffisante
        } else if j.contient(&["unknown model architecture", "unsupported", "unknown architecture", "invalid magic", "not a gguf", "failed to load model"]) {
            Cause::ModeleIncompatible
        } else {
            Cause::Autre
        };
        (cause, derniere_erreur)
    }

    /// Watches a ready engine: an unexpected exit is a crash, restarted with
    /// short delays, at most three times in ten minutes.
    fn surveiller(
        self: &Arc<Self>,
        role: Role,
        processus: Arc<Processus>,
        arret_demande: Arc<std::sync::atomic::AtomicBool>,
        generation: u64,
        cfg: ConfigMoteur,
    ) {
        let ceci = self.clone();
        tokio::spawn(async move {
            let mut rx = processus.abonner_sortie();
            loop {
                let sortie = rx.borrow_and_update().clone();
                if let Sortie::Termine(code) = sortie {
                    if arret_demande.load(std::sync::atomic::Ordering::SeqCst) {
                        return; // ours: `arreter` publishes the state
                    }
                    // Still the instance we watch? A newer start replaced it otherwise.
                    {
                        let inst = ceci.instances.lock().await;
                        match inst.get(&role) {
                            Some(i) if i.generation == generation => {}
                            _ => return,
                        }
                    }
                    ceci.instances.lock().await.remove(&role);
                    let _ = std::fs::remove_file(ceci.chemin_marque(role));
                    let recents = {
                        let mut r = ceci.redemarrages.lock().unwrap();
                        let liste = r.entry(role).or_default();
                        liste.retain(|t| t.elapsed() < FENETRE_REDEMARRAGES);
                        liste.push(Instant::now());
                        liste.len()
                    };
                    if recents > REDEMARRAGES_MAX {
                        tracing::error!(role = role.nom(), code = ?code, "local engine crashed repeatedly, giving up");
                        ceci.publier(role, |e| {
                            e.phase = Phase::Erreur;
                            e.cause = Some(Cause::CrashRepete);
                            e.message = Some(format!("crashed {recents} times in 10 minutes (last code {code:?})"));
                            e.pid = None;
                        });
                        return;
                    }
                    let delai = Duration::from_secs(match recents {
                        1 => 2,
                        2 => 5,
                        _ => 15,
                    });
                    tracing::warn!(role = role.nom(), code = ?code, delai_s = delai.as_secs(), "local engine crashed, restarting");
                    ceci.publier(role, |e| {
                        e.phase = Phase::Crash;
                        e.message = Some(format!("exited with code {code:?}, restarting in {} s", delai.as_secs()));
                        e.pid = None;
                        e.redemarrages = recents as u32;
                    });
                    tokio::time::sleep(delai).await;
                    let _ = ceci.demarrer(role, cfg.clone()).await;
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        });
    }

    /// The user's stop: holds until an explicit start or a new configuration.
    pub async fn arreter_manuellement(&self, role: Role) {
        self.arrets_manuels.lock().unwrap().insert(role);
        self.arreter(role).await;
    }

    /// How long since a request last asked for this role's engine.
    pub fn inactif_depuis(&self, role: Role) -> Option<Duration> {
        self.utilisations.lock().unwrap().get(&role).map(|t| t.elapsed())
    }

    pub fn est_arrete_manuellement(&self, role: Role) -> bool {
        self.arrets_manuels.lock().unwrap().contains(&role)
    }

    /// Stops the engine of `role` if running. Idempotent.
    pub async fn arreter(&self, role: Role) {
        let inst = self.instances.lock().await.remove(&role);
        if let Some(i) = inst {
            i.arret_demande.store(true, std::sync::atomic::Ordering::SeqCst);
            self.publier(role, |e| e.phase = Phase::Arret);
            i.processus.arreter(Duration::from_secs(8)).await;
            let _ = std::fs::remove_file(self.chemin_marque(role));
            tracing::info!(role = role.nom(), "local engine stopped");
        }
        let redemarrages = self.etat(role).redemarrages;
        self.publier(role, |e| {
            *e = EtatMoteur::arrete(role);
            e.redemarrages = redemarrages;
        });
    }

    /// Shutdown: every engine, in parallel.
    pub async fn arreter_tout(&self) {
        let (a, b) = tokio::join!(self.arreter(Role::Chat), self.arreter(Role::Embeddings));
        let _ = (a, b);
    }

    /// Base URL of a ready engine.
    pub fn url(&self, role: Role) -> Option<String> {
        self.etat(role).url()
    }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ErreurMoteur {
    pub cause: Cause,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_options_reservees_sont_refusees_et_les_autres_passent() {
        assert!(valider_args_experts(&["--port".into(), "1".into()]).is_err());
        assert!(valider_args_experts(&["--host=0.0.0.0".into()]).is_err());
        assert!(valider_args_experts(&["--api-key".into()]).is_err());
        assert!(valider_args_experts(&["--models-dir".into()]).is_err());
        assert!(valider_args_experts(&["--mlock".into(), "-fa".into(), "on".into()]).is_ok());
        assert!(valider_args_experts(&["a\nb".into()]).is_err());
    }

    #[test]
    fn la_ligne_de_commande_est_construite_sans_shell() {
        let mut cfg = ConfigMoteur::pour_chat("/tmp/un modèle.gguf".into(), "chat".into(), 8192);
        cfg.mmproj = Some("/tmp/mmproj.gguf".into());
        cfg.threads = Some(6);
        cfg.args_experts = vec!["--mlock".into()];
        let a = construire_args(&cfg, 8421).unwrap();
        assert_eq!(&a[..2], &["-m".to_string(), "/tmp/un modèle.gguf".to_string()]);
        assert!(a.windows(2).any(|w| w == ["--port", "8421"]));
        assert!(a.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
        assert!(a.windows(2).any(|w| w == ["-c", "8192"]));
        assert!(a.windows(2).any(|w| w == ["--mmproj", "/tmp/mmproj.gguf"]));
        assert!(a.contains(&"--no-webui".to_string()));
        assert_eq!(a.last().unwrap(), "--mlock");
        assert!(!a.contains(&"--embeddings".to_string()));
        let e = ConfigMoteur::pour_embeddings("/tmp/e.gguf".into(), "emb".into());
        let a = construire_args(&e, 8422).unwrap();
        assert!(a.contains(&"--embeddings".to_string()));
        assert!(!a.contains(&"-c".to_string()), "ctx 0 = model default, no flag");
        // A unified KV keeps its idle slots: the flag travels with `-kvu`, never alone.
        assert!(!a.contains(&"-kvu".to_string()) && !a.contains(&"--no-cache-idle-slots".to_string()));
        cfg.parallel = Some(2);
        cfg.kv_unified = true;
        let a = construire_args(&cfg, 8421).unwrap();
        assert!(a.windows(2).any(|w| w == ["-np", "2"]));
        assert!(a.windows(2).any(|w| w == ["-kvu", "--no-cache-idle-slots"]));
        assert!(a.windows(2).any(|w| w == ["--checkpoint-min-step", "1024"]));
    }
}
