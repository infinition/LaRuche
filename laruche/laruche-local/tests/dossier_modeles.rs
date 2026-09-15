//! The models folder against real files: paths with spaces and accents, a
//! file still being copied, a non-GGUF, import by copy and by reference,
//! deletion that never leaves the folder, duplicates, projector links. The
//! GGUF headers are synthetic (no real weights): metadata reading only.

use laruche_local::gguf::RoleProbable;
use laruche_local::modeles::{DossierModeles, EtatFichier};
use std::path::{Path, PathBuf};

fn foyer(nom: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("laruche modèles é {nom} {stamp}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A tiny but valid GGUF header, with a payload so sizes differ.
fn gguf(chemin: &Path, arch: &str, extra: &[(&str, u8)], remplissage: usize) {
    let mut b = Vec::new();
    b.extend_from_slice(b"GGUF");
    b.extend_from_slice(&3u32.to_le_bytes());
    b.extend_from_slice(&7u64.to_le_bytes());
    let mut kv: Vec<(String, u32, Vec<u8>)> = vec![
        ("general.architecture".into(), 8, s(arch)),
        ("general.file_type".into(), 4, 7u32.to_le_bytes().to_vec()),
        (format!("{arch}.embedding_length"), 4, 768u32.to_le_bytes().to_vec()),
    ];
    for (k, v) in extra {
        kv.push((k.to_string(), 7, vec![*v]));
    }
    b.extend_from_slice(&(kv.len() as u64).to_le_bytes());
    for (k, t, v) in kv {
        b.extend_from_slice(&(k.len() as u64).to_le_bytes());
        b.extend_from_slice(k.as_bytes());
        b.extend_from_slice(&t.to_le_bytes());
        b.extend_from_slice(&v);
    }
    b.extend(std::iter::repeat(0u8).take(remplissage));
    std::fs::write(chemin, b).unwrap();
}
fn s(v: &str) -> Vec<u8> {
    let mut b = (v.len() as u64).to_le_bytes().to_vec();
    b.extend_from_slice(v.as_bytes());
    b
}

/// Ages a file so the stability rule (mtime older than 20 s) sees it as settled.
fn vieillir(chemin: &Path) {
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    let f = std::fs::File::options().write(true).open(chemin).unwrap();
    f.set_modified(t).unwrap();
}

#[test]
fn scan_detecte_les_fichiers_deposes_et_leurs_roles() {
    let f = foyer("scan");
    let d = DossierModeles::ouvrir(&f);
    let r = d.racine().to_path_buf();
    gguf(&r.join("nomic embed é.gguf"), "nomic-bert", &[("nomic-bert.attention.causal", 0)], 1000);
    gguf(&r.join("qwen chat.gguf"), "qwen3", &[], 5000);
    gguf(&r.join("mmproj-qwen.gguf"), "clip", &[("clip.has_vision_encoder", 1)], 200);
    std::fs::write(r.join("page.gguf"), b"<!doctype html>").unwrap();
    std::fs::write(r.join("notes.txt"), b"ignored").unwrap();
    for n in ["nomic embed é.gguf", "qwen chat.gguf", "mmproj-qwen.gguf", "page.gguf"] {
        vieillir(&r.join(n));
    }
    d.scanner();
    let liste = d.scanner(); // second scan: sizes stable
    assert_eq!(liste.len(), 4);
    let par_nom = |n: &str| liste.iter().find(|m| m.fichier == n).unwrap().clone();
    assert_eq!(par_nom("nomic embed é.gguf").role, RoleProbable::Embeddings);
    assert_eq!(par_nom("nomic embed é.gguf").etat, EtatFichier::Disponible);
    assert_eq!(par_nom("qwen chat.gguf").role, RoleProbable::Chat);
    assert_eq!(par_nom("mmproj-qwen.gguf").role, RoleProbable::Projecteur);
    let page = par_nom("page.gguf");
    assert_eq!(page.etat, EtatFichier::Incompatible);
    assert!(page.erreur.as_deref().unwrap().contains("magic"));
    assert_eq!(d.taille_totale(), liste.iter().map(|m| m.taille).sum::<u64>());
    let _ = std::fs::remove_dir_all(&f);
}

#[test]
fn un_fichier_en_cours_de_copie_n_est_pas_pret() {
    let f = foyer("copie");
    let d = DossierModeles::ouvrir(&f);
    let p = d.racine().join("gros.gguf");
    gguf(&p, "qwen3", &[], 100); // just written: mtime = now
    let l = d.scanner();
    assert_eq!(l[0].etat, EtatFichier::Incomplet, "fresh file, size not yet seen twice");
    // A `.part` sibling means a download owns it.
    std::fs::write(d.racine().join("autre.gguf.part"), b"x").unwrap();
    gguf(&d.racine().join("autre.gguf"), "qwen3", &[], 100);
    let l = d.scanner();
    assert_eq!(l.iter().find(|m| m.fichier == "autre.gguf").unwrap().etat, EtatFichier::Telechargement);
    let _ = std::fs::remove_dir_all(&f);
}

#[test]
fn import_par_copie_et_par_reference_puis_suppression_sure() {
    let f = foyer("import");
    let d = DossierModeles::ouvrir(&f);
    let ailleurs = f.join("ailleurs");
    std::fs::create_dir_all(&ailleurs).unwrap();
    let src = ailleurs.join("modèle externe.gguf");
    gguf(&src, "qwen3", &[], 3000);
    // Copy: the source stays, a copy appears, available at once.
    let m = d.importer(&src, true).unwrap();
    assert!(src.exists());
    assert!(!m.externe);
    assert_eq!(m.etat, EtatFichier::Disponible);
    assert_eq!(m.chemin, d.racine().join("modèle externe.gguf"));
    // Same name again: refused, nothing overwritten.
    assert!(d.importer(&src, true).is_err());
    // Reference: no copy, flagged external, and deleting it forgets it only.
    let src2 = ailleurs.join("référencé.gguf");
    gguf(&src2, "nomic-bert", &[("nomic-bert.attention.causal", 0)], 700);
    let r = d.importer(&src2, false).unwrap();
    assert!(r.externe);
    assert_eq!(r.role, RoleProbable::Embeddings);
    d.supprimer(&r.id, false).unwrap();
    assert!(src2.exists(), "a referenced file is never removed from disk");
    assert!(d.par_id(&r.id).is_none());
    // Deleting the copied one removes the file in the folder.
    d.supprimer(&m.id, false).unwrap();
    assert!(!m.chemin.exists());
    // Not a GGUF: refused before any copy.
    let faux = ailleurs.join("faux.gguf");
    std::fs::write(&faux, b"nope").unwrap();
    assert!(d.importer(&faux, true).is_err());
    assert!(!d.racine().join("faux.gguf").exists());
    let _ = std::fs::remove_dir_all(&f);
}

#[test]
fn les_doublons_et_les_projecteurs_partages_sont_signales() {
    let f = foyer("doublons");
    let d = DossierModeles::ouvrir(&f);
    let r = d.racine().to_path_buf();
    gguf(&r.join("a.gguf"), "qwen3", &[], 2000);
    std::fs::copy(r.join("a.gguf"), r.join("a copie.gguf")).unwrap();
    gguf(&r.join("mmproj.gguf"), "clip", &[("clip.has_vision_encoder", 1)], 50);
    for n in ["a.gguf", "a copie.gguf", "mmproj.gguf"] {
        vieillir(&r.join(n));
    }
    d.scanner();
    let l = d.scanner();
    let a = l.iter().find(|m| m.fichier == "a.gguf").unwrap().clone();
    let copie = l.iter().find(|m| m.fichier == "a copie.gguf").unwrap().clone();
    let proj = l.iter().find(|m| m.fichier == "mmproj.gguf").unwrap().clone();
    assert!(a.doublon_de.is_some() != copie.doublon_de.is_some(), "exactly one is flagged as the duplicate");
    d.associer_projecteur(&a.id, Some(&proj.id)).unwrap();
    assert!(d.associer_projecteur(&a.id, Some(&copie.id)).is_err(), "a chat model is not a projector");
    let a2 = d.par_id(&a.id).unwrap();
    assert_eq!(a2.notes.projecteur.as_deref(), Some(proj.id.as_str()));
    assert!(!a2.notes.projecteur_verifie);
    // The projector is in use: deletion refused unless forced.
    assert!(d.supprimer(&proj.id, false).is_err());
    d.supprimer(&proj.id, true).unwrap();
    assert!(d.par_id(&a.id).unwrap().notes.projecteur.is_none(), "the user loses the link, not the model");
    // The catalog survives a reopen.
    let d2 = DossierModeles::ouvrir(&f);
    d2.scanner();
    assert!(d2.par_id(&a.id).is_some());
    let _ = std::fs::remove_dir_all(&f);
}
