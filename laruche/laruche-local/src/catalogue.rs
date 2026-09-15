//! The curated catalog: a short list of models LaRuche knows how to fetch,
//! with their role, their approximate size and, for vision models, the
//! projector that goes with them. Sizes and checksums are NOT trusted from
//! this list: they are resolved from the Hugging Face API (same origin as the
//! file, over HTTPS) at download time, and the sha256 is verified after.
//!
//! Recommendations for a machine are computed elsewhere (onboarding); this
//! is only what exists and where.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct EntreeCatalogue {
    /// Stable key, e.g. `nomic-embed-text-v1.5-q8`.
    pub cle: &'static str,
    pub nom: &'static str,
    pub role: &'static str,
    /// Hugging Face repository and file inside it.
    pub depot: &'static str,
    pub fichier: &'static str,
    /// The multimodal projector file in the same repository, when vision
    /// needs one.
    pub mmproj: Option<&'static str>,
    /// Rough size in MiB, for the list (the real one comes from the API).
    pub taille_mio_approx: u64,
    /// Minimum RAM (or VRAM) in GiB to run comfortably, a conservative estimate.
    pub ram_gio_min: u32,
    pub description_fr: &'static str,
    pub description_en: &'static str,
    pub licence: &'static str,
    /// Capabilities the maintainers checked with the shipped engine version:
    /// "chat", "outils" (tool calls), "vision", "embeddings".
    pub capacites: &'static [&'static str],
}

pub const CATALOGUE: &[EntreeCatalogue] = &[
    EntreeCatalogue {
        cle: "nomic-embed-text-v1.5-q8",
        nom: "Nomic Embed Text v1.5 (Q8_0)",
        role: "embeddings",
        depot: "nomic-ai/nomic-embed-text-v1.5-GGUF",
        fichier: "nomic-embed-text-v1.5.Q8_0.gguf",
        mmproj: None,
        taille_mio_approx: 140,
        ram_gio_min: 1,
        description_fr: "Le modèle d'embeddings par défaut de LaRuche : léger, multilingue correct, 768 dimensions, contexte 2 048 tokens. Recommandé pour la mémoire.",
        description_en: "LaRuche's default embedding model: light, decent multilingual, 768 dimensions, 2,048-token context. Recommended for the memory.",
        licence: "Apache-2.0",
        capacites: &["embeddings"],
    },
    EntreeCatalogue {
        cle: "bge-m3-q8",
        nom: "BGE-M3 (Q8_0)",
        role: "embeddings",
        depot: "gpustack/bge-m3-GGUF",
        fichier: "bge-m3-Q8_0.gguf",
        mmproj: None,
        taille_mio_approx: 610,
        ram_gio_min: 2,
        description_fr: "Embeddings multilingues plus précis (1 024 dimensions, contexte 8 192 tokens), quatre fois plus lourd que Nomic.",
        description_en: "More accurate multilingual embeddings (1,024 dimensions, 8,192-token context), four times heavier than Nomic.",
        licence: "MIT",
        capacites: &["embeddings"],
    },
    EntreeCatalogue {
        cle: "qwen3-4b-instruct-q4km",
        nom: "Qwen3 4B Instruct (Q4_K_M)",
        role: "chat",
        depot: "unsloth/Qwen3-4B-Instruct-2507-GGUF",
        fichier: "Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        mmproj: None,
        taille_mio_approx: 2500,
        ram_gio_min: 6,
        description_fr: "Petit modèle de chat rapide, bon en français, gère les appels d'outils. Un bon premier modèle local.",
        description_en: "Small, fast chat model, good in French, handles tool calls. A good first local model.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "qwen3-8b-q4km",
        nom: "Qwen3 8B (Q4_K_M)",
        role: "chat",
        depot: "unsloth/Qwen3-8B-GGUF",
        fichier: "Qwen3-8B-Q4_K_M.gguf",
        mmproj: None,
        taille_mio_approx: 5000,
        ram_gio_min: 10,
        description_fr: "Plus capable que le 4B pour l'agent (outils, raisonnement), pour une machine avec 16 Go ou un GPU.",
        description_en: "More capable than the 4B for the agent (tools, reasoning), for a machine with 16 GB or a GPU.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "gemma-3-4b-it-q4km",
        nom: "Gemma 3 4B Instruct (Q4_K_M) + vision",
        role: "chat",
        depot: "ggml-org/gemma-3-4b-it-GGUF",
        fichier: "gemma-3-4b-it-Q4_K_M.gguf",
        mmproj: Some("mmproj-model-f16.gguf"),
        taille_mio_approx: 2500,
        ram_gio_min: 6,
        description_fr: "Chat multimodal : lit les images envoyées dans la conversation grâce à son projecteur (téléchargé avec lui).",
        description_en: "Multimodal chat: reads images sent in the conversation through its projector (downloaded with it).",
        licence: "Gemma Terms of Use",
        capacites: &["chat", "vision"],
    },
    EntreeCatalogue {
        cle: "qwen2.5-vl-7b-q4km",
        nom: "Qwen2.5-VL 7B Instruct (Q4_K_M) + vision",
        role: "chat",
        depot: "ggml-org/Qwen2.5-VL-7B-Instruct-GGUF",
        fichier: "Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf",
        mmproj: Some("mmproj-Qwen2.5-VL-7B-Instruct-f16.gguf"),
        taille_mio_approx: 4700,
        ram_gio_min: 12,
        description_fr: "Vision plus fine que Gemma 3 4B, pour une machine avec 16 Go ou un GPU.",
        description_en: "Finer vision than Gemma 3 4B, for a machine with 16 GB or a GPU.",
        licence: "Apache-2.0",
        capacites: &["chat", "vision"],
    },
];

pub fn par_cle(cle: &str) -> Option<&'static EntreeCatalogue> {
    CATALOGUE.iter().find(|e| e.cle == cle)
}

/// Download URL of a file in a Hugging Face repository.
pub fn url_hf(depot: &str, fichier: &str) -> String {
    format!("https://huggingface.co/{depot}/resolve/main/{fichier}")
}

/// What the Hugging Face API says about a file: size and sha256 (LFS oid).
#[derive(Debug, Clone, Serialize)]
pub struct FaitsHf {
    pub taille: u64,
    pub sha256: Option<String>,
}

pub async fn faits_hf(client: &reqwest::Client, depot: &str, fichier: &str) -> anyhow::Result<FaitsHf> {
    let url = format!("https://huggingface.co/api/models/{depot}/tree/main");
    let liste: serde_json::Value = client.get(&url).send().await?.error_for_status()?.json().await?;
    let e = liste
        .as_array()
        .and_then(|a| a.iter().find(|x| x["path"].as_str() == Some(fichier)))
        .ok_or_else(|| anyhow::anyhow!("{fichier} not found in {depot}"))?;
    let taille = e["size"].as_u64().or_else(|| e["lfs"]["size"].as_u64()).unwrap_or(0);
    let sha256 = e["lfs"]["oid"].as_str().filter(|s| s.len() == 64).map(|s| s.to_string());
    Ok(FaitsHf { taille, sha256 })
}
