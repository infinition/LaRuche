//! # laruche-local: the engine LaRuche ships and drives
//!
//! - [`binaire`]: where `llama-server` comes from (shipped, profile, PATH, variable);
//! - [`processus`]: one child process, its journal, its stop;
//! - [`moteur`]: the manager, one engine per role (chat, embeddings), with
//!   readiness, crash recovery within bounds, and no orphans.
//!
//! Model files (GGUF catalog, downloads) come in the following modules.

pub mod binaire;
pub mod catalogue;
pub mod gguf;
pub mod modeles;
pub mod moteur;
pub mod processus;
pub mod telechargements;

pub use binaire::{Binaire, Provenance, VERSION_EPINGLEE};
pub use moteur::{Cause, ConfigMoteur, ErreurMoteur, EtatMoteur, Gestionnaire, Phase, Role};
pub use gguf::{MetaGguf, RoleProbable};
pub use modeles::{DossierModeles, EtatFichier, Modele, Notes};
pub use processus::Journal;
pub use telechargements::{CauseErreur, EtatTache, EtatTelechargement, Reprise, Telechargements};
