//! GGUF header reader: what a model file says about itself, without loading
//! it. Enough to tell a chat model from an embedding model from a multimodal
//! projector, to show quantization, architecture, context and dimension, and
//! to refuse a file that is not a GGUF at all. Capabilities are NEVER guessed
//! from the file name.
//!
//! Format (little-endian): magic `GGUF`, u32 version (2 or 3), u64 tensor
//! count, u64 kv count, then kv pairs `string key, u32 type, value`. Arrays
//! (the tokenizer's vocabulary, tens of thousands of strings) are skipped
//! element by element; reading stops after the kv section, well before the
//! tensors, and after a hard byte budget so a hostile file cannot make the
//! scan crawl.

use serde::Serialize;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct MetaGguf {
    pub version: u32,
    pub tenseurs: u64,
    pub architecture: Option<String>,
    pub nom: Option<String>,
    /// `general.type`: "model", "mmproj", "adapter"... when present (newer files).
    pub genre: Option<String>,
    pub quantification: Option<String>,
    pub contexte: Option<u64>,
    /// Hidden size (`<arch>.embedding_length`): the vector dimension for embedders.
    pub dimension: Option<u64>,
    pub couches: Option<u64>,
    /// Attention heads and KV heads (grouped-query attention shrinks the KV cache).
    pub tetes: Option<u64>,
    pub tetes_kv: Option<u64>,
    /// `<arch>.attention.causal == false` is the signature of an encoder (embeddings).
    pub causal: Option<bool>,
    pub pooling: Option<u64>,
    /// `general.size_label` ("7B", "137M") or a parameter count when present.
    pub taille_params: Option<String>,
    /// A CLIP/vision projector (`clip.*` keys, `general.type == mmproj`).
    pub projecteur: bool,
    /// Vision encoder present in this file (projectors say so themselves).
    pub vision: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleProbable {
    Chat,
    Embeddings,
    Projecteur,
    Inconnu,
}

impl MetaGguf {
    /// What the metadata says the file is for. "Inconnu" when it says nothing
    /// decisive: the interface then shows "not verified" rather than a guess.
    pub fn role_probable(&self) -> RoleProbable {
        if self.projecteur {
            return RoleProbable::Projecteur;
        }
        if self.causal == Some(false) || self.pooling.is_some() {
            return RoleProbable::Embeddings;
        }
        match self.architecture.as_deref() {
            Some(a) if ["bert", "nomic-bert", "jina-bert-v2", "xlm-roberta", "gemma-embedding", "gemma_embedding"].contains(&a) => {
                RoleProbable::Embeddings
            }
            Some(_) if self.causal.is_none() && self.tenseurs > 0 => RoleProbable::Chat,
            Some(_) => RoleProbable::Chat,
            None => RoleProbable::Inconnu,
        }
    }
}

const TYPE_UINT8: u32 = 0;
const TYPE_INT8: u32 = 1;
const TYPE_UINT16: u32 = 2;
const TYPE_INT16: u32 = 3;
const TYPE_UINT32: u32 = 4;
const TYPE_INT32: u32 = 5;
const TYPE_FLOAT32: u32 = 6;
const TYPE_BOOL: u32 = 7;
const TYPE_STRING: u32 = 8;
const TYPE_ARRAY: u32 = 9;
const TYPE_UINT64: u32 = 10;
const TYPE_INT64: u32 = 11;
const TYPE_FLOAT64: u32 = 12;

/// Never read more than this from the header section: a real header is a few
/// megabytes at most (the vocabulary), anything larger is not worth parsing.
const BUDGET_OCTETS: u64 = 64 * 1024 * 1024;
const MAX_KV: u64 = 4096;
const MAX_CHAINE: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
enum Valeur {
    Entier(i128),
    Reel(f64),
    Bool(bool),
    Chaine(String),
    /// Arrays are not kept (only their presence matters), except tiny ones.
    Tableau(#[allow(dead_code)] usize),
}

struct Lecteur<R: Read + Seek> {
    r: R,
    lus: u64,
}

impl<R: Read + Seek> Lecteur<R> {
    fn octets(&mut self, n: usize) -> std::io::Result<Vec<u8>> {
        self.lus += n as u64;
        if self.lus > BUDGET_OCTETS {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "gguf header too large"));
        }
        let mut b = vec![0u8; n];
        self.r.read_exact(&mut b)?;
        Ok(b)
    }
    fn u32(&mut self) -> std::io::Result<u32> {
        Ok(u32::from_le_bytes(self.octets(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> std::io::Result<u64> {
        Ok(u64::from_le_bytes(self.octets(8)?.try_into().unwrap()))
    }
    fn chaine(&mut self) -> std::io::Result<String> {
        let n = self.u64()?;
        if n > MAX_CHAINE {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "gguf string too long"));
        }
        Ok(String::from_utf8_lossy(&self.octets(n as usize)?).into_owned())
    }
    fn sauter(&mut self, n: u64) -> std::io::Result<()> {
        self.lus += n;
        if self.lus > BUDGET_OCTETS {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "gguf header too large"));
        }
        self.r.seek(SeekFrom::Current(n as i64))?;
        Ok(())
    }
    fn valeur(&mut self, t: u32, garder: bool) -> std::io::Result<Valeur> {
        Ok(match t {
            TYPE_UINT8 => Valeur::Entier(self.octets(1)?[0] as i128),
            TYPE_INT8 => Valeur::Entier(self.octets(1)?[0] as i8 as i128),
            TYPE_UINT16 => Valeur::Entier(u16::from_le_bytes(self.octets(2)?.try_into().unwrap()) as i128),
            TYPE_INT16 => Valeur::Entier(i16::from_le_bytes(self.octets(2)?.try_into().unwrap()) as i128),
            TYPE_UINT32 => Valeur::Entier(self.u32()? as i128),
            TYPE_INT32 => Valeur::Entier(i32::from_le_bytes(self.octets(4)?.try_into().unwrap()) as i128),
            TYPE_FLOAT32 => Valeur::Reel(f32::from_le_bytes(self.octets(4)?.try_into().unwrap()) as f64),
            TYPE_BOOL => Valeur::Bool(self.octets(1)?[0] != 0),
            TYPE_STRING => {
                if garder {
                    Valeur::Chaine(self.chaine()?)
                } else {
                    let n = self.u64()?;
                    self.sauter(n)?;
                    Valeur::Chaine(String::new())
                }
            }
            TYPE_UINT64 => Valeur::Entier(self.u64()? as i128),
            TYPE_INT64 => Valeur::Entier(i64::from_le_bytes(self.octets(8)?.try_into().unwrap()) as i128),
            TYPE_FLOAT64 => Valeur::Reel(f64::from_le_bytes(self.octets(8)?.try_into().unwrap())),
            TYPE_ARRAY => {
                let et = self.u32()?;
                let n = self.u64()?;
                // Fixed-size elements are skipped in one seek; strings and
                // nested arrays element by element.
                let taille_fixe = match et {
                    TYPE_UINT8 | TYPE_INT8 | TYPE_BOOL => Some(1u64),
                    TYPE_UINT16 | TYPE_INT16 => Some(2),
                    TYPE_UINT32 | TYPE_INT32 | TYPE_FLOAT32 => Some(4),
                    TYPE_UINT64 | TYPE_INT64 | TYPE_FLOAT64 => Some(8),
                    _ => None,
                };
                match taille_fixe {
                    Some(s) => self.sauter(n.saturating_mul(s))?,
                    None => {
                        for _ in 0..n {
                            self.valeur(et, false)?;
                        }
                    }
                }
                Valeur::Tableau(n as usize)
            }
            autre => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("unknown gguf value type {autre}"),
                ))
            }
        })
    }
}

/// Name of a `general.file_type` (ggml `LLAMA_FTYPE_*`).
pub fn nom_quantification(ft: i128) -> Option<&'static str> {
    Some(match ft {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4_MOE",
        _ => return None,
    })
}

/// Reads the header of `chemin`. Errors: not a GGUF (magic), truncated,
/// unsupported version, oversized header.
pub fn lire(chemin: &Path) -> std::io::Result<MetaGguf> {
    let f = std::fs::File::open(chemin)?;
    lire_depuis(std::io::BufReader::new(f))
}

pub fn lire_depuis<R: Read + Seek>(r: R) -> std::io::Result<MetaGguf> {
    let mut l = Lecteur { r, lus: 0 };
    let magic = l.octets(4)?;
    if &magic != b"GGUF" {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not a GGUF file (bad magic)"));
    }
    let version = l.u32()?;
    if !(2..=3).contains(&version) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("unsupported gguf version {version}")));
    }
    let tenseurs = l.u64()?;
    let n_kv = l.u64()?;
    if n_kv > MAX_KV {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "gguf: too many metadata entries"));
    }
    let mut meta = MetaGguf {
        version,
        tenseurs,
        ..Default::default()
    };
    let mut cles = Vec::with_capacity(n_kv as usize);
    for _ in 0..n_kv {
        let cle = l.chaine()?;
        let t = l.u32()?;
        // Keep the values of the keys we care about; skip the rest (the
        // tokenizer's arrays in particular) without allocating.
        let garder = !cle.starts_with("tokenizer.") || cle == "tokenizer.chat_template";
        let v = l.valeur(t, garder)?;
        cles.push((cle, v));
    }
    let chaine = |k: &str| -> Option<String> {
        cles.iter().find(|(c, _)| c == k).and_then(|(_, v)| match v {
            Valeur::Chaine(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        })
    };
    let entier = |k: &str| -> Option<i128> {
        cles.iter().find(|(c, _)| c == k).and_then(|(_, v)| match v {
            Valeur::Entier(n) => Some(*n),
            Valeur::Reel(f) => Some(*f as i128),
            _ => None,
        })
    };
    let booleen = |k: &str| -> Option<bool> {
        cles.iter().find(|(c, _)| c == k).and_then(|(_, v)| match v {
            Valeur::Bool(b) => Some(*b),
            _ => None,
        })
    };
    meta.architecture = chaine("general.architecture");
    meta.nom = chaine("general.name").or_else(|| chaine("general.basename"));
    meta.genre = chaine("general.type");
    meta.quantification = entier("general.file_type").and_then(nom_quantification).map(|s| s.to_string());
    meta.taille_params = chaine("general.size_label").or_else(|| {
        entier("general.parameter_count").map(|n| {
            if n >= 1_000_000_000 {
                format!("{:.1}B", n as f64 / 1e9)
            } else {
                format!("{}M", n / 1_000_000)
            }
        })
    });
    let a_cle_clip = cles.iter().any(|(c, _)| c.starts_with("clip."));
    meta.projecteur = meta.genre.as_deref() == Some("mmproj") || meta.architecture.as_deref() == Some("clip") || (a_cle_clip && meta.architecture.is_none());
    meta.vision = booleen("clip.has_vision_encoder").unwrap_or(false) || (meta.projecteur && a_cle_clip);
    if let Some(arch) = meta.architecture.clone() {
        meta.contexte = entier(&format!("{arch}.context_length")).map(|n| n as u64);
        meta.dimension = entier(&format!("{arch}.embedding_length")).map(|n| n as u64);
        meta.couches = entier(&format!("{arch}.block_count")).map(|n| n as u64);
        meta.tetes = entier(&format!("{arch}.attention.head_count")).map(|n| n as u64);
        meta.tetes_kv = entier(&format!("{arch}.attention.head_count_kv")).map(|n| n as u64);
        meta.causal = booleen(&format!("{arch}.attention.causal"));
        meta.pooling = entier(&format!("{arch}.pooling_type")).map(|n| n as u64);
    }
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Builds a minimal GGUF header in memory.
    fn gguf(kv: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"GGUF");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&42u64.to_le_bytes());
        b.extend_from_slice(&(kv.len() as u64).to_le_bytes());
        for (k, t, v) in kv {
            b.extend_from_slice(&(k.len() as u64).to_le_bytes());
            b.extend_from_slice(k.as_bytes());
            b.extend_from_slice(&t.to_le_bytes());
            b.extend_from_slice(v);
        }
        b
    }
    fn s(v: &str) -> Vec<u8> {
        let mut b = (v.len() as u64).to_le_bytes().to_vec();
        b.extend_from_slice(v.as_bytes());
        b
    }
    fn u32v(v: u32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    #[test]
    fn un_modele_d_embeddings_se_reconnait_a_ses_metadonnees() {
        let mut tableau = 8u32.to_le_bytes().to_vec(); // array of strings
        tableau.extend_from_slice(&3u64.to_le_bytes());
        for t in ["a", "b", "c"] {
            tableau.extend_from_slice(&s(t));
        }
        let b = gguf(&[
            ("general.architecture", TYPE_STRING, s("nomic-bert")),
            ("general.name", TYPE_STRING, s("nomic-embed-text-v1.5")),
            ("general.file_type", TYPE_UINT32, u32v(7)),
            ("nomic-bert.context_length", TYPE_UINT32, u32v(2048)),
            ("nomic-bert.embedding_length", TYPE_UINT32, u32v(768)),
            ("nomic-bert.attention.causal", TYPE_BOOL, vec![0]),
            ("tokenizer.ggml.tokens", TYPE_ARRAY, tableau),
        ]);
        let m = lire_depuis(Cursor::new(b)).unwrap();
        assert_eq!(m.architecture.as_deref(), Some("nomic-bert"));
        assert_eq!(m.quantification.as_deref(), Some("Q8_0"));
        assert_eq!(m.dimension, Some(768));
        assert_eq!(m.contexte, Some(2048));
        assert_eq!(m.role_probable(), RoleProbable::Embeddings);
        assert!(!m.projecteur);
    }

    #[test]
    fn un_projecteur_et_un_modele_de_chat_se_distinguent() {
        let p = gguf(&[
            ("general.type", TYPE_STRING, s("mmproj")),
            ("general.architecture", TYPE_STRING, s("clip")),
            ("clip.has_vision_encoder", TYPE_BOOL, vec![1]),
        ]);
        let m = lire_depuis(Cursor::new(p)).unwrap();
        assert_eq!(m.role_probable(), RoleProbable::Projecteur);
        assert!(m.vision);
        let c = gguf(&[
            ("general.architecture", TYPE_STRING, s("qwen3")),
            ("general.file_type", TYPE_UINT32, u32v(15)),
            ("qwen3.context_length", TYPE_UINT32, u32v(40960)),
        ]);
        let m = lire_depuis(Cursor::new(c)).unwrap();
        assert_eq!(m.role_probable(), RoleProbable::Chat);
        assert_eq!(m.quantification.as_deref(), Some("Q4_K_M"));
    }

    #[test]
    fn un_fichier_qui_n_est_pas_un_gguf_est_refuse() {
        assert!(lire_depuis(Cursor::new(b"<!doctype html><html>".to_vec())).is_err());
        let mut b = b"GGUF".to_vec();
        b.extend_from_slice(&9u32.to_le_bytes());
        assert!(lire_depuis(Cursor::new(b)).is_err(), "unsupported version");
        let mut c = b"GGUF".to_vec();
        c.extend_from_slice(&3u32.to_le_bytes());
        assert!(lire_depuis(Cursor::new(c)).is_err(), "truncated");
    }
}
