//! Per-model engine settings (Settings → Local models → a model's settings).
//! Load-time settings only live here: context, GPU layers, threads, batch,
//! cache types, flash attention, expert options. Generation settings
//! (temperature, top-p...) travel with each request and are the chat's.
//!
//! Stored in `<foyer>/models/reglages.json`, keyed by catalog id.

use laruche_local::ConfigMoteur;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct ReglagesModele {
    #[serde(default)]
    pub ctx: Option<u32>,
    /// "auto" | "all" | "0" | a number
    #[serde(default)]
    pub ngl: Option<String>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub batch: Option<u32>,
    #[serde(default)]
    pub ubatch: Option<u32>,
    #[serde(default)]
    pub parallel: Option<u32>,
    #[serde(default)]
    pub flash_attn: Option<String>,
    #[serde(default)]
    pub cache_type_k: Option<String>,
    #[serde(default)]
    pub cache_type_v: Option<String>,
    #[serde(default)]
    pub args_experts: Vec<String>,
    /// Embedding models only.
    #[serde(default)]
    pub pooling: Option<String>,
}

/// `<foyer>/models/reglages.json`.
fn chemin(foyer: &Path) -> std::path::PathBuf {
    foyer.join("models").join("reglages.json")
}

pub(crate) fn charger(foyer: &Path) -> HashMap<String, ReglagesModele> {
    std::fs::read_to_string(chemin(foyer))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub(crate) fn enregistrer(foyer: &Path, tous: &HashMap<String, ReglagesModele>) -> anyhow::Result<()> {
    let p = chemin(foyer);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(tous)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

pub(crate) fn pour(foyer: &Path, id: &str) -> ReglagesModele {
    charger(foyer).remove(id).unwrap_or_default()
}

/// Lays the saved settings of `id` over a default configuration.
pub(crate) fn appliquer(foyer: &Path, id: &str, cfg: &mut ConfigMoteur) {
    let r = pour(foyer, id);
    if let Some(c) = r.ctx {
        cfg.ctx = c;
    }
    if let Some(n) = &r.ngl {
        cfg.ngl = n.clone();
    }
    if r.threads.is_some() {
        cfg.threads = r.threads;
    }
    if r.batch.is_some() {
        cfg.batch = r.batch;
    }
    if r.ubatch.is_some() {
        cfg.ubatch = r.ubatch;
    }
    if r.parallel.is_some() {
        cfg.parallel = r.parallel;
    }
    if r.flash_attn.is_some() {
        cfg.flash_attn = r.flash_attn.clone();
    }
    if r.cache_type_k.is_some() {
        cfg.cache_type_k = r.cache_type_k.clone();
    }
    if r.cache_type_v.is_some() {
        cfg.cache_type_v = r.cache_type_v.clone();
    }
    if r.pooling.is_some() && cfg.embeddings {
        cfg.pooling = r.pooling.clone();
    }
    cfg.args_experts = r.args_experts.clone();
}
