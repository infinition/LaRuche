//! Where `llama-server` comes from, and what it is.
//!
//! LaRuche ships llama.cpp as a companion process (see `moteurs/` in the
//! distribution) but never insists on its own copy: an explicit path, a copy
//! dropped in the profile, or one on the PATH (Homebrew, a distro package) are
//! all accepted, and the interface says which one is in use. The version line
//! and the device list are read once from the binary itself, so the
//! diagnostics show what actually runs rather than what was pinned.

use serde::Serialize;
use std::path::{Path, PathBuf};

/// The llama.cpp build the distribution is prepared for (see
/// `scripts/moteurs/llama.cpp.lock` and `wiki/guides/Local-Models.md`). Shown
/// next to the detected version so a mismatch is visible, never enforced: an
/// external build the user chose is theirs.
pub const VERSION_EPINGLEE: &str = "b10988";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// `LARUCHE_LLAMA_SERVER` pointed at it.
    Environnement,
    /// Next to the LaRuche executable: shipped with the application.
    Distribution,
    /// `<foyer>/moteurs/llama.cpp/`: installed into the profile.
    Foyer,
    /// Found on the PATH.
    Chemin,
}

#[derive(Debug, Clone, Serialize)]
pub struct Binaire {
    pub chemin: PathBuf,
    pub provenance: Provenance,
    /// First line of `--version`, e.g. `version: 0.4.0 (build 10809, commit 5266f24da)`.
    pub version: Option<String>,
    /// Build number parsed from the version line (`10809`), for comparisons.
    pub build: Option<u32>,
    /// Second line of `--version` (compiler, target), e.g. `built with AppleClang ... for Darwin arm64`.
    pub cible: Option<String>,
    /// `--list-devices` output, one entry per device (`MTL0: Apple M5 (18186 MiB, ...)`).
    pub peripheriques: Vec<String>,
    /// True when a device other than CPU/BLAS is listed: the build carries an
    /// accelerated backend AND the machine exposes a device for it.
    pub acceleration: bool,
}

fn nom_executable() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// Platform folder of the shipped engine: `moteurs/llama.cpp/<os>-<arch>/`.
pub fn dossier_plateforme() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Candidates in order of precedence, whether they exist or not (the
/// diagnostics list them so a missing engine is a clear "put it here").
pub fn candidats(foyer: &Path) -> Vec<(PathBuf, Provenance)> {
    let mut out = Vec::new();
    if let Ok(p) = std::env::var("LARUCHE_LLAMA_SERVER") {
        if !p.trim().is_empty() {
            out.push((PathBuf::from(p.trim()), Provenance::Environnement));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Next to the executable (the shipped archive, the desktop app's
            // `bin/`), then two levels up: a development build lives in
            // `laruche/target/<profile>/` while the prepared engine lives in
            // `laruche/moteurs/` (see scripts/moteurs/preparer_llama_cpp.sh).
            let mut bases: Vec<PathBuf> = vec![dir.to_path_buf()];
            if let Some(p) = dir.parent() {
                bases.push(p.to_path_buf());
                if let Some(pp) = p.parent() {
                    bases.push(pp.to_path_buf());
                }
            }
            for base in &bases {
                out.push((
                    base.join("moteurs").join("llama.cpp").join(dossier_plateforme()).join(nom_executable()),
                    Provenance::Distribution,
                ));
            }
            out.push((dir.join("moteurs").join("llama.cpp").join(nom_executable()), Provenance::Distribution));
            // macOS bundle: Contents/MacOS/laruche -> Contents/Resources/moteurs/...
            if let Some(contents) = dir.parent() {
                out.push((
                    contents.join("Resources").join("moteurs").join("llama.cpp").join(dossier_plateforme()).join(nom_executable()),
                    Provenance::Distribution,
                ));
            }
        }
    }
    out.push((foyer.join("moteurs").join("llama.cpp").join(nom_executable()), Provenance::Foyer));
    out.push((
        foyer.join("moteurs").join("llama.cpp").join(dossier_plateforme()).join(nom_executable()),
        Provenance::Foyer,
    ));
    if let Some(p) = sur_le_chemin() {
        out.push((p, Provenance::Chemin));
    }
    out
}

fn sur_le_chemin() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let c = dir.join(nom_executable());
        if c.is_file() {
            return Some(c);
        }
    }
    // Homebrew on Apple Silicon is not always on the PATH of a GUI app.
    if cfg!(target_os = "macos") {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let c = Path::new(dir).join(nom_executable());
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

/// The first candidate that exists, described. None: no engine anywhere.
pub fn localiser(foyer: &Path) -> Option<Binaire> {
    let (chemin, provenance) = candidats(foyer).into_iter().find(|(p, _)| p.is_file())?;
    Some(decrire(chemin, provenance))
}

/// Reads version and devices from the binary (two short runs, at most a few
/// hundred milliseconds; done once and cached by the manager).
pub fn decrire(chemin: PathBuf, provenance: Provenance) -> Binaire {
    let (version, cible, build) = match std::process::Command::new(&chemin).arg("--version").output() {
        Ok(o) => {
            // llama.cpp prints the version on stderr in some builds, stdout in others.
            let texte = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            let mut lignes = texte.lines().map(|l| l.trim()).filter(|l| !l.is_empty());
            let v = lignes.next().map(|s| s.to_string());
            let c = lignes.next().map(|s| s.to_string());
            let b = v.as_deref().and_then(numero_build);
            (v, c, b)
        }
        Err(_) => (None, None, None),
    };
    let peripheriques = match std::process::Command::new(&chemin).arg("--list-devices").output() {
        Ok(o) => {
            let texte = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            texte
                .lines()
                .map(|l| l.trim())
                .filter(|l| l.contains(':') && l.contains("MiB"))
                .map(|l| l.to_string())
                .collect()
        }
        Err(_) => Vec::new(),
    };
    let acceleration = peripheriques.iter().any(|p| {
        let nom = p.split(':').next().unwrap_or("").trim().to_uppercase();
        !(nom.starts_with("CPU") || nom.starts_with("BLAS"))
    });
    Binaire {
        chemin,
        provenance,
        version,
        build,
        cible,
        peripheriques,
        acceleration,
    }
}

/// `version: 0.4.0 (build 10809, commit 5266f24da)` -> 10809; older builds print
/// `version: 5266 (5266f24da)` -> 5266.
pub fn numero_build(ligne: &str) -> Option<u32> {
    if let Some(i) = ligne.find("build ") {
        let reste = &ligne[i + 6..];
        let n: String = reste.chars().take_while(|c| c.is_ascii_digit()).collect();
        return n.parse().ok();
    }
    let reste = ligne.strip_prefix("version:")?.trim();
    let n: String = reste.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_numero_de_build_se_lit_dans_les_deux_formats() {
        assert_eq!(numero_build("version: 0.4.0 (build 10809, commit 5266f24da)"), Some(10809));
        assert_eq!(numero_build("version: 5266 (5266f24da)"), Some(5266));
        assert_eq!(numero_build("nonsense"), None);
    }

    #[test]
    fn les_candidats_commencent_par_la_variable_puis_finissent_par_le_foyer_ou_le_chemin() {
        let foyer = std::env::temp_dir().join("laruche_foyer_test");
        let c = candidats(&foyer);
        assert!(c.iter().any(|(p, prov)| *prov == Provenance::Foyer && p.starts_with(&foyer)));
        let positions: Vec<Provenance> = c.iter().map(|(_, p)| *p).collect();
        let i_foyer = positions.iter().position(|p| *p == Provenance::Foyer).unwrap();
        if let Some(i_dist) = positions.iter().position(|p| *p == Provenance::Distribution) {
            assert!(i_dist < i_foyer, "the shipped engine wins over the profile's");
        }
    }
}
