//! The models folder: `<foyer>/models`, every GGUF in it, what each one is
//! (read from its header), and the operations the page offers: scan, import
//! (copied or referenced), delete, association with a projector, total size.
//!
//! What is remembered beyond the files themselves lives in
//! `<foyer>/models/catalogue.json`: where a file came from (URL, checksum),
//! which projector goes with which model, whether a file is a reference to
//! somewhere else on disk. The files are the truth: an entry whose file is
//! gone reads "not found", a file with no entry gets one at the next scan.
//!
//! Safety: the only files this module ever deletes are inside its folder;
//! a referenced file is unlinked from the catalog, never removed from disk;
//! names are validated, symlinks are read but not followed into other trees.

use crate::gguf::{self, MetaGguf, RoleProbable};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EtatFichier {
    Disponible,
    /// Still being written (size moving, or just modified): not ready.
    Incomplet,
    /// Not a GGUF, or a header this reader cannot parse.
    Incompatible,
    Introuvable,
    /// A download in progress owns this entry (see `telechargements`).
    Telechargement,
}

/// What the catalog remembers about a file, beyond what the file says.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Notes {
    /// Where it was downloaded from, to re-download it.
    #[serde(default)]
    pub source_url: Option<String>,
    /// Checksum from a trusted catalog entry, verified after download.
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub checksum_verifie: bool,
    /// Projector (id) associated with this chat model, and whether that
    /// association was confirmed by a load, or only declared by hand.
    #[serde(default)]
    pub projecteur: Option<String>,
    #[serde(default)]
    pub projecteur_verifie: bool,
    /// The user's role override ("chat" | "embeddings"), when the metadata is unclear.
    #[serde(default)]
    pub role_force: Option<String>,
    /// Absolute path of a file imported by reference (lives elsewhere).
    #[serde(default)]
    pub reference: Option<PathBuf>,
    #[serde(default)]
    pub ajoute_ts: Option<i64>,
    /// Human-readable label chosen at import/download.
    #[serde(default)]
    pub libelle: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Modele {
    pub id: String,
    pub nom: String,
    pub fichier: String,
    pub chemin: PathBuf,
    pub externe: bool,
    pub taille: u64,
    pub etat: EtatFichier,
    pub erreur: Option<String>,
    pub meta: Option<MetaGguf>,
    pub role: RoleProbable,
    /// Same size and fingerprint as another entry (id).
    pub doublon_de: Option<String>,
    pub empreinte: Option<String>,
    pub modifie_ts: i64,
    #[serde(flatten)]
    pub notes: Notes,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Catalogue {
    #[serde(default)]
    entrees: HashMap<String, Notes>,
}

pub struct DossierModeles {
    racine: PathBuf,
    catalogue: RwLock<Catalogue>,
    /// Last scan: id -> model, for the API and for stability checks.
    modeles: RwLock<Vec<Modele>>,
    /// Sizes seen at the previous scan, to tell a file still being written.
    tailles_precedentes: Mutex<HashMap<PathBuf, (u64, i64)>>,
    /// Files a download is writing right now (their `.part` sibling exists).
    en_telechargement: Mutex<Vec<PathBuf>>,
    /// Files whose header this process validated after writing them (an
    /// import, a download): available at once, whatever their mtime says.
    valides: Mutex<HashMap<PathBuf, (u64, i64)>>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A catalog id from a path: stable across scans, short, safe in URLs.
/// Prefer [`identifiant_dans`], which keeps the id of a file inside the
/// models folder stable when the whole profile moves.
pub fn identifiant(chemin: &Path) -> String {
    identifiant_de_cle(chemin, &chemin.to_string_lossy())
}

/// The id of `chemin` for the profile at `foyer`: a file inside
/// `<foyer>/models` is keyed by its name (the profile can move, the id
/// stays); a referenced file elsewhere is keyed by its absolute path.
pub fn identifiant_dans(foyer: &Path, chemin: &Path) -> String {
    let racine = foyer.join("models");
    let cle = match chemin.strip_prefix(&racine) {
        Ok(rel) => format!("models/{}", rel.to_string_lossy()),
        Err(_) => match (racine.canonicalize(), chemin.canonicalize()) {
            (Ok(r), Ok(c)) if c.starts_with(&r) => format!("models/{}", c.strip_prefix(&r).unwrap().to_string_lossy()),
            _ => chemin.to_string_lossy().into_owned(),
        },
    };
    identifiant_de_cle(chemin, &cle)
}

fn identifiant_de_cle(chemin: &Path, cle: &str) -> String {
    let h = blake3::hash(cle.as_bytes()).to_hex();
    let stem = chemin
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let stem: String = stem.chars().take(40).collect();
    format!("{}-{}", stem.trim_matches('-'), &h[..8])
}

/// A file name the folder accepts: one path component, a `.gguf` extension,
/// nothing that walks (`..`) or hides (leading dot), nothing exotic.
pub fn nom_valide(nom: &str) -> bool {
    !nom.is_empty()
        && nom.len() <= 255
        && !nom.starts_with('.')
        && !nom.contains(['/', '\\', '\0'])
        && nom != ".."
        && nom.to_lowercase().ends_with(".gguf")
        && !nom.chars().any(|c| c.is_control())
}

impl DossierModeles {
    pub fn ouvrir(foyer: &Path) -> Self {
        let racine = foyer.join("models");
        let _ = std::fs::create_dir_all(&racine);
        let catalogue = std::fs::read_to_string(racine.join("catalogue.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            racine,
            catalogue: RwLock::new(catalogue),
            modeles: RwLock::new(Vec::new()),
            tailles_precedentes: Mutex::new(HashMap::new()),
            en_telechargement: Mutex::new(Vec::new()),
            valides: Mutex::new(HashMap::new()),
        }
    }

    /// Records that `chemin` was just written completely and checked by us:
    /// the next scan reads it as available instead of "being written".
    pub fn marquer_valide(&self, chemin: &Path) {
        if let Ok(m) = std::fs::metadata(chemin) {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            self.valides.lock().unwrap().insert(chemin.to_path_buf(), (m.len(), mtime));
        }
    }

    pub fn racine(&self) -> &Path {
        &self.racine
    }

    /// The catalog id of a path, stable when the profile moves.
    pub fn identifiant(&self, chemin: &Path) -> String {
        let foyer = self.racine.parent().unwrap_or(&self.racine);
        identifiant_dans(foyer, chemin)
    }

    fn enregistrer_catalogue(&self) {
        let c = self.catalogue.read().unwrap();
        if let Ok(json) = serde_json::to_string_pretty(&*c) {
            let tmp = self.racine.join("catalogue.json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, self.racine.join("catalogue.json"));
            }
        }
    }

    pub fn notes(&self, id: &str) -> Option<Notes> {
        self.catalogue.read().unwrap().entrees.get(id).cloned()
    }

    pub fn modifier_notes(&self, id: &str, f: impl FnOnce(&mut Notes)) {
        {
            let mut c = self.catalogue.write().unwrap();
            let n = c.entrees.entry(id.to_string()).or_default();
            f(n);
        }
        self.enregistrer_catalogue();
    }

    /// Marks a path as being downloaded (shown as such, never read as ready).
    pub fn marquer_telechargement(&self, chemin: &Path, en_cours: bool) {
        let mut l = self.en_telechargement.lock().unwrap();
        l.retain(|p| p != chemin);
        if en_cours {
            l.push(chemin.to_path_buf());
        }
    }

    /// The last scan's result (call `scanner` first, or periodically).
    pub fn liste(&self) -> Vec<Modele> {
        self.modeles.read().unwrap().clone()
    }

    pub fn par_id(&self, id: &str) -> Option<Modele> {
        self.modeles.read().unwrap().iter().find(|m| m.id == id).cloned()
    }

    pub fn taille_totale(&self) -> u64 {
        self.modeles
            .read()
            .unwrap()
            .iter()
            .filter(|m| !m.externe)
            .map(|m| m.taille)
            .sum()
    }

    /// Reads the folder and the referenced files, refreshes states. Cheap
    /// enough to run every few seconds: a header is read again only when the
    /// file's size or mtime changed since the last scan.
    pub fn scanner(&self) -> Vec<Modele> {
        let precedents: HashMap<String, Modele> =
            self.modeles.read().unwrap().iter().map(|m| (m.id.clone(), m.clone())).collect();
        let mut chemins: Vec<(PathBuf, bool)> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.racine) {
            for e in rd.flatten() {
                let p = e.path();
                let nom = e.file_name().to_string_lossy().to_string();
                if !nom_valide(&nom) {
                    continue; // catalogue.json, .part files, hidden files
                }
                // A symlink is accepted (the user may link a big file in) but
                // never followed further: we read the target's metadata only.
                if p.is_file() {
                    chemins.push((p, false));
                }
            }
        }
        // Referenced files: wherever they are.
        {
            let c = self.catalogue.read().unwrap();
            for n in c.entrees.values() {
                if let Some(r) = &n.reference {
                    chemins.push((r.clone(), true));
                }
            }
        }
        let en_telechargement = self.en_telechargement.lock().unwrap().clone();
        let mut tailles = self.tailles_precedentes.lock().unwrap();
        let mut out: Vec<Modele> = Vec::new();
        let maintenant = now();
        for (chemin, externe) in chemins {
            let id = self.identifiant(&chemin);
            let notes = self.catalogue.read().unwrap().entrees.get(&id).cloned().unwrap_or_default();
            let fichier = chemin.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let meta_fs = match std::fs::metadata(&chemin) {
                Ok(m) => m,
                Err(_) => {
                    out.push(Modele {
                        id: id.clone(),
                        nom: notes.libelle.clone().unwrap_or_else(|| fichier.clone()),
                        fichier,
                        chemin: chemin.clone(),
                        externe,
                        taille: 0,
                        etat: EtatFichier::Introuvable,
                        erreur: Some("file not found".into()),
                        meta: None,
                        role: RoleProbable::Inconnu,
                        doublon_de: None,
                        empreinte: None,
                        modifie_ts: 0,
                        notes,
                    });
                    continue;
                }
            };
            let taille = meta_fs.len();
            let modifie_ts = meta_fs
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let telechargement = en_telechargement.iter().any(|p| p == &chemin)
                || chemin.with_extension("gguf.part").exists();
            // Stability: size unchanged since the last scan AND not modified
            // in the last 20 s, else it is still being copied.
            let (taille_avant, vu_ts) = tailles.get(&chemin).copied().unwrap_or((u64::MAX, 0));
            let valide_par_nous = self
                .valides
                .lock()
                .unwrap()
                .get(&chemin)
                .map(|(t, m)| *t == taille && *m == modifie_ts)
                .unwrap_or(false);
            let stable = valide_par_nous || (taille_avant == taille && vu_ts > 0 && maintenant - modifie_ts >= 20);
            tailles.insert(chemin.clone(), (taille, maintenant));
            let inchange = precedents
                .get(&id)
                .map(|p| p.taille == taille && p.modifie_ts == modifie_ts && p.meta.is_some())
                .unwrap_or(false);
            let (etat, erreur, meta, empreinte) = if telechargement {
                (EtatFichier::Telechargement, None, None, None)
            } else if !stable && !inchange && maintenant - modifie_ts < 20 {
                (EtatFichier::Incomplet, None, None, None)
            } else if inchange {
                let p = &precedents[&id];
                (p.etat, p.erreur.clone(), p.meta.clone(), p.empreinte.clone())
            } else {
                match gguf::lire(&chemin) {
                    Ok(m) => (EtatFichier::Disponible, None, Some(m), empreinte_fichier(&chemin)),
                    Err(e) => (EtatFichier::Incompatible, Some(e.to_string()), None, None),
                }
            };
            let role = match notes.role_force.as_deref() {
                Some("chat") => RoleProbable::Chat,
                Some("embeddings") => RoleProbable::Embeddings,
                _ => meta.as_ref().map(|m| m.role_probable()).unwrap_or(RoleProbable::Inconnu),
            };
            let nom = notes
                .libelle
                .clone()
                .or_else(|| meta.as_ref().and_then(|m| m.nom.clone()))
                .unwrap_or_else(|| fichier.trim_end_matches(".gguf").to_string());
            out.push(Modele {
                id,
                nom,
                fichier,
                chemin,
                externe,
                taille,
                etat,
                erreur,
                meta,
                role,
                doublon_de: None,
                empreinte,
                modifie_ts,
                notes,
            });
        }
        // Duplicates: same size and fingerprint. The first one (folder order)
        // is the original.
        let mut vus: HashMap<(u64, String), String> = HashMap::new();
        for m in out.iter_mut() {
            if let Some(e) = &m.empreinte {
                let cle = (m.taille, e.clone());
                match vus.get(&cle) {
                    Some(orig) if orig != &m.id => m.doublon_de = Some(orig.clone()),
                    Some(_) => {}
                    None => {
                        vus.insert(cle, m.id.clone());
                    }
                }
            }
        }
        out.sort_by_key(|m| m.nom.to_lowercase());
        *self.modeles.write().unwrap() = out.clone();
        out
    }

    /// Imports a GGUF: copied into the folder (default) or referenced in
    /// place. Never moves or deletes the source. A copy goes through a
    /// temporary name and a rename, so a half-copied file never reads as ready.
    pub fn importer(&self, source: &Path, copier: bool) -> Result<Modele> {
        if !source.is_absolute() {
            return Err(anyhow!("absolute path required"));
        }
        let meta_fs = std::fs::metadata(source).map_err(|e| anyhow!("cannot read {}: {e}", source.display()))?;
        if !meta_fs.is_file() {
            return Err(anyhow!("not a file"));
        }
        let nom = source
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .ok_or_else(|| anyhow!("no file name"))?;
        if !nom_valide(&nom) {
            return Err(anyhow!("not a .gguf file name"));
        }
        // Validate the header BEFORE copying gigabytes.
        gguf::lire(source).map_err(|e| anyhow!("not a usable GGUF: {e}"))?;
        let destination = if copier {
            let cible = self.racine.join(&nom);
            if cible.exists() {
                return Err(anyhow!("a file named {nom} already exists in the models folder"));
            }
            let canon_src = source.canonicalize().unwrap_or(source.to_path_buf());
            if canon_src.parent() == self.racine.canonicalize().ok().as_deref() {
                return Err(anyhow!("this file is already in the models folder"));
            }
            let tmp = self.racine.join(format!(".{nom}.copie.part"));
            let _ = std::fs::remove_file(&tmp);
            std::fs::copy(source, &tmp).map_err(|e| anyhow!("copy failed: {e}"))?;
            std::fs::rename(&tmp, &cible).map_err(|e| anyhow!("rename failed: {e}"))?;
            cible
        } else {
            source.to_path_buf()
        };
        let id = self.identifiant(&destination);
        self.modifier_notes(&id, |n| {
            n.ajoute_ts = Some(now());
            if !copier {
                n.reference = Some(destination.clone());
            }
        });
        // Its header was validated and we wrote it whole: available at once.
        self.marquer_valide(&destination);
        self.scanner();
        self.par_id(&id).ok_or_else(|| anyhow!("imported file not found after scan"))
    }

    /// Deletes a model. A file in the folder is removed from disk (with its
    /// catalog notes); a referenced file is only forgotten. Refuses when the
    /// file is a projector another model still uses (`forcer` overrides:
    /// those models lose their association).
    pub fn supprimer(&self, id: &str, forcer: bool) -> Result<Modele> {
        let m = self.par_id(id).ok_or_else(|| anyhow!("unknown model {id}"))?;
        let utilisateurs: Vec<String> = self
            .catalogue
            .read()
            .unwrap()
            .entrees
            .iter()
            .filter(|(autre, n)| *autre != id && n.projecteur.as_deref() == Some(id))
            .map(|(k, _)| k.clone())
            .collect();
        if !utilisateurs.is_empty() && !forcer {
            return Err(anyhow!("projector used by {} model(s): {}", utilisateurs.len(), utilisateurs.join(", ")));
        }
        if !m.externe {
            // Only ever inside our folder, by construction of the path AND by
            // a canonical check, in case the catalog was edited by hand.
            let canon = m.chemin.canonicalize().unwrap_or(m.chemin.clone());
            let racine = self.racine.canonicalize().unwrap_or(self.racine.clone());
            if !canon.starts_with(&racine) {
                return Err(anyhow!("refusing to delete a file outside the models folder"));
            }
            if m.etat != EtatFichier::Introuvable {
                std::fs::remove_file(&m.chemin).map_err(|e| anyhow!("delete failed: {e}"))?;
            }
        }
        {
            let mut c = self.catalogue.write().unwrap();
            c.entrees.remove(id);
            for u in &utilisateurs {
                if let Some(n) = c.entrees.get_mut(u) {
                    n.projecteur = None;
                    n.projecteur_verifie = false;
                }
            }
        }
        self.enregistrer_catalogue();
        self.tailles_precedentes.lock().unwrap().remove(&m.chemin);
        self.scanner();
        Ok(m)
    }

    /// Associates (or clears) a projector with a chat model. Unverified until
    /// a load with both files succeeds (`confirmer_projecteur`).
    pub fn associer_projecteur(&self, id: &str, projecteur: Option<&str>) -> Result<()> {
        self.par_id(id).ok_or_else(|| anyhow!("unknown model {id}"))?;
        if let Some(p) = projecteur {
            let pm = self.par_id(p).ok_or_else(|| anyhow!("unknown projector {p}"))?;
            if pm.role != RoleProbable::Projecteur {
                return Err(anyhow!("{} is not a multimodal projector", pm.fichier));
            }
        }
        self.modifier_notes(id, |n| {
            n.projecteur = projecteur.map(|s| s.to_string());
            n.projecteur_verifie = false;
        });
        self.scanner();
        Ok(())
    }

    pub fn confirmer_projecteur(&self, id: &str, verifie: bool) {
        self.modifier_notes(id, |n| n.projecteur_verifie = verifie);
        self.scanner();
    }

    /// Where a download for `nom` should land, once validated: the final path
    /// in the folder (the downloader writes `<nom>.part` next to it).
    pub fn chemin_pour(&self, nom: &str) -> Result<PathBuf> {
        if !nom_valide(nom) {
            return Err(anyhow!("invalid file name"));
        }
        Ok(self.racine.join(nom))
    }

    /// Free space on the folder's volume, when the platform tells.
    pub fn espace_libre(&self) -> Option<u64> {
        espace_libre(&self.racine)
    }
}

/// Size + head + tail hash: cheap, and enough to spot a replaced file.
pub fn empreinte_fichier(chemin: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(chemin).ok()?;
    let taille = f.metadata().ok()?.len();
    let mut h = blake3::Hasher::new();
    h.update(&taille.to_le_bytes());
    let mut tete = vec![0u8; (1024 * 1024).min(taille as usize)];
    f.read_exact(&mut tete).ok()?;
    h.update(&tete);
    if taille > 1024 * 1024 + 65536 {
        f.seek(SeekFrom::End(-65536)).ok()?;
        let mut queue = vec![0u8; 65536];
        f.read_exact(&mut queue).ok()?;
        h.update(&queue);
    }
    Some(h.finalize().to_hex().chars().take(12).collect())
}

/// Free bytes on the volume holding `chemin` (sysinfo's disk list; the disk
/// whose mount point is the longest prefix of the path).
pub fn espace_libre(chemin: &Path) -> Option<u64> {
    let disques = sysinfo::Disks::new_with_refreshed_list();
    let canon = chemin.canonicalize().unwrap_or(chemin.to_path_buf());
    disques
        .iter()
        .filter(|d| canon.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// The periodic scan: every `intervalle`, cheap when nothing changed.
pub fn surveiller(dossier: std::sync::Arc<DossierModeles>, intervalle: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(intervalle).await;
            let d = dossier.clone();
            let _ = tokio::task::spawn_blocking(move || d.scanner()).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_noms_dangereux_sont_refuses() {
        assert!(nom_valide("mon modèle Q4.gguf"));
        assert!(!nom_valide("../x.gguf"));
        assert!(!nom_valide("a/b.gguf"));
        assert!(!nom_valide(".cache.gguf"));
        assert!(!nom_valide("x.bin"));
        assert!(!nom_valide("x.gguf.part"));
    }

    #[test]
    fn l_identifiant_est_stable_et_lisible() {
        let a = identifiant(Path::new("/x/Nomic Embed v1.5.gguf"));
        assert!(a.starts_with("nomic-embed-v1-5-"));
        assert_eq!(a, identifiant(Path::new("/x/Nomic Embed v1.5.gguf")));
        assert_ne!(a, identifiant(Path::new("/y/Nomic Embed v1.5.gguf")));
        // Inside the folder: the same id whatever the profile's location.
        let ici = identifiant_dans(Path::new("/foyer A"), Path::new("/foyer A/models/m.gguf"));
        let la = identifiant_dans(Path::new("/foyer B"), Path::new("/foyer B/models/m.gguf"));
        assert_eq!(ici, la);
        // Outside: the absolute path counts.
        assert_ne!(identifiant_dans(Path::new("/foyer A"), Path::new("/ailleurs/m.gguf")), ici);
    }
}
