//! Compagnon de barre de menu: icone LaRuche en haut de l'ecran, bulle de
//! conversation flottante animee et raccourci global Shift+Option+Espace sous
//! macOS.
//!
//! Un clic gauche sur l'icone (ou Shift+Option+Espace) fait glisser la bulle
//! de conversation depuis la barre de menu; un second clic, Echap ou un clic
//! exterieur la replie vers le haut. Un clic droit offre l'acces direct a la
//! fenetre complete ou la fermeture propre de LaRuche.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(not(target_os = "macos"))]
use tauri::{LogicalPosition, LogicalSize};
use tauri::{AppHandle, Manager, Rect, WebviewUrl, WindowEvent};

/// Identifiant de la fenetre compagnon.
pub const FENETRE_COMPAGNON: &str = "compagnon";
/// Identifiant de l'icone dans la barre de menu.
pub const ID_ICONE: &str = "laruche-barre";

/// Dimensions logiques par defaut de la bulle compagnon (etat compact).
pub const LARGEUR_COMPAGNON: f64 = 432.0;
pub const HAUTEUR_COMPACTE: f64 = 204.0;
pub const HAUTEUR_MIN: f64 = 188.0;
pub const HAUTEUR_MAX: f64 = 680.0;

/// Vrai si l'icone de barre systeme a ete creee avec succes.
///
/// Sur un bureau Linux minimal sans barre systeme (AppIndicator absent),
/// `TrayIconBuilder::build` peut echouer: on laisse alors la fermeture de la
/// fenetre principale quitter normalement au lieu de la masquer sans recours.
static TRAY_ACTIF: AtomicBool = AtomicBool::new(false);

pub fn tray_actif() -> bool {
    TRAY_ACTIF.load(Ordering::Relaxed)
}

/// Vrai quand l'utilisateur a explicitement demande de quitter (menu ou Cmd+Q).
pub static QUITTER: AtomicBool = AtomicBool::new(false);

/// Etat logique d'ouverture de la bulle (evite les courses pendant l'animation
/// de fermeture de 160 ms).
static COMPAGNON_OUVERT: AtomicBool = AtomicBool::new(false);

/// Compteur de generation pour annuler proprement une animation de fermeture
/// si la bulle est rouverte aussitot.
static ANIM_GEN: AtomicU64 = AtomicU64::new(0);

/// Verrou temporaire contre le masquage au clic hors fenetre (selecteur de
/// fichier ou appel vocal actif).
static VERROU_FOCUS: AtomicBool = AtomicBool::new(false);

/// Epingle utilisateur: garde la bulle visible meme apres un clic exterieur.
static EPINGLE: AtomicBool = AtomicBool::new(false);

/// Horodatage du dernier masquage par perte de focus: evite qu'un clic sur
/// l'icone de barre pour fermer la bulle ne la rouvre aussitot.
static DERNIER_MASQUAGE: Mutex<Option<Instant>> = Mutex::new(None);

/// Derniere position connue de l'icone dans la barre de menu.
static DERNIER_RECT_ICONE: Mutex<Option<Rect>> = Mutex::new(None);

/// Construit l'URL compagnon a partir de l'URL du noeud (`/?compagnon=1#chat`).
pub fn url_compagnon(base: &tauri::Url) -> tauri::Url {
    let mut u = base.clone();
    u.set_query(Some("compagnon=1"));
    u.set_fragment(Some("chat"));
    u
}

/// Genere une icone 44x44 (22 pt @2x Retina) aux sept alveoles de LaRuche.
///
/// Sous macOS elle est marquee template (`icon_as_template(true)`), le systeme
/// l'adapte donc automatiquement aux barres claires et sombres. Ailleurs elle
/// prend l'ambre LaRuche.
pub fn icone_barre_menu() -> Image<'static> {
    const TAILLE: u32 = 44;
    let rgba = dessiner_ruche_rgba(TAILLE, cfg!(target_os = "macos"));
    Image::new_owned(rgba, TAILLE, TAILLE)
}

/// Rendu anti-aliase (sursampling 4x4) des sept hexagones pointus de LaRuche.
pub fn dessiner_ruche_rgba(taille: u32, template_monochrome: bool) -> Vec<u8> {
    let mut rgba = vec![0u8; (taille * taille * 4) as usize];
    let demi = taille as f64 / 2.0;
    let echelle = taille as f64 / 44.0;

    let rayon = 5.45 * echelle;
    let dist = 12.6 * echelle;
    let arrondi = 0.85 * echelle;
    let s3_2 = 3.0_f64.sqrt() / 2.0;

    let centres = [
        (0.0, 0.0),
        (0.0, -dist),
        (dist * s3_2, -dist * 0.5),
        (dist * s3_2, dist * 0.5),
        (0.0, dist),
        (-dist * s3_2, dist * 0.5),
        (-dist * s3_2, -dist * 0.5),
    ];

    let (cr, cg, cb) = if template_monochrome {
        (0u8, 0u8, 0u8)
    } else {
        (245u8, 166u8, 35u8)
    };

    for y in 0..taille {
        for x in 0..taille {
            let mut couvert = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f64 + (sx as f64 + 0.5) * 0.25 - demi;
                    let py = y as f64 + (sy as f64 + 0.5) * 0.25 - demi;
                    if centres
                        .iter()
                        .any(|&(cx, cy)| sdf_hexagone_pointu(px - cx, py - cy, rayon - arrondi) <= arrondi)
                    {
                        couvert += 1;
                    }
                }
            }
            if couvert > 0 {
                let idx = ((y * taille + x) * 4) as usize;
                rgba[idx] = cr;
                rgba[idx + 1] = cg;
                rgba[idx + 2] = cb;
                rgba[idx + 3] = ((couvert * 255 + 8) / 16) as u8;
            }
        }
    }
    rgba
}

/// Distance signee exacte a un hexagone regulier a sommets haut/bas de rayon
/// circonscrit `r` (negatif a l'interieur).
fn sdf_hexagone_pointu(dx: f64, dy: f64, r: f64) -> f64 {
    let k_x = -0.866_025_403_784_438_6_f64;
    let k_y = 0.5_f64;
    let k_z = 0.577_350_269_189_625_8_f64;
    let apotheme = r * 0.866_025_403_784_438_6;

    let mut px = dy.abs();
    let mut py = dx.abs();
    let dot = (k_x * px + k_y * py).min(0.0);
    px -= 2.0 * dot * k_x;
    py -= 2.0 * dot * k_y;
    px -= px.clamp(-k_z * apotheme, k_z * apotheme);
    py -= apotheme;
    (px * px + py * py).sqrt() * py.signum()
}

/// Emplacement choisi par l'utilisateur pour la bulle compagnon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModePosition {
    SousIcone,
    Centre,
}

const FICHIER_POSITION: &str = "compagnon_position.txt";

fn lire_mode_position(foyer: &std::path::Path) -> ModePosition {
    match std::fs::read_to_string(foyer.join(FICHIER_POSITION))
        .unwrap_or_default()
        .trim()
    {
        "centre" => ModePosition::Centre,
        _ => ModePosition::SousIcone,
    }
}

fn ecrire_mode_position(foyer: &std::path::Path, mode: ModePosition) {
    let valeur = match mode {
        ModePosition::SousIcone => "icone",
        ModePosition::Centre => "centre",
    };
    let _ = std::fs::create_dir_all(foyer);
    let _ = std::fs::write(foyer.join(FICHIER_POSITION), valeur);
}

struct LibellesMenu {
    rapide: &'static str,
    ouvrir: &'static str,
    pos_icone: &'static str,
    pos_centre: &'static str,
    demarrage: &'static str,
    quitter: &'static str,
    bulle: &'static str,
}

/// Libelles du menu contextuel de la barre de menu, dans la langue du foyer.
fn libelles_menu(foyer: &std::path::Path) -> LibellesMenu {
    let en = std::fs::read_to_string(foyer.join("langue.txt"))
        .map(|c| c.trim() == "en")
        .unwrap_or(false);
    if cfg!(target_os = "macos") {
        if en {
            LibellesMenu {
                rapide: "Quick chat (⇧⌥Space)",
                ouvrir: "Open LaRuche",
                pos_icone: "Position: under icon",
                pos_centre: "Position: center of screen",
                demarrage: "Launch at login (minimized)",
                quitter: "Quit LaRuche",
                bulle: "LaRuche (⇧⌥Space)",
            }
        } else {
            LibellesMenu {
                rapide: "Conversation rapide (⇧⌥Espace)",
                ouvrir: "Ouvrir LaRuche",
                pos_icone: "Position : sous l'icône",
                pos_centre: "Position : au centre",
                demarrage: "Lancer au démarrage (réduit)",
                quitter: "Quitter LaRuche",
                bulle: "LaRuche (⇧⌥Espace)",
            }
        }
    } else if en {
        LibellesMenu {
            rapide: "Quick chat",
            ouvrir: "Open LaRuche",
            pos_icone: "Position: under icon",
            pos_centre: "Position: center of screen",
            demarrage: "Launch at login (minimized)",
            quitter: "Quit LaRuche",
            bulle: "LaRuche - Click to chat",
        }
    } else {
        LibellesMenu {
            rapide: "Conversation rapide",
            ouvrir: "Ouvrir LaRuche",
            pos_icone: "Position : sous l'icône",
            pos_centre: "Position : au centre",
            demarrage: "Lancer au démarrage (réduit)",
            quitter: "Quitter LaRuche",
            bulle: "LaRuche - Cliquer pour discuter",
        }
    }
}

/// Construit le menu contextuel de la barre de menu (clic droit).
fn construire_menu(app: &AppHandle, foyer: &std::path::Path) -> tauri::Result<Menu<tauri::Wry>> {
    let l = libelles_menu(foyer);
    let mode = lire_mode_position(foyer);
    let item_rapide = MenuItem::with_id(app, "compagnon-rapide", l.rapide, true, None::<&str>)?;
    let item_ouvrir = MenuItem::with_id(app, "compagnon-ouvrir", l.ouvrir, true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let item_pos_icone = CheckMenuItem::with_id(
        app,
        "compagnon-pos-icone",
        l.pos_icone,
        true,
        mode == ModePosition::SousIcone,
        None::<&str>,
    )?;
    let item_pos_centre = CheckMenuItem::with_id(
        app,
        "compagnon-pos-centre",
        l.pos_centre,
        true,
        mode == ModePosition::Centre,
        None::<&str>,
    )?;
    let item_demarrage = CheckMenuItem::with_id(
        app,
        "compagnon-demarrage",
        l.demarrage,
        true,
        crate::demarrage::est_actif(),
        None::<&str>,
    )?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let item_quitter = MenuItem::with_id(app, "compagnon-quitter", l.quitter, true, None::<&str>)?;
    Menu::with_items(
        app,
        &[
            &item_rapide,
            &item_ouvrir,
            &sep1,
            &item_pos_icone,
            &item_pos_centre,
            &item_demarrage,
            &sep2,
            &item_quitter,
        ],
    )
}

/// Synchronise l'etat de lancement automatique avec la fenetre principale.
fn synchroniser_demarrage_web(app: &AppHandle, actif: bool) {
    if let Some(p) = app.get_webview_window("principale") {
        let js = format!(
            "window.__LARUCHE_DEMARRAGE__={v};window.dispatchEvent(new CustomEvent('laruche-demarrage',{{detail:{v}}}));",
            v = if actif { "true" } else { "false" }
        );
        let _ = p.eval(&js);
    }
}

/// Traite les actions internes envoyees par la fenetre principale (`laruche-bureau://`).
pub fn traiter_action_principale(app: &AppHandle, url: &tauri::Url) -> bool {
    if url.scheme() != "laruche-bureau" {
        return true;
    }
    if url.host_str() == Some("demarrage") {
        let actif = url
            .query_pairs()
            .find(|(k, _)| k == "actif")
            .map(|(_, v)| v == "1" || v == "true")
            .unwrap_or(false);
        if let Err(err) = crate::demarrage::definir(actif) {
            eprintln!("LaRuche: impossible de modifier le demarrage automatique ({err})");
        }
        let reel = crate::demarrage::est_actif();
        synchroniser_demarrage_web(app, reel);
        #[cfg(not(target_os = "macos"))]
        if let Some(tray) = app.tray_by_id(ID_ICONE) {
            if let Ok(menu) = construire_menu(app, &crate::foyer()) {
                let _ = tray.set_menu(Some(menu));
            }
        }
    }
    false
}

/// Calcule la position logique (x, y) deterministe selon le mode choisi
/// (sous l'icone LaRuche ou centre sur l'ecran actif), ainsi que la hauteur
/// logique du moniteur principal (necessaire pour la conversion Cocoa).
fn calculer_position_et_ecran(
    app: &AppHandle,
    rect_opt: Option<Rect>,
    mode: ModePosition,
) -> (f64, f64, f64) {
    let moniteurs = app.available_monitors().unwrap_or_default();
    let primaire = app.primary_monitor().ok().flatten();

    let hauteur_primaire = primaire
        .as_ref()
        .map(|m| m.size().to_logical::<f64>(m.scale_factor()).height)
        .unwrap_or(900.0);

    // Trouve le moniteur contenant l'icone (ou repli sur le moniteur principal)
    // en utilisant l'echelle de ce moniteur, jamais celle d'une fenetre cachee.
    let moniteur = if let Some(ref rect) = rect_opt {
        moniteurs
            .iter()
            .find(|m| {
                let s = m.scale_factor();
                let mp = m.position().to_logical::<f64>(s);
                let ms = m.size().to_logical::<f64>(s);
                let rp = rect.position.to_logical::<f64>(s);
                rp.x >= mp.x && rp.x <= mp.x + ms.width && rp.y >= mp.y && rp.y <= mp.y + ms.height
            })
            .cloned()
            .or(primaire)
    } else {
        app.get_webview_window(FENETRE_COMPAGNON)
            .and_then(|f| f.current_monitor().ok().flatten())
            .or(primaire)
    };

    let (ecran_x, ecran_y, ecran_l, ecran_h, echelle) = if let Some(m) = moniteur {
        let ms = m.scale_factor();
        let pos = m.position().to_logical::<f64>(ms);
        let sz = m.size().to_logical::<f64>(ms);
        (pos.x, pos.y, sz.width, sz.height, ms)
    } else {
        (0.0, 0.0, 1440.0, 900.0, 2.0)
    };

    let marge = 10.0;
    let largeur = LARGEUR_COMPAGNON;

    if mode == ModePosition::Centre {
        let x = ecran_x + ((ecran_l - largeur) / 2.0).max(marge);
        let y = ecran_y + ((ecran_h - HAUTEUR_MAX).max(80.0) * 0.36).clamp(76.0, 210.0);
        return (x, y, hauteur_primaire);
    }

    if let Some(rect) = rect_opt {
        let pos = rect.position.to_logical::<f64>(echelle);
        let sz = rect.size.to_logical::<f64>(echelle);
        let centre_x = pos.x + sz.width / 2.0;
        let brut_x = centre_x - largeur / 2.0;
        let x = brut_x.clamp(ecran_x + marge, (ecran_x + ecran_l - largeur - marge).max(ecran_x + marge));
        let y = (pos.y + sz.height + 6.0).max(ecran_y + 28.0);
        (x, y, hauteur_primaire)
    } else {
        let x = (ecran_x + ecran_l - largeur - 24.0).max(ecran_x + marge);
        let y = ecran_y + 34.0;
        (x, y, hauteur_primaire)
    }
}

/// Convertit une coordonnee haut-gauche logique `(x, y)` en origine bas-gauche
/// Cocoa pour une fenetre de hauteur `h`.
pub fn origine_y_cocoa(y_haut: f64, hauteur_fenetre: f64, hauteur_ecran_principal: f64) -> f64 {
    hauteur_ecran_principal - y_haut - hauteur_fenetre
}

/// Positionne la bulle compagnon selon le mode choisi par l'utilisateur.
pub fn positionner_compagnon(app: &AppHandle, rect_opt: Option<Rect>) {
    let mode = lire_mode_position(&crate::foyer());
    let (x, y, hauteur_primaire) = calculer_position_et_ecran(app, rect_opt, mode);

    #[cfg(target_os = "macos")]
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            anim_macos::deplacer_vers(&handle, x, y, hauteur_primaire);
        });
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = hauteur_primaire;
        if let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) {
            let _ = fenetre.set_position(LogicalPosition::new(x, y));
        }
    }
}

/// Masque la fenetre principale et retire l'icone du Dock sous macOS, tout en
/// gardant LaRuche active dans la barre de menu.
pub fn masquer_principale(app: &AppHandle) {
    if let Some(p) = app.get_webview_window("principale") {
        let _ = p.hide();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
}

/// Affiche la fenetre principale (en la retablissant si elle etait masquee ou
/// reduite) et remet l'icone dans le Dock sous macOS.
pub fn ouvrir_principale(app: &AppHandle) {
    masquer_compagnon(app);
    #[cfg(target_os = "macos")]
    {
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    }
    if let Some(p) = app.get_webview_window("principale") {
        let _ = p.unminimize();
        let _ = p.show();
        let _ = p.set_focus();
    }
}

/// Affiche la bulle compagnon avec un glissement doux vers le bas, positionnee
/// de facon synchrone et deterministe sur le fil principal (sous l'icone ou au centre).
pub fn afficher_compagnon(app: &AppHandle, rect: Option<Rect>) {
    let rect_utilise = rect
        .or_else(|| app.tray_by_id(ID_ICONE).and_then(|t| t.rect().ok().flatten()))
        .or_else(|| *DERNIER_RECT_ICONE.lock().expect("verrou rect"));
    if let Some(r) = rect_utilise {
        *DERNIER_RECT_ICONE.lock().expect("verrou rect") = Some(r);
    }

    ANIM_GEN.fetch_add(1, Ordering::SeqCst);
    COMPAGNON_OUVERT.store(true, Ordering::SeqCst);

    let mode = lire_mode_position(&crate::foyer());
    let (x, y, hauteur_primaire) = calculer_position_et_ecran(app, rect_utilise, mode);

    #[cfg(target_os = "macos")]
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            anim_macos::glisser_ouverture(&handle, x, y, hauteur_primaire);
        });
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = hauteur_primaire;
        if let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) {
            let _ = fenetre.set_position(LogicalPosition::new(x, y));
            let _ = fenetre.show();
            let _ = fenetre.set_focus();
            let _ = fenetre.eval(
                "if(window.LaRuche && LaRuche.Compagnon && LaRuche.Compagnon.auFocus){LaRuche.Compagnon.auFocus();}",
            );
        }
    }
}

/// Masque la bulle compagnon avec un glissement doux vers le haut.
pub fn masquer_compagnon(app: &AppHandle) {
    if !COMPAGNON_OUVERT.swap(false, Ordering::SeqCst) {
        return;
    }
    let gen = ANIM_GEN.fetch_add(1, Ordering::SeqCst) + 1;

    #[cfg(target_os = "macos")]
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            anim_macos::glisser_fermeture(&handle, gen);
        });
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = gen;
        if let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) {
            let _ = fenetre.hide();
        }
    }
}

/// Consomme l'horodatage de masquage recent si la bulle vient d'etre fermee par
/// perte de focus (< 400 ms). Un seul verrouillage explicite evite tout blocage
/// re-entrant sur le fil principal.
fn consommer_masquage_recent(verrou: &Mutex<Option<Instant>>) -> bool {
    let mut garde = verrou.lock().expect("verrou masquage");
    if garde.is_some_and(|inst| inst.elapsed() < Duration::from_millis(400)) {
        *garde = None;
        true
    } else {
        false
    }
}

/// Bascule la bulle compagnon au clic gauche sur l'icone de barre de menu.
pub fn basculer_compagnon(app: &AppHandle, rect: Option<Rect>) {
    if let Some(r) = rect {
        *DERNIER_RECT_ICONE.lock().expect("verrou rect") = Some(r);
    }

    // Si la bulle vient juste de se fermer a cause de la perte de focus
    // declenchee par ce meme clic sur la barre de menu, on ne la rouvre pas.
    if consommer_masquage_recent(&DERNIER_MASQUAGE) {
        return;
    }

    if COMPAGNON_OUVERT.load(Ordering::SeqCst) {
        masquer_compagnon(app);
    } else {
        afficher_compagnon(app, rect);
    }
}

/// Bascule la bulle compagnon depuis le raccourci clavier global.
pub fn basculer_par_raccourci(app: &AppHandle) {
    if COMPAGNON_OUVERT.load(Ordering::SeqCst) {
        masquer_compagnon(app);
    } else {
        afficher_compagnon(app, None);
    }
}

/// Redimensionne la hauteur de la bulle compagnon en douceur, bord superieur
/// ancre sous la barre de menu.
fn appliquer_hauteur(app: &AppHandle, px: f64) {
    let h = px.clamp(HAUTEUR_MIN, HAUTEUR_MAX);

    #[cfg(target_os = "macos")]
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            anim_macos::animer_hauteur(&handle, h);
        });
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) {
            let _ = fenetre.set_size(LogicalSize::new(LARGEUR_COMPAGNON, h));
        }
    }
}

/// Traite les actions internes envoyees par la vue compagnon via le schema
/// `laruche-bureau://` (aucun IPC Tauri expose au reseau).
fn traiter_action_interne(app: &AppHandle, url: &tauri::Url) -> bool {
    if url.scheme() != "laruche-bureau" {
        return true;
    }
    match url.host_str().unwrap_or("") {
        "hauteur" => {
            if let Some(px) = url
                .query_pairs()
                .find(|(k, _)| k == "px")
                .and_then(|(_, v)| v.parse::<f64>().ok())
            {
                appliquer_hauteur(app, px);
            }
        }
        "ouvrir-principale" => {
            ouvrir_principale(app);
        }
        "masquer" => {
            VERROU_FOCUS.store(false, Ordering::Relaxed);
            masquer_compagnon(app);
        }
        "verrou" => {
            let actif = url
                .query_pairs()
                .find(|(k, _)| k == "actif")
                .map(|(_, v)| v == "1" || v == "true")
                .unwrap_or(false);
            VERROU_FOCUS.store(actif, Ordering::Relaxed);
        }
        "epingle" => {
            let actif = url
                .query_pairs()
                .find(|(k, _)| k == "actif")
                .map(|(_, v)| v == "1" || v == "true")
                .unwrap_or(false);
            EPINGLE.store(actif, Ordering::Relaxed);
        }
        _ => {}
    }
    false
}

/// Cree la fenetre compagnon (cachee au demarrage), l'icone dans la barre de
/// menu et le raccourci global Shift+Option+Espace sous macOS.
pub fn installer(
    app: &mut tauri::App,
    foyer: &std::path::Path,
    script_init: &str,
) -> tauri::Result<()> {
    let handle_nav = app.handle().clone();
    let mut constructeur = tauri::WebviewWindowBuilder::new(
        app,
        FENETRE_COMPAGNON,
        WebviewUrl::App("index.html?compagnon=1".into()),
    )
    .title("LaRuche")
    .inner_size(LARGEUR_COMPAGNON, HAUTEUR_COMPACTE)
    .resizable(false)
    .decorations(false)
    .always_on_top(true)
    .visible_on_all_workspaces(true)
    .skip_taskbar(true)
    .visible(false)
    .initialization_script(script_init)
    .on_navigation(move |url| traiter_action_interne(&handle_nav, url));

    #[cfg(target_os = "macos")]
    {
        use tauri::window::{Effect, EffectState, EffectsBuilder};
        constructeur = constructeur
            .transparent(true)
            .shadow(true)
            .background_color(tauri::window::Color(0, 0, 0, 0))
            .effects(
                EffectsBuilder::new()
                    .effect(Effect::Popover)
                    .state(EffectState::Active)
                    .radius(34.0)
                    .build(),
            );
    }

    #[cfg(not(target_os = "macos"))]
    {
        constructeur = constructeur
            .shadow(true)
            .background_color(tauri::window::Color(24, 24, 28, 0xff));
    }

    let fenetre_compagnon = constructeur.build()?;

    let handle_focus = app.handle().clone();
    fenetre_compagnon.on_window_event(move |evenement| {
        if let WindowEvent::Focused(false) = evenement {
            if VERROU_FOCUS.load(Ordering::Relaxed) || EPINGLE.load(Ordering::Relaxed) {
                return;
            }
            if COMPAGNON_OUVERT.load(Ordering::SeqCst) {
                *DERNIER_MASQUAGE.lock().expect("verrou masquage") = Some(Instant::now());
                masquer_compagnon(&handle_focus);
            }
        }
    });

    let l = libelles_menu(foyer);
    #[cfg(target_os = "macos")]
    let foyer_menu = foyer.to_path_buf();
    let foyer_evt = foyer.to_path_buf();

    let mut icone = TrayIconBuilder::with_id(ID_ICONE)
        .icon(icone_barre_menu())
        .tooltip(l.bulle)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, evenement| match evenement.id().as_ref() {
            "compagnon-rapide" => {
                let rect = app
                    .tray_by_id(ID_ICONE)
                    .and_then(|t| t.rect().ok().flatten());
                afficher_compagnon(app, rect);
            }
            "compagnon-ouvrir" => {
                ouvrir_principale(app);
            }
            "compagnon-pos-icone" => {
                ecrire_mode_position(&foyer_evt, ModePosition::SousIcone);
                let rect = app
                    .tray_by_id(ID_ICONE)
                    .and_then(|t| t.rect().ok().flatten())
                    .or_else(|| *DERNIER_RECT_ICONE.lock().expect("verrou rect"));
                if COMPAGNON_OUVERT.load(Ordering::SeqCst) {
                    positionner_compagnon(app, rect);
                }
                #[cfg(not(target_os = "macos"))]
                if let Some(tray) = app.tray_by_id(ID_ICONE) {
                    if let Ok(menu) = construire_menu(app, &foyer_evt) {
                        let _ = tray.set_menu(Some(menu));
                    }
                }
            }
            "compagnon-pos-centre" => {
                ecrire_mode_position(&foyer_evt, ModePosition::Centre);
                if COMPAGNON_OUVERT.load(Ordering::SeqCst) {
                    positionner_compagnon(app, None);
                }
                #[cfg(not(target_os = "macos"))]
                if let Some(tray) = app.tray_by_id(ID_ICONE) {
                    if let Ok(menu) = construire_menu(app, &foyer_evt) {
                        let _ = tray.set_menu(Some(menu));
                    }
                }
            }
            "compagnon-demarrage" => {
                let cible = !crate::demarrage::est_actif();
                if let Err(err) = crate::demarrage::definir(cible) {
                    eprintln!("LaRuche: impossible de modifier le demarrage automatique ({err})");
                }
                let reel = crate::demarrage::est_actif();
                synchroniser_demarrage_web(app, reel);
                #[cfg(not(target_os = "macos"))]
                if let Some(tray) = app.tray_by_id(ID_ICONE) {
                    if let Ok(menu) = construire_menu(app, &foyer_evt) {
                        let _ = tray.set_menu(Some(menu));
                    }
                }
            }
            "compagnon-quitter" => {
                QUITTER.store(true, Ordering::Relaxed);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(move |tray, evenement| match evenement {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } => {
                basculer_compagnon(tray.app_handle(), Some(rect));
            }
            #[cfg(target_os = "macos")]
            TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Up,
                ..
            } => {
                if let Ok(menu) = construire_menu(tray.app_handle(), &foyer_menu) {
                    let _ = tray.set_menu(Some(menu));
                    let _ = tray.with_inner_tray_icon(|inner| {
                        inner.show_menu();
                    });
                    let _ = tray.set_menu(None::<Menu<tauri::Wry>>);
                }
            }
            _ => {}
        });

    #[cfg(not(target_os = "macos"))]
    {
        let menu = construire_menu(app.handle(), foyer)?;
        icone = icone.menu(&menu);
    }

    #[cfg(target_os = "macos")]
    {
        icone = icone.icon_as_template(true);
    }

    let _ = icone.build(app)?;
    TRAY_ACTIF.store(true, Ordering::Relaxed);

    #[cfg(target_os = "macos")]
    {
        raccourci_macos::enregistrer_shift_option_espace(app.handle().clone());
    }

    Ok(())
}

/// Animations natives macOS via CoreAnimation (`NSAnimationContext` + `animator`).
#[cfg(target_os = "macos")]
mod anim_macos {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use tauri::{AppHandle, Manager};

    use super::{origine_y_cocoa, ANIM_GEN, FENETRE_COMPAGNON, LARGEUR_COMPAGNON};

    const GLISSEMENT_OUVERTURE: f64 = 16.0;
    const GLISSEMENT_FERMETURE: f64 = 14.0;

    fn ns_window_ptr(app: &AppHandle) -> Option<*mut AnyObject> {
        let fenetre = app.get_webview_window(FENETRE_COMPAGNON)?;
        fenetre.ns_window().ok().map(|p| p as *mut AnyObject)
    }

    pub fn deplacer_vers(app: &AppHandle, x: f64, y_haut: f64, hauteur_primaire: f64) {
        let Some(ns_win) = ns_window_ptr(app) else {
            return;
        };
        unsafe {
            let courant: CGRect = msg_send![ns_win, frame];
            let cible = CGRect {
                origin: CGPoint {
                    x,
                    y: origine_y_cocoa(y_haut, courant.size.height, hauteur_primaire),
                },
                size: courant.size,
            };
            let ctx_cls = class!(NSAnimationContext);
            let () = msg_send![ctx_cls, beginGrouping];
            let ctx: *mut AnyObject = msg_send![ctx_cls, currentContext];
            let () = msg_send![ctx, setDuration: 0.20_f64];
            let () = msg_send![ctx, setAllowsImplicitAnimation: true];
            let anim: *mut AnyObject = msg_send![ns_win, animator];
            let () = msg_send![anim, setFrame: cible, display: true];
            let () = msg_send![ctx_cls, endGrouping];
        }
    }

    pub fn glisser_ouverture(app: &AppHandle, x: f64, y_haut: f64, hauteur_primaire: f64) {
        let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) else {
            return;
        };
        let Some(ns_win) = ns_window_ptr(app) else {
            let _ = fenetre.show();
            let _ = fenetre.set_focus();
            return;
        };

        unsafe {
            let courant: CGRect = msg_send![ns_win, frame];
            let cible = CGRect {
                origin: CGPoint {
                    x,
                    y: origine_y_cocoa(y_haut, courant.size.height, hauteur_primaire),
                },
                size: CGSize {
                    width: LARGEUR_COMPAGNON,
                    height: courant.size.height,
                },
            };
            let depart = CGRect {
                origin: CGPoint {
                    x: cible.origin.x,
                    y: cible.origin.y + GLISSEMENT_OUVERTURE,
                },
                size: cible.size,
            };
            let () = msg_send![ns_win, setFrame: depart, display: false];
            let () = msg_send![ns_win, setAlphaValue: 0.0_f64];

            let _ = fenetre.show();
            let _ = fenetre.set_focus();

            let ctx_cls = class!(NSAnimationContext);
            let () = msg_send![ctx_cls, beginGrouping];
            let ctx: *mut AnyObject = msg_send![ctx_cls, currentContext];
            let () = msg_send![ctx, setDuration: 0.22_f64];
            let () = msg_send![ctx, setAllowsImplicitAnimation: true];
            let anim: *mut AnyObject = msg_send![ns_win, animator];
            let () = msg_send![anim, setFrame: cible, display: true];
            let () = msg_send![anim, setAlphaValue: 1.0_f64];
            let () = msg_send![ctx_cls, endGrouping];
        }

        let _ = fenetre.eval(
            "if(window.LaRuche && LaRuche.Compagnon && LaRuche.Compagnon.auFocus){LaRuche.Compagnon.auFocus();}",
        );
    }

    pub fn glisser_fermeture(app: &AppHandle, gen: u64) {
        let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) else {
            return;
        };
        if !fenetre.is_visible().unwrap_or(false) {
            return;
        }
        let Some(ns_win) = ns_window_ptr(app) else {
            let _ = fenetre.hide();
            return;
        };

        let origine_avant = unsafe {
            let courant: CGRect = msg_send![ns_win, frame];
            let fin = CGRect {
                origin: CGPoint {
                    x: courant.origin.x,
                    y: courant.origin.y + GLISSEMENT_FERMETURE,
                },
                size: courant.size,
            };
            let ctx_cls = class!(NSAnimationContext);
            let () = msg_send![ctx_cls, beginGrouping];
            let ctx: *mut AnyObject = msg_send![ctx_cls, currentContext];
            let () = msg_send![ctx, setDuration: 0.16_f64];
            let () = msg_send![ctx, setAllowsImplicitAnimation: true];
            let anim: *mut AnyObject = msg_send![ns_win, animator];
            let () = msg_send![anim, setFrame: fin, display: true];
            let () = msg_send![anim, setAlphaValue: 0.0_f64];
            let () = msg_send![ctx_cls, endGrouping];
            courant
        };

        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(175));
            if ANIM_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            let h2 = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                if ANIM_GEN.load(Ordering::SeqCst) != gen {
                    return;
                }
                if let Some(w) = h2.get_webview_window(FENETRE_COMPAGNON) {
                    let _ = w.hide();
                    if let Ok(ptr) = w.ns_window() {
                        let ns_win = ptr as *mut AnyObject;
                        unsafe {
                            let () = msg_send![ns_win, setFrame: origine_avant, display: false];
                            let () = msg_send![ns_win, setAlphaValue: 1.0_f64];
                        }
                    }
                }
            });
        });
    }

    pub fn animer_hauteur(app: &AppHandle, nouvelle_hauteur: f64) {
        let Some(fenetre) = app.get_webview_window(FENETRE_COMPAGNON) else {
            return;
        };
        let Some(ns_win) = ns_window_ptr(app) else {
            return;
        };
        let visible = fenetre.is_visible().unwrap_or(false);

        unsafe {
            let courant: CGRect = msg_send![ns_win, frame];
            let delta = nouvelle_hauteur - courant.size.height;
            if delta.abs() < 1.0 {
                return;
            }
            // En coordonnees Cocoa (origine en bas a gauche), abaisser y du
            // meme delta garde le bord superieur strictement ancre sous la
            // barre de menu.
            let cible = CGRect {
                origin: CGPoint {
                    x: courant.origin.x,
                    y: courant.origin.y - delta,
                },
                size: CGSize {
                    width: LARGEUR_COMPAGNON,
                    height: nouvelle_hauteur,
                },
            };

            if visible {
                let ctx_cls = class!(NSAnimationContext);
                let () = msg_send![ctx_cls, beginGrouping];
                let ctx: *mut AnyObject = msg_send![ctx_cls, currentContext];
                let () = msg_send![ctx, setDuration: 0.24_f64];
                let () = msg_send![ctx, setAllowsImplicitAnimation: true];
                let anim: *mut AnyObject = msg_send![ns_win, animator];
                let () = msg_send![anim, setFrame: cible, display: true];
                let () = msg_send![ctx_cls, endGrouping];
            } else {
                let () = msg_send![ns_win, setFrame: cible, display: false];
            }
        }
    }
}

/// Raccourci global macOS Shift + Option + Espace via Carbon `RegisterEventHotKey`
/// (ne requiert aucune autorisation d'Accessibilite).
#[cfg(target_os = "macos")]
mod raccourci_macos {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use tauri::AppHandle;

    use super::basculer_par_raccourci;

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

    const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    const K_VK_SPACE: u32 = 49;
    const SHIFT_KEY: u32 = 1 << 9;
    const OPTION_KEY: u32 = 1 << 11;
    const SIGNATURE_LARUCHE: u32 = u32::from_be_bytes(*b"LRCH");

    #[repr(C)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[repr(C)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    type EventHandlerCallRef = *mut c_void;
    type EventRef = *mut c_void;
    type EventTargetRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;
    type OSStatus = i32;

    type EventHandlerProcPtr = unsafe extern "C" fn(
        next_handler: EventHandlerCallRef,
        event: EventRef,
        user_data: *mut c_void,
    ) -> OSStatus;

    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: EventHandlerProcPtr,
            in_num_types: u32,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> OSStatus;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> OSStatus;
    }

    unsafe extern "C" fn gestionnaire_raccourci(
        _next: EventHandlerCallRef,
        _event: EventRef,
        _user_data: *mut c_void,
    ) -> OSStatus {
        if let Some(app) = APP_HANDLE.get() {
            basculer_par_raccourci(app);
        }
        0
    }

    pub fn enregistrer_shift_option_espace(app: AppHandle) {
        let _ = APP_HANDLE.set(app);
        unsafe {
            let cible = GetApplicationEventTarget();
            let spec = EventTypeSpec {
                event_class: K_EVENT_CLASS_KEYBOARD,
                event_kind: K_EVENT_HOT_KEY_PRESSED,
            };
            let mut handler_ref: EventHandlerRef = std::ptr::null_mut();
            let err_h = InstallEventHandler(
                cible,
                gestionnaire_raccourci,
                1,
                &spec,
                std::ptr::null_mut(),
                &mut handler_ref,
            );
            if err_h != 0 {
                eprintln!("LaRuche: echec installation gestionnaire raccourci ({err_h})");
                return;
            }
            let key_id = EventHotKeyID {
                signature: SIGNATURE_LARUCHE,
                id: 1,
            };
            let mut hotkey_ref: EventHotKeyRef = std::ptr::null_mut();
            let err_k = RegisterEventHotKey(
                K_VK_SPACE,
                SHIFT_KEY | OPTION_KEY,
                key_id,
                cible,
                0,
                &mut hotkey_ref,
            );
            if err_k != 0 {
                eprintln!("LaRuche: raccourci Shift+Option+Espace deja pris ({err_k})");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Instant;

    use super::{consommer_masquage_recent, dessiner_ruche_rgba, origine_y_cocoa, url_compagnon};

    #[test]
    fn origine_y_cocoa_place_le_haut_de_la_fenetre_a_la_bonne_hauteur() {
        // Ecran 900 pt, haut de bulle a 32 pt, hauteur 204 pt -> bas Cocoa a 664 pt.
        assert!((origine_y_cocoa(32.0, 204.0, 900.0) - 664.0).abs() < 1e-6);
    }

    #[test]
    fn icone_barre_a_des_pixels_visibles_et_des_marges_transparentes() {
        let rgba = dessiner_ruche_rgba(44, true);
        assert_eq!(rgba.len(), 44 * 44 * 4);
        assert_eq!(rgba[3], 0);
        let centre = (22 * 44 + 22) * 4;
        assert_eq!(rgba[centre + 3], 255);
    }

    #[test]
    fn url_compagnon_ajoute_le_parametre_et_le_fragment_chat() {
        let base: tauri::Url = "http://127.0.0.1:8419".parse().unwrap();
        let u = url_compagnon(&base);
        assert_eq!(u.as_str(), "http://127.0.0.1:8419/?compagnon=1#chat");
    }

    #[test]
    fn consommer_masquage_recent_ne_bloque_pas_et_reinitialise() {
        let m = Mutex::new(Some(Instant::now()));
        assert!(consommer_masquage_recent(&m));
        assert!(!consommer_masquage_recent(&m));
    }
}
