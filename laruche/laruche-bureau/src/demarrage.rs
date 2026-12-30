//! Lancement automatique a l'ouverture de session (en mode reduit) pour
//! macOS, Linux et Windows, sans dependance externe.
//!
//! - macOS : `~/Library/LaunchAgents/app.laruche.bureau.plist` (`--reduit`)
//! - Linux : `~/.config/autostart/laruche.desktop` (standard XDG, `--reduit`)
//! - Windows : cle `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LaRuche`

use std::path::{Path, PathBuf};

/// Argument CLI demandant un demarrage discret dans la barre systeme / de menu.
pub const ARG_REDUIT: &str = "--reduit";

/// Vrai si l'application a ete lancee avec `--reduit` ou `--minimized`.
pub fn est_reduit_cli() -> bool {
    est_reduit_dans(std::env::args().skip(1))
}

fn est_reduit_dans<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().any(|a| {
        let s = a.as_ref();
        s == ARG_REDUIT || s == "--minimized"
    })
}

/// Indique si le lancement automatique au demarrage de la session est active.
pub fn est_actif() -> bool {
    #[cfg(target_os = "macos")]
    {
        chemin_plist_macos().is_some_and(|p| p.is_file())
    }
    #[cfg(target_os = "linux")]
    {
        chemin_desktop_linux().is_some_and(|p| p.is_file())
    }
    #[cfg(windows)]
    {
        est_actif_windows()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        false
    }
}

/// Active ou desactive le lancement automatique (reduit) pour l'utilisateur.
pub fn definir(actif: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        definir_macos(actif)
    }
    #[cfg(target_os = "linux")]
    {
        definir_linux(actif)
    }
    #[cfg(windows)]
    {
        definir_windows(actif)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = actif;
        Err("plateforme non prise en charge".into())
    }
}

/// Echappement XML minimal pour un chemin de fichier dans un `.plist`.
fn echapper_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Contenu du LaunchAgent macOS (`~/Library/LaunchAgents/app.laruche.bureau.plist`).
pub fn contenu_plist_macos(exe: &Path) -> String {
    let chemin = echapper_xml(&exe.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>app.laruche.bureau</string>
  <key>ProgramArguments</key>
  <array>
    <string>{chemin}</string>
    <string>{ARG_REDUIT}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// Contenu de l'entree XDG Autostart Linux (`~/.config/autostart/laruche.desktop`).
#[allow(dead_code)]
pub fn contenu_desktop_linux(exe: &Path) -> String {
    let chemin = exe.to_string_lossy().replace('"', "\\\"");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=LaRuche\n\
         Comment=LaRuche personal AI swarm\n\
         Exec=\"{chemin}\" {ARG_REDUIT}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(target_os = "macos")]
fn chemin_plist_macos() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(
        home.join("Library")
            .join("LaunchAgents")
            .join("app.laruche.bureau.plist"),
    )
}

#[cfg(target_os = "macos")]
fn definir_macos(actif: bool) -> Result<(), String> {
    let plist = chemin_plist_macos().ok_or_else(|| "HOME introuvable".to_string())?;
    if !actif {
        if plist.exists() {
            std::fs::remove_file(&plist).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(parent) = plist.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&plist, contenu_plist_macos(&exe)).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
fn chemin_desktop_linux() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("laruche.desktop"))
}

#[cfg(target_os = "linux")]
fn definir_linux(actif: bool) -> Result<(), String> {
    let fichier = chemin_desktop_linux().ok_or_else(|| "repertoire autostart introuvable".to_string())?;
    if !actif {
        if fichier.exists() {
            std::fs::remove_file(&fichier).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(parent) = fichier.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&fichier, contenu_desktop_linux(&exe)).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn commande_reg() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("reg.exe");
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(windows)]
const CLE_RUN_WINDOWS: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn est_actif_windows() -> bool {
    commande_reg()
        .args(["query", CLE_RUN_WINDOWS, "/v", "LaRuche"])
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(windows)]
fn definir_windows(actif: bool) -> Result<(), String> {
    if !actif {
        let _ = commande_reg()
            .args(["delete", CLE_RUN_WINDOWS, "/v", "LaRuche", "/f"])
            .output();
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let valeur = format!("\"{}\" {ARG_REDUIT}", exe.display());
    let out = commande_reg()
        .args([
            "add",
            CLE_RUN_WINDOWS,
            "/v",
            "LaRuche",
            "/t",
            "REG_SZ",
            "/d",
            &valeur,
            "/f",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{contenu_desktop_linux, contenu_plist_macos, est_reduit_dans};
    use std::path::Path;

    #[test]
    fn detecte_les_drapeaux_de_demarrage_reduit() {
        assert!(est_reduit_dans(["--reduit"]));
        assert!(est_reduit_dans(["--autre", "--minimized"]));
        assert!(!est_reduit_dans(["--autre"]));
        assert!(!est_reduit_dans(Vec::<&str>::new()));
    }

    #[test]
    fn plist_macos_contient_label_chemin_echappe_et_reduit() {
        let xml = contenu_plist_macos(Path::new("/Applications/LaRuche & Co.app/Contents/MacOS/laruche"));
        assert!(xml.contains("<string>app.laruche.bureau</string>"));
        assert!(xml.contains("/Applications/LaRuche &amp; Co.app/Contents/MacOS/laruche"));
        assert!(xml.contains("<string>--reduit</string>"));
        assert!(xml.contains("<key>RunAtLoad</key>"));
    }

    #[test]
    fn desktop_linux_contient_exec_et_reduit() {
        let txt = contenu_desktop_linux(Path::new("/usr/bin/laruche"));
        assert!(txt.contains("Exec=\"/usr/bin/laruche\" --reduit"));
        assert!(txt.contains("X-GNOME-Autostart-enabled=true"));
    }
}
