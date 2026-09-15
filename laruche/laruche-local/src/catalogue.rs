//! The curated catalog: models LaRuche knows how to fetch, with their role,
//! their quantizations, and, for vision models, the projector that goes with
//! them. Sizes and checksums are NOT trusted from this list: they are resolved
//! from the Hugging Face API (same origin as the file, over HTTPS) at download
//! time, and the sha256 is verified after. Every repository and file name
//! below was checked against that API when the list was written.
//!
//! Recommendations for a machine are computed elsewhere (onboarding); this
//! is only what exists and where.

use serde::Serialize;

/// One downloadable file of an entry: a quantization.
#[derive(Debug, Clone, Serialize)]
pub struct Variante {
    /// "Q4_K_M", "Q6_K", "Q8_0", "MXFP4"...
    pub quant: &'static str,
    pub fichier: &'static str,
    /// Rough size in MiB, for the list (the real one comes from the API).
    pub taille_mio_approx: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntreeCatalogue {
    /// Stable key, e.g. `qwen3-8b`.
    pub cle: &'static str,
    pub nom: &'static str,
    pub role: &'static str,
    /// Hugging Face repository holding every variant and the projector.
    pub depot: &'static str,
    /// Smallest first: the first one is what "download" picks by default.
    pub variantes: &'static [Variante],
    /// The multimodal projector file in the same repository, when vision
    /// needs one.
    pub mmproj: Option<&'static str>,
    /// Minimum RAM (or VRAM) in GiB to run the smallest variant comfortably, a
    /// conservative estimate.
    pub ram_gio_min: u32,
    pub description_fr: &'static str,
    pub description_en: &'static str,
    pub licence: &'static str,
    /// Capabilities the model's own template and llama.cpp support:
    /// "chat", "outils" (tool calls), "vision", "embeddings". Declared by
    /// the model's documentation, not measured by LaRuche for each file.
    pub capacites: &'static [&'static str],
}

impl EntreeCatalogue {
    pub fn variante(&self, quant: Option<&str>) -> Option<&'static Variante> {
        match quant {
            Some(q) => self.variantes.iter().find(|v| v.quant.eq_ignore_ascii_case(q)),
            None => self.variantes.first(),
        }
    }
    /// The file name kept for the "already in the folder" check, any variant.
    pub fn fichiers(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.variantes.iter().map(|v| v.fichier)
    }
}

const fn v(quant: &'static str, fichier: &'static str, mio: u64) -> Variante {
    Variante { quant, fichier, taille_mio_approx: mio }
}

pub const CATALOGUE: &[EntreeCatalogue] = &[
    // ── Embeddings ──────────────────────────────────────────────────
    EntreeCatalogue {
        cle: "nomic-embed-text-v1.5",
        nom: "Nomic Embed Text v1.5",
        role: "embeddings",
        depot: "nomic-ai/nomic-embed-text-v1.5-GGUF",
        variantes: &[v("Q8_0", "nomic-embed-text-v1.5.Q8_0.gguf", 140)],
        mmproj: None,
        ram_gio_min: 1,
        description_fr: "Le modèle d'embeddings par défaut de LaRuche : léger, multilingue correct, 768 dimensions, contexte 2 048 tokens. Recommandé pour la mémoire.",
        description_en: "LaRuche's default embedding model: light, decent multilingual, 768 dimensions, 2,048-token context. Recommended for the memory.",
        licence: "Apache-2.0",
        capacites: &["embeddings"],
    },
    EntreeCatalogue {
        cle: "embeddinggemma-300m",
        nom: "EmbeddingGemma 300M",
        role: "embeddings",
        depot: "ggml-org/embeddinggemma-300M-GGUF",
        variantes: &[v("Q8_0", "embeddinggemma-300M-Q8_0.gguf", 320)],
        mmproj: None,
        ram_gio_min: 1,
        description_fr: "Embeddings multilingues de Google, 768 dimensions, contexte 2 048 tokens. Une alternative à Nomic de qualité proche.",
        description_en: "Google's multilingual embeddings, 768 dimensions, 2,048-token context. An alternative to Nomic of similar quality.",
        licence: "Gemma Terms of Use",
        capacites: &["embeddings"],
    },
    EntreeCatalogue {
        cle: "bge-m3",
        nom: "BGE-M3",
        role: "embeddings",
        depot: "gpustack/bge-m3-GGUF",
        variantes: &[v("Q4_K_M", "bge-m3-Q4_K_M.gguf", 420), v("Q8_0", "bge-m3-Q8_0.gguf", 610)],
        mmproj: None,
        ram_gio_min: 2,
        description_fr: "Embeddings multilingues plus précis (1 024 dimensions, contexte 8 192 tokens), quatre fois plus lourd que Nomic.",
        description_en: "More accurate multilingual embeddings (1,024 dimensions, 8,192-token context), four times heavier than Nomic.",
        licence: "MIT",
        capacites: &["embeddings"],
    },
    // ── Chat, small ─────────────────────────────────────────────────
    EntreeCatalogue {
        cle: "llama-3.2-3b",
        nom: "Llama 3.2 3B Instruct",
        role: "chat",
        depot: "bartowski/Llama-3.2-3B-Instruct-GGUF",
        variantes: &[
            v("Q4_K_M", "Llama-3.2-3B-Instruct-Q4_K_M.gguf", 1930),
            v("Q6_K", "Llama-3.2-3B-Instruct-Q6_K.gguf", 2520),
            v("Q8_0", "Llama-3.2-3B-Instruct-Q8_0.gguf", 3270),
        ],
        mmproj: None,
        ram_gio_min: 5,
        description_fr: "Très petit et rapide, correct en français, appels d'outils basiques. Pour une machine modeste ou des réponses courtes.",
        description_en: "Very small and fast, decent in French, basic tool calls. For a modest machine or short replies.",
        licence: "Llama 3.2 Community License",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "phi-4-mini",
        nom: "Phi-4 mini Instruct (3.8B)",
        role: "chat",
        depot: "unsloth/Phi-4-mini-instruct-GGUF",
        variantes: &[
            v("Q4_K_M", "Phi-4-mini-instruct-Q4_K_M.gguf", 2380),
            v("Q6_K", "Phi-4-mini-instruct-Q6_K.gguf", 3010),
            v("Q8_0", "Phi-4-mini-instruct.Q8_0.gguf", 3890),
        ],
        mmproj: None,
        ram_gio_min: 5,
        description_fr: "Petit modèle de Microsoft, bon en raisonnement et en code pour sa taille, appels d'outils.",
        description_en: "Microsoft's small model, good at reasoning and code for its size, tool calls.",
        licence: "MIT",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "qwen3-4b-instruct",
        nom: "Qwen3 4B Instruct (2507)",
        role: "chat",
        depot: "unsloth/Qwen3-4B-Instruct-2507-GGUF",
        variantes: &[
            v("Q4_K_M", "Qwen3-4B-Instruct-2507-Q4_K_M.gguf", 2390),
            v("Q6_K", "Qwen3-4B-Instruct-2507-Q6_K.gguf", 3160),
            v("Q8_0", "Qwen3-4B-Instruct-2507-Q8_0.gguf", 4090),
        ],
        mmproj: None,
        ram_gio_min: 6,
        description_fr: "Petit modèle de chat rapide, bon en français, gère les appels d'outils. Un bon premier modèle local.",
        description_en: "Small, fast chat model, good in French, handles tool calls. A good first local model.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "gemma-3n-e2b",
        nom: "Gemma 3n E2B Instruct",
        role: "chat",
        depot: "unsloth/gemma-3n-E2B-it-GGUF",
        variantes: &[
            v("Q4_K_M", "gemma-3n-E2B-it-Q4_K_M.gguf", 2890),
            v("Q6_K", "gemma-3n-E2B-it-Q6_K.gguf", 4020),
            v("Q8_0", "gemma-3n-E2B-it-Q8_0.gguf", 4570),
        ],
        mmproj: None,
        ram_gio_min: 6,
        description_fr: "Le Gemma conçu pour les petites machines (2B effectifs). Texte seulement avec le moteur intégré : l'image et l'audio de Gemma 3n ne sont pas pris en charge par llama.cpp.",
        description_en: "The Gemma built for small machines (2B effective). Text only with the built-in engine: Gemma 3n's image and audio are not supported by llama.cpp.",
        licence: "Gemma Terms of Use",
        capacites: &["chat"],
    },
    EntreeCatalogue {
        cle: "gemma-3n-e4b",
        nom: "Gemma 3n E4B Instruct",
        role: "chat",
        depot: "unsloth/gemma-3n-E4B-it-GGUF",
        variantes: &[
            v("Q4_K_M", "gemma-3n-E4B-it-Q4_K_M.gguf", 4330),
            v("Q6_K", "gemma-3n-E4B-it-Q6_K.gguf", 5980),
            v("Q8_0", "gemma-3n-E4B-it-Q8_0.gguf", 7010),
        ],
        mmproj: None,
        ram_gio_min: 8,
        description_fr: "Gemma 3n en 4B effectifs : meilleur que le E2B, toujours sobre. Texte seulement avec le moteur intégré.",
        description_en: "Gemma 3n at 4B effective: better than the E2B, still frugal. Text only with the built-in engine.",
        licence: "Gemma Terms of Use",
        capacites: &["chat"],
    },
    // ── Chat with vision ────────────────────────────────────────────
    EntreeCatalogue {
        cle: "gemma-3-4b-it",
        nom: "Gemma 3 4B Instruct + vision",
        role: "chat",
        depot: "unsloth/gemma-3-4b-it-GGUF",
        variantes: &[
            v("Q4_K_M", "gemma-3-4b-it-Q4_K_M.gguf", 2380),
            v("Q6_K", "gemma-3-4b-it-Q6_K.gguf", 3040),
            v("Q8_0", "gemma-3-4b-it-Q8_0.gguf", 3940),
        ],
        mmproj: Some("mmproj-F16.gguf"),
        ram_gio_min: 6,
        description_fr: "Chat multimodal : lit les images envoyées dans la conversation grâce à son projecteur (téléchargé avec lui). Appels d'outils peu fiables.",
        description_en: "Multimodal chat: reads images sent in the conversation through its projector (downloaded with it). Tool calls unreliable.",
        licence: "Gemma Terms of Use",
        capacites: &["chat", "vision"],
    },
    EntreeCatalogue {
        cle: "gemma-3-12b-it",
        nom: "Gemma 3 12B Instruct + vision",
        role: "chat",
        depot: "unsloth/gemma-3-12b-it-GGUF",
        variantes: &[
            v("Q4_K_M", "gemma-3-12b-it-Q4_K_M.gguf", 6960),
            v("Q6_K", "gemma-3-12b-it-Q6_K.gguf", 9220),
            v("Q8_0", "gemma-3-12b-it-Q8_0.gguf", 11930),
        ],
        mmproj: Some("mmproj-F16.gguf"),
        ram_gio_min: 12,
        description_fr: "Le Gemma 3 de référence pour 16 Go et plus : excellent en français, vision incluse. Appels d'outils peu fiables.",
        description_en: "The reference Gemma 3 for 16 GB and up: excellent in French, vision included. Tool calls unreliable.",
        licence: "Gemma Terms of Use",
        capacites: &["chat", "vision"],
    },
    EntreeCatalogue {
        cle: "ornith-1.5-9b",
        nom: "Ornith 1.5 9B + vision",
        role: "chat",
        depot: "ornith-ai/Ornith-1.5-9B-GGUF",
        variantes: &[
            v("Q4_K_M", "Ornith-1.5-9B-Q4_K_M.gguf", 5510),
            v("Q5_K_M", "Ornith-1.5-9B-Q5_K_M.gguf", 6340),
            v("Q6_K", "Ornith-1.5-9B-Q6_K.gguf", 7210),
            v("Q8_0", "Ornith-1.5-9B-Q8_0.gguf", 9330),
        ],
        mmproj: Some("mmproj-Ornith-1.5-9B-BF16.gguf"),
        ram_gio_min: 10,
        description_fr: "Modèle récent (architecture Qwen 3.5) avec vision, vérifié avec le moteur intégré sur macOS : il décrit vraiment les images. Appels d'outils non vérifiés.",
        description_en: "Recent model (Qwen 3.5 architecture) with vision, verified with the built-in engine on macOS: it really describes images. Tool calls not verified.",
        licence: "MIT",
        capacites: &["chat", "vision"],
    },
    EntreeCatalogue {
        cle: "qwen2.5-vl-7b",
        nom: "Qwen2.5-VL 7B Instruct + vision",
        role: "chat",
        depot: "ggml-org/Qwen2.5-VL-7B-Instruct-GGUF",
        variantes: &[
            v("Q4_K_M", "Qwen2.5-VL-7B-Instruct-Q4_K_M.gguf", 4470),
            v("Q8_0", "Qwen2.5-VL-7B-Instruct-Q8_0.gguf", 7720),
        ],
        mmproj: Some("mmproj-Qwen2.5-VL-7B-Instruct-f16.gguf"),
        ram_gio_min: 10,
        description_fr: "Vision fine (lecture de documents, captures d'écran), pour une machine avec 16 Go ou un GPU.",
        description_en: "Fine vision (documents, screenshots), for a machine with 16 GB or a GPU.",
        licence: "Apache-2.0",
        capacites: &["chat", "vision"],
    },
    // ── Chat, mid and large ─────────────────────────────────────────
    EntreeCatalogue {
        cle: "qwen3-8b",
        nom: "Qwen3 8B",
        role: "chat",
        depot: "unsloth/Qwen3-8B-GGUF",
        variantes: &[
            v("Q4_K_M", "Qwen3-8B-Q4_K_M.gguf", 4790),
            v("Q6_K", "Qwen3-8B-Q6_K.gguf", 6410),
            v("Q8_0", "Qwen3-8B-Q8_0.gguf", 8300),
        ],
        mmproj: None,
        ram_gio_min: 10,
        description_fr: "Plus capable que le 4B pour l'agent (outils, raisonnement), pour une machine avec 16 Go ou un GPU.",
        description_en: "More capable than the 4B for the agent (tools, reasoning), for a machine with 16 GB or a GPU.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "qwen3-14b",
        nom: "Qwen3 14B",
        role: "chat",
        depot: "unsloth/Qwen3-14B-GGUF",
        variantes: &[
            v("Q4_K_M", "Qwen3-14B-Q4_K_M.gguf", 8580),
            v("Q6_K", "Qwen3-14B-Q6_K.gguf", 11560),
            v("Q8_0", "Qwen3-14B-Q8_0.gguf", 14970),
        ],
        mmproj: None,
        ram_gio_min: 14,
        description_fr: "Le meilleur Qwen3 dense pour 24 Go : agent solide, outils fiables, plus lent que le 8B.",
        description_en: "The best dense Qwen3 for 24 GB: solid agent, reliable tools, slower than the 8B.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "gpt-oss-20b",
        nom: "GPT-OSS 20B (MXFP4)",
        role: "chat",
        depot: "ggml-org/gpt-oss-20b-GGUF",
        variantes: &[v("MXFP4", "gpt-oss-20b-MXFP4.gguf", 11550)],
        mmproj: None,
        ram_gio_min: 16,
        description_fr: "Le modèle ouvert d'OpenAI : 21B dont 3,6B actifs (rapide en génération), raisonnement et appels d'outils, format natif MXFP4 sans autre quantification.",
        description_en: "OpenAI's open model: 21B with 3.6B active (fast generation), reasoning and tool calls, native MXFP4 format with no other quantization.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "qwen3-30b-a3b-instruct",
        nom: "Qwen3 30B-A3B Instruct (2507)",
        role: "chat",
        depot: "unsloth/Qwen3-30B-A3B-Instruct-2507-GGUF",
        variantes: &[
            v("Q4_K_M", "Qwen3-30B-A3B-Instruct-2507-Q4_K_M.gguf", 17700),
            v("Q6_K", "Qwen3-30B-A3B-Instruct-2507-Q6_K.gguf", 23930),
            v("Q8_0", "Qwen3-30B-A3B-Instruct-2507-Q8_0.gguf", 30980),
        ],
        mmproj: None,
        ram_gio_min: 22,
        description_fr: "Mixture of experts : la qualité d'un 30B avec la vitesse d'un 3B, à condition de loger 18 Go de poids. Pour 32 Go et plus.",
        description_en: "Mixture of experts: 30B quality at 3B speed, provided 18 GB of weights fit. For 32 GB and up.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils"],
    },
    EntreeCatalogue {
        cle: "mistral-small-3.2-24b",
        nom: "Mistral Small 3.2 24B + vision",
        role: "chat",
        depot: "unsloth/Mistral-Small-3.2-24B-Instruct-2506-GGUF",
        variantes: &[
            v("Q4_K_M", "Mistral-Small-3.2-24B-Instruct-2506-Q4_K_M.gguf", 13670),
            v("Q6_K", "Mistral-Small-3.2-24B-Instruct-2506-Q6_K.gguf", 18450),
            v("Q8_0", "Mistral-Small-3.2-24B-Instruct-2506-Q8_0.gguf", 23890),
        ],
        mmproj: Some("mmproj-F16.gguf"),
        ram_gio_min: 18,
        description_fr: "Le grand modèle européen : excellent en français, vision et appels d'outils. Pour 32 Go ou un GPU de 16 Go et plus.",
        description_en: "The large European model: excellent in French, vision and tool calls. For 32 GB or a 16 GB+ GPU.",
        licence: "Apache-2.0",
        capacites: &["chat", "outils", "vision"],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_cles_sont_uniques_et_les_variantes_ordonnees() {
        let mut vues = std::collections::HashSet::new();
        for e in CATALOGUE {
            assert!(vues.insert(e.cle), "duplicate key {}", e.cle);
            assert!(!e.variantes.is_empty(), "{} has no file", e.cle);
            for w in e.variantes.windows(2) {
                assert!(w[0].taille_mio_approx <= w[1].taille_mio_approx, "{}: smallest first", e.cle);
            }
            for f in e.fichiers() {
                assert!(f.ends_with(".gguf"));
            }
        }
        assert_eq!(par_cle("qwen3-8b").unwrap().variante(Some("q6_k")).unwrap().quant, "Q6_K");
        assert!(par_cle("qwen3-8b").unwrap().variante(Some("IQ1")).is_none());
    }
}
