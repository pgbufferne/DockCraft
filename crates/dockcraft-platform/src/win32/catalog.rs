//! Catalogue d'applications Windows : les raccourcis `.lnk` du menu Démarrer.
//!
//! * identifiant d'application = nom du raccourci + `.lnk` (`Mozilla Firefox.lnk`) ; `get` accepte aussi
//!   la forme sans suffixe (`mozilla firefox`) et la forme `.desktop` (anciennes configurations, héritées de la version Linux) ;
//! * une fenêtre est rattachée à une application par le chemin de son exécutable (cible du raccourci),
//!   puis par le nom de l'exécutable, puis par le nom du raccourci ;
//! * une fenêtre dont l'exécutable n'est dans aucun raccourci (application maison, portable, du Store…) reçoit
//!   une entrée « synthétique » : son identifiant est le chemin de l'exécutable (pour une application
//!   du Store, le nom du fichier seul, car le dossier du paquet change à chaque mise à jour). Elle peut ainsi
//!   être épinglée, et l'identifiant épinglé suffit à la reconstruire au démarrage suivant ;
//! * une application UWP / Store (Calculatrice, Photos, Paramètres…) n'a ni raccourci ni exécutable utilisable, et
//!   toutes ses fenêtres sont hébergées par `ApplicationFrameHost.exe` : elle est identifiée par son AUMID
//!   (identifiant `shell:AppsFolder\<AUMID>`, qui est aussi ce qu'on lance et ce dont on tire l'icône). Celles que le shell
//!   liste dans « Applications » sont aussi proposées dans les menus (`scan`), mais ne servent jamais à rattacher une
//!   fenêtre à un exécutable : elles restent hors de `by_exe`, `by_stem` et `by_name`.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
    time::{Duration, Instant},
};

use dockcraft_core::AppCatalog;

use super::shortcut::{self, ComGuard};

/// Suffixe des identifiants des applications du menu Démarrer (`Firefox.lnk`). Les identifiants sont ceux du
/// catalogue, tels quels : le cœur n'y ajoute plus le suffixe `.desktop` de Freedesktop (cf. `normalize_app_id`),
/// donc l'épinglage et le rattachement des fenêtres comparent la même chaîne.
pub const APP_ID_SUFFIX: &str = ".lnk";

/// Programmes « hôtes » : leur exécutable ne désigne pas une application précise.
const HOSTS: [&str; 4] = ["explorer", "msiexec", "rundll32", "applicationframehost"];
/// Hôtes de console : l'application réelle (PowerShell, cmd…) est un processus fils, pas rattachable par l'exécutable.
const CONSOLE_HOSTS: [&str; 2] = ["conhost", "openconsole"];
const MAX_DEPTH: usize = 6;

/// Équivalent Windows des *Desktop Actions* : pas de listes de raccourcis pour l'instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAction {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppEntry {
    /// `Mozilla Firefox.lnk`.
    pub id: String,
    pub name: String,
    /// Description du raccourci.
    pub generic_name: Option<String>,
    pub link: PathBuf,
    pub target: Option<PathBuf>,
    pub arguments: String,
    pub working_dir: Option<PathBuf>,
    /// Emplacement d'icône au format Windows `fichier,indice` (ou chemin seul).
    pub icon: Option<String>,
    pub no_display: bool,
    pub actions: Vec<AppAction>,
}

/// Dossiers du menu Démarrer : utilisateur d'abord (il masque le dossier commun en cas de doublon).
pub fn start_menu_dirs() -> Vec<PathBuf> {
    ["APPDATA", "ProgramData"].iter().filter_map(|v| std::env::var_os(v)).map(|base| PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs")).collect()
}

/// Clé de recherche d'un identifiant : minuscules, sans suffixe `.lnk` / `.desktop` / `.exe`.
pub(crate) fn key(id: &str) -> String {
    let mut k = id.trim().to_lowercase();
    // Plusieurs suffixes peuvent se cumuler (`firefox.lnk.desktop`) : on les retire tous.
    while let Some(stem) = [".desktop", ".lnk", ".exe"].iter().find_map(|s| k.strip_suffix(s)) {
        k = stem.to_owned();
    }
    k
}

fn path_key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn stem_key(p: &Path) -> Option<String> {
    p.file_stem().map(|s| s.to_string_lossy().to_lowercase())
}

fn is_host(stem: &str) -> bool {
    HOSTS.contains(&stem)
}

/// Identifiant d'une application absente du menu Démarrer : le chemin (ou le nom) de ce qu'on lance.
fn synthetic_id(launch: &Path) -> String {
    launch.display().to_string()
}

/// Identifiant d'une application UWP / Store : `shell:AppsFolder\<AUMID>`, c'est-à-dire ce que Windows sait
/// lancer et illustrer (le même texte sert de lien et de nom d'icône). Aucune ambiguïté avec un chemin de fichier.
fn uwp_id(aumid: &str) -> String {
    format!("{}{aumid}", super::shell_icons::UWP_ICON_PREFIX)
}

/// AUMID (`Famille_éditeur!Application`) contenu dans un identifiant d'application UWP (préfixe insensible à la casse).
fn uwp_aumid_of(id: &str) -> Option<&str> {
    let id = id.trim();
    let prefix = super::shell_icons::UWP_ICON_PREFIX;
    let head = id.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &id[prefix.len()..]).filter(|a| a.contains('!'))
}

/// Nom d'affichage d'une application UWP, lu par le shell. Le travail se fait sur un fil dédié, comme pour
/// `reload` : le fil appelant (l'UI) peut avoir initialisé COM/OLE dans un autre mode (winit).
fn uwp_display_name(aumid: &str) -> Option<String> {
    let aumid = aumid.to_owned();
    std::thread::Builder::new()
        .name("dockcraft-uwp-name".into())
        .spawn(move || super::icons::app_display_name(&aumid))
        .ok()?
        .join()
        .ok()?
}

/// Alias d'exécution du Store dont le nom diffère de celui de l'exécutable du paquet.
fn packaged_launch_name(file: &str) -> String {
    match file.to_lowercase().as_str() {
        "windowsterminal.exe" => "wt.exe".to_owned(),
        _ => file.to_owned(),
    }
}


/// Entrée pour un exécutable que le menu Démarrer ne connaît pas.
fn synthesize(exe: &Path) -> Option<AppEntry> {
    let stem = exe.file_stem()?.to_string_lossy().into_owned();
    let file = exe.file_name()?.to_string_lossy().into_owned();
    // Application du Store : le dossier du paquet est versionné et ne se lance pas directement ;
    // on s'appuie sur l'alias d'exécution (dossier `WindowsApps` du PATH).
    let is_store = path_key(exe).contains(r"\windowsapps\");
    let launch = if is_store { PathBuf::from(packaged_launch_name(&file)) } else { exe.to_path_buf() };
    let has_exe_icon = !is_store || file.eq_ignore_ascii_case("ms-teams.exe");
    Some(AppEntry {
        id: synthetic_id(&launch),
        name: stem,
        link: launch.clone(),
        target: Some(launch),
        icon: if has_exe_icon { Some(format!("{},0", exe.display())) } else { None },
        ..Default::default()
    })


}


/// Alias d'exécution du Store (`%LOCALAPPDATA%\Microsoft\WindowsApps\<nom>`), s'il existe.
fn windowsapps_alias(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps").join(name);
    // `symlink_metadata` : ces alias sont des points d'analyse que `exists()` ne sait pas suivre.
    fs::symlink_metadata(&p).is_ok().then_some(p)
}

/// Désinstallateurs et assimilés : sans intérêt dans un lanceur.
fn is_noise(name: &str) -> bool {
    let n = name.to_lowercase();
    ["uninstall", "désinstall", "desinstall", "unins000"].iter().any(|w| n.contains(w))
}

fn is_launchable(target: &Path) -> bool {
    target.extension().map(|e| e.to_string_lossy().to_lowercase()).is_some_and(|e| ["exe", "bat", "cmd", "com", "msc"].contains(&e.as_str()))
}

fn collect_links(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(read) = fs::read_dir(dir) else { return };
    for e in read.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < MAX_DEPTH {
                collect_links(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            out.push(p);
        }
    }
}

#[derive(Default)]
struct State {
    entries: Vec<Arc<AppEntry>>,
    by_key: HashMap<String, usize>,
    by_exe: HashMap<String, usize>,
    by_stem: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

impl State {
    /// Plusieurs raccourcis peuvent viser le même exécutable (`firefox.exe` : « Mozilla Firefox », mais aussi
    /// des applications web ou des profils avec arguments). Pour rattacher une fenêtre, on préfère le raccourci
    /// sans argument dont le nom contient celui de l'exécutable ; à égalité, le premier rencontré.
 fn rank(e: &AppEntry, stem: &str) -> u8 {
     let args = e.arguments.trim();
     let is_web_tab = args.contains("--taskbar-tab") || args.contains("--app=") || args.contains("http://") || args.contains("https://");
     if is_web_tab {
         return 0;
     }
     u8::from(args.is_empty()) * 4 + u8::from(e.name.to_lowercase().contains(stem)) * 2 + 1
 }


    fn insert(&mut self, e: AppEntry) {
        let i = self.entries.len();
        self.by_key.entry(key(&e.id)).or_insert(i);
        self.by_name.entry(e.name.to_lowercase()).or_insert(i);
        if let Some(t) = e.target.clone() {
            let stem = stem_key(&t).unwrap_or_default();
            if !is_host(&stem) {
                let better = |map: &HashMap<String, usize>, k: &str, entries: &[Arc<AppEntry>]| match map.get(k) {
                    None => true,
                    Some(&j) => Self::rank(&e, &stem) > Self::rank(&entries[j], &stem),
                };
                let (exe, st) = (path_key(&t), stem.clone());
                if better(&self.by_exe, &exe, &self.entries) {
                    self.by_exe.insert(exe, i);
                }
                if better(&self.by_stem, &st, &self.entries) {
                    self.by_stem.insert(st, i);
                }
            }
        }
        self.entries.push(Arc::new(e));
    }

    /// Entrée listée dans les menus et retrouvable par identifiant, sans participer à la résolution des fenêtres
    /// (applications du Store : leurs fenêtres sont identifiées par AUMID, pas par exécutable ni par nom).
    fn insert_listed(&mut self, e: AppEntry) {
        let i = self.entries.len();
        self.by_key.entry(key(&e.id)).or_insert(i);
        // `get("calculatrice")` : utile pour une configuration écrite à la main ; un raccourci du même nom a la priorité.
        self.by_key.entry(key(&e.name)).or_insert(i);
        self.entries.push(Arc::new(e));
    }
}

    /// Lit tous les raccourcis. À appeler sur un fil où COM peut être initialisé (voir `reload`).
/// Lit tous les raccourcis. À appeler sur un fil où COM peut être initialisé (voir `reload`).
fn scan(dirs: &[PathBuf], store_apps: bool) -> State {
    let mut state = State::default();
    let Some(_com) = ComGuard::new() else {
        tracing::warn!("COM indisponible : catalogue d'applications vide");
        return state;
    };


    let mut seen: HashSet<String> = HashSet::new();
    for dir in dirs {
        let mut links = Vec::new();
        collect_links(dir, 0, &mut links);
        links.sort();
        for link in links {
            let Some(name) = link.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            if is_noise(&name) || !seen.insert(key(&name)) {
                continue; // désinstallateur, ou masqué par un dossier de priorité supérieure
            }
            let sc = shortcut::read(&link).unwrap_or_default();
            if sc.target.as_deref().is_some_and(|t| !is_launchable(t)) {
                continue; // dossier, document, lien Internet…
            }
            if sc.arguments.contains("--taskbar-tab") || sc.arguments.contains("--app=") {
                continue;
            }

            let icon = match (&sc.icon, &sc.target) {
                (Some((f, i)), _) => Some(format!("{},{i}", f.display())),
                (None, Some(t)) => Some(format!("{},0", t.display())),
                (None, None) => Some(link.display().to_string()),
            };
            state.insert(AppEntry {
                id: format!("{name}{APP_ID_SUFFIX}"),
                name,
                generic_name: sc.description,
                link,
                target: sc.target,
                arguments: sc.arguments,
                working_dir: sc.working_dir,
                icon,
                no_display: false,
                actions: Vec::new(),
            });
        }
    }
    if store_apps {
        for (aumid, name) in super::icons::enumerate_store_apps() {
            if is_noise(&name) || !seen.insert(key(&name)) {
                continue; // désinstallateur, ou même nom qu'un raccourci du menu Démarrer (qui a la priorité)
            }
            let id = uwp_id(&aumid);
            let (link, icon) = (PathBuf::from(&id), Some(id.clone()));
            state.insert_listed(AppEntry { id, name, link, icon, ..Default::default() });
        }
    }
    tracing::debug!("{} applications indexées", state.entries.len());
    state
}

pub struct WindowsCatalog {
    dirs: Vec<PathBuf>,
    /// Lister aussi les applications UWP / Store (dossier « Applications » du shell) : faux pour les tests.
    store_apps: bool,
    state: RwLock<State>,
    /// Entrées synthétiques (voir l'en-tête du module) : jamais listées dans les menus, seulement retrouvées par `get`.
    extra: RwLock<HashMap<String, Arc<AppEntry>>>,
}

// ───────────────────────── catégories ─────────────────────────

/// Catégorie principale Windows, dans l'ordre d'affichage des menus (équivalent Freedesktop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MainCategory {
    Development,
    Internet,
    Multimedia,
    Graphics,
    Office,
    Education,
    Games,
    Science,
    System,
    Settings,
    Utilities,
    /// Aucune catégorie principale reconnue.
    Other,
}

impl MainCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Development => "Développement",
            Self::Internet => "Internet",
            Self::Multimedia => "Multimédia",
            Self::Graphics => "Graphisme",
            Self::Office => "Bureautique",
            Self::Education => "Éducation",
            Self::Games => "Jeux",
            Self::Science => "Science",
            Self::System => "Système",
            Self::Settings => "Paramètres",
            Self::Utilities => "Utilitaires",
            Self::Other => "Autres",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        Some(match tag {
            "Development" => Self::Development,
            "Network" => Self::Internet,
            "AudioVideo" | "Audio" | "Video" => Self::Multimedia,
            "Graphics" => Self::Graphics,
            "Office" => Self::Office,
            "Education" => Self::Education,
            "Game" => Self::Games,
            "Science" => Self::Science,
            "System" => Self::System,
            "Settings" => Self::Settings,
            "Utility" => Self::Utilities,
            _ => return None,
        })
    }
}

impl AppEntry {
    /// Catégorie principale : déduite du nom ou de la cible (heuristique simple).
    pub fn main_category(&self) -> MainCategory {
        // Essayer de déduire la catégorie du nom de l'application
        let name = self.name.to_lowercase();
        let target = self.target.as_ref().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
        let combined = format!("{} {}", name, target);

        if combined.contains("settings") || combined.contains("control panel") || combined.contains("paramètre") {
            return MainCategory::Settings;
        }
        if combined.contains("terminal") || combined.contains("cmd") || combined.contains("powershell") || combined.contains("dev") || combined.contains("code") || combined.contains("studio") || combined.contains("git") {
            return MainCategory::Development;
        }
        if combined.contains("browser") || combined.contains("firefox") || combined.contains("chrome") || combined.contains("edge") || combined.contains("internet") || combined.contains("mail") || combined.contains("outlook") || combined.contains("thunderbird") {
            return MainCategory::Internet;
        }
        if combined.contains("media") || combined.contains("player") || combined.contains("video") || combined.contains("music") || combined.contains("spotify") || combined.contains("vlc") {
            return MainCategory::Multimedia;
        }
        if combined.contains("photo") || combined.contains("paint") || combined.contains("gimp") || combined.contains("photoshop") || combined.contains("graphic") || combined.contains("image") {
            return MainCategory::Graphics;
        }
        if combined.contains("office") || combined.contains("word") || combined.contains("excel") || combined.contains("powerpoint") || combined.contains("libreoffice") || combined.contains("writer") || combined.contains("calc") {
            return MainCategory::Office;
        }
        if combined.contains("game") || combined.contains("steam") || combined.contains("epic") || combined.contains("xbox") {
            return MainCategory::Games;
        }
        if combined.contains("system") || combined.contains("task manager") || combined.contains("gestionnaire") || combined.contains("regedit") {
            return MainCategory::System;
        }
        if combined.contains("utility") || combined.contains("calculator") || combined.contains("calculatrice") || combined.contains("notepad") || combined.contains("bloc-notes") || combined.contains("tool") {
            return MainCategory::Utilities;
        }
        MainCategory::Other
    }
}

impl WindowsCatalog {
    /// Index du menu Démarrer de l'utilisateur et du dossier commun.
    pub fn load() -> Arc<Self> {
        Arc::new(Self::new(start_menu_dirs(), true))
    }

    /// Sans les applications du Store : le shell réel n'a pas sa place dans les tests.
    pub fn from_dirs(dirs: Vec<PathBuf>) -> Self {
        Self::new(dirs, false)
    }

    fn new(dirs: Vec<PathBuf>, store_apps: bool) -> Self {
        let c = Self { dirs, store_apps, state: RwLock::default(), extra: RwLock::default() };
        c.reload();
        c
    }

    /// Relit les dossiers (après une installation, ou `--reload`). Le travail se fait sur un fil dédié :
    /// le fil appelant peut déjà avoir initialisé COM/OLE dans un autre mode (winit).
    pub fn reload(&self) {
        let dirs = self.dirs.clone();
        let store_apps = self.store_apps;
        let fresh = std::thread::Builder::new().name("dockcraft-catalog".into()).spawn(move || scan(&dirs, store_apps)).ok().and_then(|h| h.join().ok()).unwrap_or_default();
        if let Ok(mut w) = self.state.write() {
            *w = fresh;
        }
    }

    pub fn entries(&self) -> Vec<Arc<AppEntry>> {
        self.state.read().map(|s| s.entries.clone()).unwrap_or_default()
    }

    /// Par identifiant : `Mozilla Firefox.lnk`, `mozilla firefox`, ou `mozilla firefox.desktop`.
    /// À défaut, par nom d'exécutable (`firefox` → le raccourci de Firefox), pour que `firefox.lnk`
    /// d'un `config.toml` ou de la CLI désigne bien l'application.
    pub fn get(&self, id: &str) -> Option<Arc<AppEntry>> {
        self.get_in_menu(id).or_else(|| self.get_synthetic(id))
    }

    fn get_in_menu(&self, id: &str) -> Option<Arc<AppEntry>> {
        let s = self.state.read().ok()?;
        let k = key(id);
        let hit = s.by_key.get(&k).or_else(|| s.by_stem.get(&k))?;
        Some(Arc::clone(&s.entries[*hit]))
    }

    /// Entrée synthétique : déjà vue pendant cette session, ou reconstruite depuis l'identifiant épinglé.
    fn get_synthetic(&self, id: &str) -> Option<Arc<AppEntry>> {
        if let Some(e) = self.extra.read().ok()?.get(&key(id)) {
            return Some(Arc::clone(e));
        }
        if let Some(aumid) = uwp_aumid_of(id) {
            return self.uwp_entry(aumid);
        }
        let raw = id.trim();
        let raw = raw.strip_suffix(".desktop").unwrap_or(raw);
        let p = Path::new(raw);
        if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
            return None;
        }
        if p.is_absolute() {
            return p.is_file().then(|| synthesize(p)).flatten().and_then(|e| self.insert_synthetic(e));
        }
        // Nom seul : application du Store, lançable s'il existe un alias d'exécution de ce nom.
        let alias = windowsapps_alias(raw)?;
        let mut e = synthesize(&alias)?;
        e.id = synthetic_id(p);
        e.link = p.to_path_buf();
        e.target = Some(p.to_path_buf());
        self.insert_synthetic(e)
    }

    fn insert_synthetic(&self, entry: AppEntry) -> Option<Arc<AppEntry>> {
        let k = key(&entry.id);
        if let Some(e) = self.extra.read().ok()?.get(&k) {
            return Some(Arc::clone(e));
        }
        let mut w = self.extra.write().ok()?;
        Some(Arc::clone(w.entry(k).or_insert_with(|| Arc::new(entry))))
    }

    /// Entrée synthétique d'une application UWP / Store, d'après son AUMID exact. `None` si le shell ne la connaît
    /// pas (désinstallée) : l'échec est mémorisé une minute, car `get` est appelé à chaque image par l'UI.
    pub(super) fn uwp_entry(&self, aumid: &str) -> Option<Arc<AppEntry>> {
        if !aumid.contains('!') {
            return None;
        }
        let id = uwp_id(aumid);
        if let Some(e) = self.get_in_menu(&id) {
            return Some(e);
        }
        if let Some(e) = self.extra.read().ok()?.get(&key(&id)) {
            return Some(Arc::clone(e));
        }
        static MISSING: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
        let missing = MISSING.get_or_init(Default::default);
        if let Ok(m) = missing.lock() {
            if m.get(aumid).is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
                return None;
            }
        }
        let Some(name) = uwp_display_name(aumid) else {
            if let Ok(mut m) = missing.lock() {
                m.insert(aumid.to_owned(), Instant::now());
            }
            tracing::debug!("application UWP inconnue du shell : {aumid}");
            return None;
        };
        let (link, icon) = (PathBuf::from(&id), Some(id.clone()));
        self.insert_synthetic(AppEntry { id, name, link, icon, ..Default::default() })
    }

    /// Application à laquelle appartient un processus, d'après le chemin de son exécutable. Un exécutable
    /// inconnu du menu Démarrer reçoit une entrée synthétique (sauf les hôtes : Explorateur, consoles…).
    pub fn resolve_exe(&self, exe: &Path) -> Option<Arc<AppEntry>> {
        if let Some(hit) = self.resolve_in_menu(exe) {
            return Some(hit);
        }
        let stem = stem_key(exe)?;
        if is_host(&stem) || CONSOLE_HOSTS.contains(&stem.as_str()) {
            return None;
        }
        synthesize(exe).and_then(|e| self.insert_synthetic(e))
    }

    fn resolve_in_menu(&self, exe: &Path) -> Option<Arc<AppEntry>> {
        let s = self.state.read().ok()?;
        let stem = stem_key(exe)?;
        let hit = s.by_exe.get(&path_key(exe)).or_else(|| s.by_stem.get(&stem)).or_else(|| s.by_name.get(&stem))?;
        Some(Arc::clone(&s.entries[*hit]))
    }

    /// Explorateur de fichiers : ses fenêtres appartiennent à `explorer.exe`, un hôte, donc on les reconnaît à leur classe.
    pub(super) fn file_explorer(&self) -> Option<Arc<AppEntry>> {
        if let Ok(s) = self.state.read() {
            for name in ["explorateur de fichiers", "file explorer"] {
                if let Some(&i) = s.by_name.get(name) {
                    return Some(Arc::clone(&s.entries[i]));
                }
            }
        }
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut e = synthesize(&PathBuf::from(root).join("explorer.exe"))?;
        e.name = "Explorateur de fichiers".to_owned();
        self.insert_synthetic(e)
    }

    /// Applications groupées par catégorie principale (équivalent de `DesktopIndex::apps_by_category`).
    pub fn apps_by_category(&self) -> Vec<(MainCategory, Vec<Arc<AppEntry>>)> {
        let mut groups: std::collections::BTreeMap<MainCategory, Vec<Arc<AppEntry>>> = std::collections::BTreeMap::new();
        for e in self.entries().into_iter().filter(|e| !e.no_display) {
            groups.entry(e.main_category()).or_default().push(e);
        }
        for apps in groups.values_mut() {
            apps.sort_by_key(|e| e.name.to_lowercase());
        }
        groups.into_iter().collect()
    }
}

impl AppCatalog for WindowsCatalog {
    fn label(&self, app_id: &str) -> Option<String> {
        self.get(app_id).map(|e| e.name.clone())
    }
    fn icon_name(&self, app_id: &str) -> Option<String> {
        self.get(app_id).and_then(|e| e.icon.clone())
    }
    fn is_installed(&self, app_id: &str) -> bool {
        self.get(app_id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, target: &str) -> AppEntry {
        AppEntry { id: format!("{name}{APP_ID_SUFFIX}"), name: name.into(), target: Some(PathBuf::from(target)), ..Default::default() }
    }

    #[test]
    fn ids_are_matched_leniently() {
        assert_eq!(key("Mozilla Firefox.lnk"), "mozilla firefox");
        assert_eq!(key("firefox.desktop"), "firefox");
        assert_eq!(key("Firefox"), "firefox");
        assert_eq!(key("Firefox.lnk.desktop"), "firefox");
    }

    #[test]
    fn windows_are_resolved_by_path_then_stem_then_name() {
        let mut s = State::default();
        s.insert(entry("Firefox", r"C:\Program Files\Mozilla Firefox\firefox.exe"));
        s.insert(entry("Explorateur", r"C:\Windows\explorer.exe"));
        let cat = WindowsCatalog { dirs: vec![], store_apps: false, state: RwLock::new(s), extra: RwLock::default() };
        assert_eq!(cat.resolve_exe(Path::new(r"c:\program files\mozilla firefox\FIREFOX.EXE")).unwrap().name, "Firefox");
        assert_eq!(cat.resolve_exe(Path::new(r"D:\portable\firefox.exe")).unwrap().name, "Firefox");
        assert_eq!(cat.resolve_exe(Path::new(r"C:\x\Firefox.exe")).unwrap().name, "Firefox");
        assert!(cat.resolve_exe(Path::new(r"C:\Windows\explorer.exe")).is_none(), "hôte : jamais rattaché par l'exécutable");
        assert!(cat.get("firefox.desktop").is_some());
        assert_eq!(cat.get("firefox.lnk").unwrap().id, "Firefox.lnk");
    }

    #[test]
    fn plain_shortcut_wins_over_web_app_shortcuts() {
        let mut s = State::default();
        let mut web = entry("Google Gemini", r"C:\Program Files\Mozilla Firefox\firefox.exe");
        web.arguments = "--new-window https://gemini.google.com".into();
        s.insert(web);
        s.insert(entry("Mozilla Firefox", r"C:\Program Files\Mozilla Firefox\firefox.exe"));
        let cat = WindowsCatalog { dirs: vec![], store_apps: false, state: RwLock::new(s), extra: RwLock::default() };
        assert_eq!(cat.resolve_exe(Path::new(r"C:\Program Files\Mozilla Firefox\firefox.exe")).unwrap().name, "Mozilla Firefox");
        assert_eq!(cat.get("firefox").unwrap().name, "Mozilla Firefox");
    }

    #[test]
    fn unknown_executables_get_a_stable_synthetic_id() {
        let cat = WindowsCatalog { dirs: vec![], store_apps: false, state: RwLock::default(), extra: RwLock::default() };
        let e = cat.resolve_exe(Path::new(r"C:\Apps\MailCraft\MailCraft.exe")).unwrap();
        assert_eq!(e.id, r"C:\Apps\MailCraft\MailCraft.exe");
        assert_eq!(cat.get(&e.id).unwrap().name, "MailCraft");
        assert!(cat.resolve_exe(Path::new(r"C:\Windows\System32\conhost.exe")).is_none(), "hôte de console");
        let store = cat.resolve_exe(Path::new(r"C:\Program Files\WindowsApps\Microsoft.ScreenSketch_1.0_x64__8wekyb3d8bbwe\SnippingTool\SnippingTool.exe")).unwrap();
        assert_eq!(store.id, "SnippingTool.exe", "application du Store : nom de fichier seul");
    }

    #[test]
    fn uwp_ids_roundtrip_and_stay_out_of_the_other_families() {
        let aumid = "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
        let id = uwp_id(aumid);
        assert_eq!(id, r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        assert_eq!(uwp_aumid_of(&id), Some(aumid));
        assert_eq!(uwp_aumid_of(&id.replacen("shell:AppsFolder", "SHELL:APPSFOLDER", 1)), Some(aumid), "préfixe insensible à la casse");
        assert_eq!(uwp_aumid_of(r"shell:AppsFolder\Foo"), None, "pas un AUMID de paquet (pas de « ! »)");
        assert_eq!(uwp_aumid_of("Firefox.lnk"), None);
        assert_eq!(uwp_aumid_of(r"C:\Apps\Foo!\foo.exe"), None, "un chemin contenant « ! » n'est pas un AUMID");
        assert!(!id.ends_with(APP_ID_SUFFIX) && !id.ends_with(".exe"));
        // `get` retrouve l'entrée quelle que soit la casse de l'identifiant épinglé.
        assert_eq!(key(&id), key(&id.to_uppercase()));
    }

    #[test]
    fn store_apps_are_listed_but_never_resolve_windows() {
        let aumid = "Microsoft.Windows.Photos_8wekyb3d8bbwe!App";
        let mut s = State::default();
        s.insert_listed(AppEntry { id: uwp_id(aumid), name: "Photos".into(), ..Default::default() });
        let cat = WindowsCatalog { dirs: vec![], store_apps: false, state: RwLock::new(s), extra: RwLock::default() };
        assert_eq!(cat.entries().len(), 1, "listée dans le lanceur");
        assert_eq!(cat.get(&uwp_id(aumid)).unwrap().name, "Photos", "retrouvée par identifiant (épinglage)");
        assert_eq!(cat.uwp_entry(aumid).unwrap().name, "Photos", "l'entrée du menu a la priorité sur une synthétique");
        let by_exe = cat.resolve_exe(Path::new(r"C:\x\Photos.exe")).unwrap();
        assert_eq!(by_exe.id, r"C:\x\Photos.exe", "un exécutable homonyme ne lui est pas rattaché");
        assert_eq!(cat.get("photos").unwrap().id, uwp_id(aumid), "désignable par son nom dans une configuration écrite à la main");
    }

    #[test]
    fn uninstallers_are_noise() {
        assert!(is_noise("Uninstall Foo"));
        assert!(!is_noise("Foo"));
    }
}
