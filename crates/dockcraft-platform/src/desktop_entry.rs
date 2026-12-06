//! Fichiers `.desktop` (Desktop Entry Specification) : analyse, index et association fenêtre → application.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use dockcraft_core::AppCatalog;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAction {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopEntry {
    /// Identifiant de fichier, ex. `org.gnome.Nautilus.desktop`.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub generic_name: Option<String>,
    pub exec: String,
    pub try_exec: Option<String>,
    pub icon: Option<String>,
    pub startup_wm_class: Option<String>,
    pub no_display: bool,
    pub terminal: bool,
    pub mime_types: Vec<String>,
    /// Catégories Freedesktop (`Categories=`), dans l'ordre du fichier.
    pub categories: Vec<String>,
    /// Actions « Nouvelle fenêtre », « Navigation privée », etc.
    pub actions: Vec<DesktopAction>,
}

// ───────────────────────────── analyse ─────────────────────────────

type Group = (String, Vec<(String, String)>);

fn parse_groups(text: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            groups.push((name.to_owned(), Vec::new()));
        } else if let (Some((k, v)), Some(last)) = (line.split_once('='), groups.last_mut()) {
            last.1.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    groups
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(';') => out.push(';'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn get<'a>(kv: &'a [(String, String)], key: &str) -> Option<&'a str> {
    kv.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// `Name[fr_FR]`, puis `Name[fr]`, puis `Name`.
fn localized(kv: &[(String, String)], key: &str, locales: &[String]) -> Option<String> {
    locales
        .iter()
        .find_map(|l| get(kv, &format!("{key}[{l}]")))
        .or_else(|| get(kv, key))
        .map(unescape)
}

fn flag(kv: &[(String, String)], key: &str) -> bool {
    get(kv, key) == Some("true")
}

fn list(value: Option<&str>) -> Vec<String> {
    value.map(|v| v.split(';').filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default()
}

/// `fr_FR.UTF-8@euro` → `["fr_FR", "fr"]`.
pub fn locale_candidates() -> Vec<String> {
    let raw = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty() && v != "C" && v != "POSIX")).unwrap_or_default();
    let base = raw.split(['.', '@']).next().unwrap_or_default();
    let mut out = Vec::new();
    if !base.is_empty() {
        out.push(base.to_owned());
        if let Some((lang, _)) = base.split_once('_') {
            out.push(lang.to_owned());
        }
    }
    out
}

impl DesktopEntry {
    pub fn parse(id: &str, path: &Path, text: &str, locales: &[String]) -> Option<Self> {
        let groups = parse_groups(text);
        let main = &groups.iter().find(|(n, _)| n == "Desktop Entry")?.1;
        if get(main, "Type") != Some("Application") || flag(main, "Hidden") {
            return None;
        }
        // Respecte OnlyShowIn / NotShowIn selon $XDG_CURRENT_DESKTOP (ex. OnlyShowIn=KDE; sous Cinnamon).
        let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();
        if !desktops.is_empty() {
            let only = list(get(main, "OnlyShowIn"));
            if !only.is_empty() && !only.iter().any(|d| desktops.contains(&d.to_ascii_lowercase())) {
                return None;
            }
            let not = list(get(main, "NotShowIn"));
            if not.iter().any(|d| desktops.contains(&d.to_ascii_lowercase())) {
                return None;
            }
        }

        let actions = list(get(main, "Actions"))
            .into_iter()
            .filter_map(|aid| {
                let kv = &groups.iter().find(|(n, _)| *n == format!("Desktop Action {aid}"))?.1;
                Some(DesktopAction { name: localized(kv, "Name", locales)?, exec: get(kv, "Exec")?.to_owned(), icon: get(kv, "Icon").map(String::from), id: aid })
            })
            .collect();
        Some(Self {
            id: id.to_owned(),
            path: path.to_owned(),
            name: localized(main, "Name", locales)?,
            generic_name: localized(main, "GenericName", locales),
            exec: get(main, "Exec")?.to_owned(),
            try_exec: get(main, "TryExec").map(String::from),
            icon: get(main, "Icon").map(String::from),
            startup_wm_class: get(main, "StartupWMClass").map(String::from),
            no_display: flag(main, "NoDisplay"),
            terminal: flag(main, "Terminal"),
            mime_types: list(get(main, "MimeType")),
            categories: list(get(main, "Categories")),
            actions,
        })
    }
}

// ───────────────────────── catégories ─────────────────────────

/// Catégorie principale Freedesktop, dans l'ordre d'affichage des menus.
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

    /// Catégories principales de la *Desktop Menu Specification*.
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

impl DesktopEntry {
    /// Catégorie principale : `Settings` l'emporte (les réglages se classent à part, même s'ils déclarent
    /// aussi `System`) ; sinon la première catégorie principale listée ; sinon [`MainCategory::Other`].
    pub fn main_category(&self) -> MainCategory {
        if self.categories.iter().any(|c| c == "Settings") {
            return MainCategory::Settings;
        }
        self.categories.iter().find_map(|c| MainCategory::from_tag(c)).unwrap_or(MainCategory::Other)
    }
}

// ───────────────────────── ligne de commande ─────────────────────────

/// Découpe une clé `Exec` : guillemets doubles et échappements `\"`, `` \` ``, `\$`, `\\`.
pub fn split_exec(s: &str) -> Vec<String> {
    let (mut args, mut cur, mut in_quotes, mut started) = (Vec::new(), String::new(), false, false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            '\\' if in_quotes && matches!(it.peek(), Some('"' | '`' | '$' | '\\')) => cur.push(it.next().unwrap_or('\\')),
            c if c.is_whitespace() && !in_quotes => {
                if started {
                    args.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(cur);
    }
    args
}

fn path_to_uri(p: &Path) -> String {
    let mut out = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Applique les codes de champ (`%f %F %u %U %i %c %k %%`) et renvoie argv.
pub fn expand_exec(exec: &str, entry: &DesktopEntry, files: &[PathBuf]) -> Vec<String> {
    let mut argv = Vec::new();
    for tok in split_exec(exec) {
        match tok.as_str() {
            "%F" => argv.extend(files.iter().map(|f| f.to_string_lossy().into_owned())),
            "%U" => argv.extend(files.iter().map(|f| path_to_uri(f))),
            "%i" => {
                if let Some(icon) = &entry.icon {
                    argv.extend(["--icon".to_owned(), icon.clone()]);
                }
            }
            _ => {
                let mut out = String::new();
                let mut it = tok.chars();
                while let Some(c) = it.next() {
                    if c != '%' {
                        out.push(c);
                        continue;
                    }
                    match it.next() {
                        Some('f') => out.push_str(&files.first().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
                        Some('u') => out.push_str(&files.first().map(|f| path_to_uri(f)).unwrap_or_default()),
                        Some('c') => out.push_str(&entry.name),
                        Some('k') => out.push_str(&entry.path.to_string_lossy()),
                        Some('%') => out.push('%'),
                        _ => {} // codes obsolètes ou inconnus : supprimés
                    }
                }
                if !out.is_empty() || !tok.contains('%') {
                    argv.push(out);
                }
            }
        }
    }
    argv
}

fn basename(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// Programme « principal » de `Exec`, en ignorant `env VAR=x` et en suivant `flatpak run <id>`.
fn exec_key(exec: &str) -> Option<String> {
    let toks = split_exec(exec);
    let mut it = toks.iter().map(String::as_str).skip_while(|t| *t == "env" || (t.contains('=') && !t.starts_with('/')));
    let prog = it.next()?;
    let key = if basename(prog) == "flatpak" {
        it.skip_while(|t| *t != "run").skip(1).find(|t| !t.starts_with('-')).map(str::to_owned)?
    } else {
        basename(prog).to_owned()
    };
    Some(key.to_lowercase())
}

const INTERPRETERS: &[&str] = &["python", "python3", "node", "nodejs", "electron", "java", "sh", "bash", "env", "perl", "ruby", "wine", "wine64"];

/// Noms plausibles de l'application d'après `/proc/<pid>/cmdline` (déjà découpé en arguments).
pub fn candidates_from_cmdline(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let Some(first) = args.first() else { return out };
    let prog = basename(first);
    let is_interp = INTERPRETERS.contains(&prog) || prog.starts_with("python3.");
    if prog == "flatpak" {
        if let Some(app) = args.iter().skip_while(|a| *a != "run").skip(1).find(|a| !a.starts_with('-')) {
            out.push(app.to_lowercase());
        }
    } else if is_interp {
        if let Some(script) = args.iter().skip(1).find(|a| !a.starts_with('-')) {
            let b = basename(script);
            out.push(b.rsplit_once('.').map_or(b, |(stem, _)| stem).to_lowercase());
        }
    } else {
        out.push(prog.to_lowercase());
    }
    out
}

fn process_candidates(pid: u32) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(raw) = fs::read(format!("/proc/{pid}/cmdline")) {
        let args: Vec<String> = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        out.extend(candidates_from_cmdline(&args));
    }
    if let Ok(exe) = fs::read_link(format!("/proc/{pid}/exe")) {
        if let Some(n) = exe.file_name() {
            out.push(n.to_string_lossy().to_lowercase());
        }
    }
    out
}

// ───────────────────────────── index ─────────────────────────────

/// Indices utiles pour associer une fenêtre à son `.desktop`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowHints<'a> {
    pub wm_class: Option<&'a str>,
    pub wm_instance: Option<&'a str>,
    pub gtk_application_id: Option<&'a str>,
    pub pid: Option<u32>,
}

#[derive(Default)]
struct Inner {
    entries: Vec<Arc<DesktopEntry>>,
    by_id: HashMap<String, usize>,
    by_wm_class: HashMap<String, usize>,
    by_exec: HashMap<String, usize>,
    by_last_component: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

pub struct DesktopIndex {
    dirs: Vec<PathBuf>,
    inner: RwLock<Inner>,
}

/// `XDG_DATA_HOME`, `XDG_DATA_DIRS`, plus les exports Flatpak/Snap, tous suffixés par `applications`.
pub fn application_dirs() -> Vec<PathBuf> {
    let home = dirs_home();
    let data_home = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut roots = vec![data_home];
    roots.extend(data_dirs.split(':').map(PathBuf::from));
    roots.extend([PathBuf::from("/var/lib/flatpak/exports/share"), home.join(".local/share/flatpak/exports/share"), PathBuf::from("/var/lib/snapd/desktop")]);
    let mut seen = HashSet::new();
    roots.into_iter().map(|r| r.join("applications")).filter(|d| seen.insert(d.clone())).collect()
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn in_path(prog: &str) -> bool {
    if prog.contains('/') {
        return Path::new(prog).exists();
    }
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).exists()))
}

fn scan(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "desktop") {
                // Règle de la spécification : sous-répertoires séparés par « - ».
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('/', "-");
                out.push((rel, p));
            }
        }
    }
    out.sort();
    out
}

impl DesktopIndex {
    /// Index des répertoires XDG standards.
    pub fn load() -> Arc<Self> {
        Arc::new(Self::from_dirs(application_dirs()))
    }

    /// Index de répertoires explicites (le premier gagne en cas de doublon d'identifiant).
    pub fn from_dirs(dirs: Vec<PathBuf>) -> Self {
        let idx = Self { dirs, inner: RwLock::default() };
        idx.reload();
        idx
    }

    /// Relit les répertoires (à appeler après une installation ou un `--reload`).
    pub fn reload(&self) {
        let locales = locale_candidates();
        let mut inner = Inner::default();
        let mut seen: HashSet<String> = HashSet::new();
        for dir in &self.dirs {
            for (id, path) in scan(dir) {
                if !seen.insert(id.clone()) {
                    continue; // masqué par un répertoire de priorité supérieure
                }
                let Ok(text) = fs::read_to_string(&path) else { continue };
                let Some(entry) = DesktopEntry::parse(&id, &path, &text, &locales) else { continue };
                if entry.try_exec.as_deref().is_some_and(|t| !in_path(t)) {
                    continue; // TryExec introuvable : l'application n'est pas réellement installée
                }
                inner.insert(entry);
            }
        }
        tracing::debug!("{} entrées .desktop indexées", inner.entries.len());
        if let Ok(mut w) = self.inner.write() {
            *w = inner;
        }
    }

    pub fn entries(&self) -> Vec<Arc<DesktopEntry>> {
        self.inner.read().map(|i| i.entries.clone()).unwrap_or_default()
    }

    /// Applications affichables (hors `NoDisplay`) groupées par catégorie principale : groupes non vides,
    /// dans l'ordre d'affichage, applications triées par nom.
    pub fn apps_by_category(&self) -> Vec<(MainCategory, Vec<Arc<DesktopEntry>>)> {
        let mut groups: std::collections::BTreeMap<MainCategory, Vec<Arc<DesktopEntry>>> = std::collections::BTreeMap::new();
        for e in self.entries().into_iter().filter(|e| !e.no_display) {
            groups.entry(e.main_category()).or_default().push(e);
        }
        for apps in groups.values_mut() {
            apps.sort_by_key(|e| e.name.to_lowercase());
        }
        groups.into_iter().collect()
    }

    /// Par identifiant (`firefox.desktop`, `firefox`) ou chemin absolu d'un fichier `.desktop`.
    pub fn get(&self, id: &str) -> Option<Arc<DesktopEntry>> {
        if id.starts_with('/') {
            let text = fs::read_to_string(id).ok()?;
            return DesktopEntry::parse(basename(id), Path::new(id), &text, &locale_candidates()).map(Arc::new);
        }
        let inner = self.inner.read().ok()?;
        inner.by_id.get(&id.to_lowercase()).map(|&i| Arc::clone(&inner.entries[i]))
    }

    /// Associe une fenêtre à son application. Ordre : `_GTK_APPLICATION_ID`, `StartupWMClass`,
    /// identifiant == `WM_CLASS`, dernier composant d'un identifiant DNS inversé, `/proc/<pid>`, `Name`.
    pub fn resolve(&self, h: &WindowHints<'_>) -> Option<Arc<DesktopEntry>> {
        let inner = self.inner.read().ok()?;
        let pick = |map: &HashMap<String, usize>, key: &str| map.get(&key.to_lowercase()).map(|&i| Arc::clone(&inner.entries[i]));
        let classes = [h.wm_class, h.wm_instance].into_iter().flatten().filter(|c| !c.is_empty());

        if let Some(found) = h.gtk_application_id.and_then(|g| pick(&inner.by_id, g)) {
            return Some(found);
        }
        for c in classes.clone() {
            if let Some(found) = pick(&inner.by_wm_class, c) {
                return Some(found);
            }
        }
        for c in classes.clone() {
            if let Some(found) = pick(&inner.by_id, c).or_else(|| pick(&inner.by_last_component, c)) {
                return Some(found);
            }
        }
        if let Some(pid) = h.pid {
            for cand in process_candidates(pid) {
                if let Some(found) = pick(&inner.by_id, &cand).or_else(|| pick(&inner.by_exec, &cand)) {
                    return Some(found);
                }
            }
        }
        classes.into_iter().find_map(|c| pick(&inner.by_name, c))
    }
        /// Détecte les applications installées (`!no_display`) tournant actuellement pour l'utilisateur courant.
    pub fn running_background_apps(&self, visible_pids: &HashSet<u32>) -> Vec<String> {
        let Ok(inner) = self.inner.read() else { return Vec::new() };
        let my_uid = std::fs::metadata("/proc/self").map(|m| {
            use std::os::unix::fs::MetadataExt;
            m.uid()
        }).unwrap_or(u32::MAX);

        let Ok(rd) = fs::read_dir("/proc") else { return Vec::new() };
        let mut found = HashSet::new();
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(pid_str) = name.to_str() else { continue };
            let Ok(pid) = pid_str.parse::<u32>() else { continue };
            if pid == std::process::id() || visible_pids.contains(&pid) {
                continue;
            }

            if let Ok(meta) = entry.metadata() {
                use std::os::unix::fs::MetadataExt;
                if meta.uid() != my_uid {
                    continue;
                }
            }
            for cand in process_candidates(pid) {
                let idx = inner.by_id.get(&cand).or_else(|| inner.by_exec.get(&cand));
                if let Some(&i) = idx {
                    let app = &inner.entries[i];
                    if !app.no_display {
                        let low = app.id.to_ascii_lowercase();
                        if !low.starts_with("dockcraft")
                            && !low.starts_with("xdg-desktop-portal")
                            && !low.contains("portal-")
                            && !low.contains("cinnamon")
                            && !low.contains("nemo-desktop")
                        {
                            found.insert(app.id.clone());
                        }
                    }
                }
            }
        }
        let mut out: Vec<String> = found.into_iter().collect();
        out.sort();
        out
    }

}

impl Inner {
    fn insert(&mut self, e: DesktopEntry) {
        let i = self.entries.len();
        let id_lc = e.id.to_lowercase();
        let stem = id_lc.trim_end_matches(".desktop").to_owned();
        self.by_id.entry(id_lc).or_insert(i);
        self.by_id.entry(stem.clone()).or_insert(i);
        if let Some((_, last)) = stem.rsplit_once('.') {
            self.by_last_component.entry(last.to_owned()).or_insert(i);
        }
        if let Some(c) = &e.startup_wm_class {
            self.by_wm_class.entry(c.to_lowercase()).or_insert(i);
        }
        if let Some(k) = exec_key(&e.exec) {
            match self.by_exec.entry(k) {
                std::collections::hash_map::Entry::Vacant(v) => { v.insert(i); }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if self.entries[*o.get()].no_display && !e.no_display {
                        o.insert(i);
                    }
                }
            }
        }


        self.by_name.entry(e.name.to_lowercase()).or_insert(i);
        self.entries.push(Arc::new(e));
    }
}

impl AppCatalog for DesktopIndex {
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

    const FIREFOX: &str = "[Desktop Entry]\nType=Application\nName=Firefox Web Browser\nName[fr]=Navigateur Web Firefox\nExec=firefox %u\nIcon=firefox\nStartupWMClass=firefox\nActions=new-window;private-window;\nMimeType=text/html;x-scheme-handler/http;\n\n[Desktop Action new-window]\nName=Open a New Window\nName[fr]=Nouvelle fenêtre\nExec=firefox --new-window %u\n\n[Desktop Action private-window]\nName=New Private Window\nExec=firefox --private-window %u\n";
    const TERM: &str = "[Desktop Entry]\nType=Application\nName=Terminal\nExec=gnome-terminal\nIcon=utilities-terminal\n";
    const HIDDEN: &str = "[Desktop Entry]\nType=Application\nName=Masquée\nExec=x\nHidden=true\n";

    fn index(files: &[(&str, &str)]) -> (DesktopIndex, PathBuf) {
        let dir = std::env::temp_dir().join(format!("dockcraft-de-{}-{}", std::process::id(), files.len()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        for (name, text) in files {
            fs::write(dir.join(name), text).unwrap();
        }
        (DesktopIndex::from_dirs(vec![dir.clone()]), dir)
    }

    #[test]
    fn parses_localised_name_and_desktop_actions() {
        let e = DesktopEntry::parse("firefox.desktop", Path::new("/x/firefox.desktop"), FIREFOX, &["fr_FR".into(), "fr".into()]).unwrap();
        assert_eq!(e.name, "Navigateur Web Firefox");
        assert_eq!(e.actions.len(), 2);
        assert_eq!(e.actions[0].name, "Nouvelle fenêtre");
        assert_eq!(e.actions[1].name, "New Private Window");
        assert_eq!(e.mime_types, ["text/html", "x-scheme-handler/http"]);
        assert!(DesktopEntry::parse("h.desktop", Path::new("h"), HIDDEN, &[]).is_none());
    }

    #[test]
    fn exec_field_codes() {
        let e = DesktopEntry { name: "Firefox".into(), icon: Some("firefox".into()), path: "/a.desktop".into(), ..Default::default() };
        let files = [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/c.txt")];
        assert_eq!(expand_exec("firefox %u", &e, &files[..1]), ["firefox", "file:///tmp/a%20b.txt"]);
        assert_eq!(expand_exec("viewer %F", &e, &files), ["viewer", "/tmp/a b.txt", "/tmp/c.txt"]);
        assert_eq!(expand_exec("app %f --x %%", &e, &[]), ["app", "--x", "%"]);
        assert_eq!(expand_exec("app %i %c", &e, &[]), ["app", "--icon", "firefox", "Firefox"]);
        assert_eq!(split_exec(r#"sh -c "echo \"hi\" there" x"#), ["sh", "-c", r#"echo "hi" there"#, "x"]);
    }

    #[test]
    fn exec_key_skips_env_and_follows_flatpak() {
        assert_eq!(exec_key("env GDK_BACKEND=x11 /usr/bin/Code %F").as_deref(), Some("code"));
        assert_eq!(exec_key("flatpak run --branch=stable org.mozilla.firefox @@u %u @@").as_deref(), Some("org.mozilla.firefox"));
    }

    #[test]
    fn cmdline_candidates() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(candidates_from_cmdline(&v(&["/usr/lib/firefox/firefox", "-new"])), ["firefox"]);
        assert_eq!(candidates_from_cmdline(&v(&["/usr/bin/python3", "-u", "/usr/bin/meld.py"])), ["meld"]);
        assert_eq!(candidates_from_cmdline(&v(&["/usr/bin/flatpak", "run", "org.gimp.GIMP"])), ["org.gimp.gimp"]);
    }

    #[test]
    fn resolves_windows_with_each_strategy() {
        let (idx, dir) = index(&[("firefox.desktop", FIREFOX), ("org.gnome.Terminal.desktop", TERM), ("old.desktop", HIDDEN)]);
        let by = |h: WindowHints| idx.resolve(&h).map(|e| e.id.clone());
        assert_eq!(by(WindowHints { gtk_application_id: Some("org.gnome.Terminal"), ..Default::default() }).as_deref(), Some("org.gnome.Terminal.desktop"));
        assert_eq!(by(WindowHints { wm_class: Some("Firefox"), wm_instance: Some("Navigator"), ..Default::default() }).as_deref(), Some("firefox.desktop"));
        // Dernier composant d'un identifiant DNS inversé : WM_CLASS « Terminal » → org.gnome.Terminal.
        assert_eq!(by(WindowHints { wm_class: Some("Terminal"), ..Default::default() }).as_deref(), Some("org.gnome.Terminal.desktop"));
        assert_eq!(by(WindowHints { wm_class: Some("inconnu"), ..Default::default() }), None);
        assert!(idx.is_installed("firefox") && !idx.is_installed("old.desktop"));
        assert_eq!(idx.label("firefox.desktop").as_deref().map(|s| !s.is_empty()), Some(true));
        let _ = fs::remove_dir_all(dir);
    }

    fn entry(categories: &str) -> DesktopEntry {
        let text = format!("[Desktop Entry]\nType=Application\nName=X\nExec=x\nCategories={categories}\n");
        DesktopEntry::parse("x.desktop", Path::new("x.desktop"), &text, &[]).unwrap()
    }

    #[test]
    fn main_category_follows_the_menu_specification() {
        assert_eq!(entry("Network;WebBrowser;").main_category(), MainCategory::Internet);
        assert_eq!(entry("GTK;Utility;TextEditor;").main_category(), MainCategory::Utilities, "tags non principaux ignorés");
        assert_eq!(entry("AudioVideo;Player;Video;").main_category(), MainCategory::Multimedia);
        assert_eq!(entry("System;Settings;").main_category(), MainCategory::Settings, "Settings l'emporte sur System");
        assert_eq!(entry("Development;IDE;Utility;").main_category(), MainCategory::Development, "première catégorie principale listée");
        assert_eq!(entry("Qt;KDE;").main_category(), MainCategory::Other);
        assert_eq!(entry("").main_category(), MainCategory::Other);
    }

    #[test]
    fn apps_are_grouped_sorted_and_nodisplay_is_hidden() {
        let mk = |name: &str, cats: &str, extra: &str| format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\nCategories={cats}\n{extra}");
        let (idx, dir) = index(&[
            ("b.desktop", &mk("Zèbre", "Graphics;", "")),
            ("a.desktop", &mk("alpha", "Graphics;", "")),
            ("c.desktop", &mk("Navigateur", "Network;", "")),
            ("d.desktop", &mk("Caché", "Network;", "NoDisplay=true\n")),
            ("e.desktop", &mk("Sans catégorie", "", "")),
        ]);
        let groups = idx.apps_by_category();
        let summary: Vec<(&str, Vec<&str>)> = groups.iter().map(|(c, apps)| (c.label(), apps.iter().map(|a| a.name.as_str()).collect())).collect();
        assert_eq!(summary, [("Internet", vec!["Navigateur"]), ("Graphisme", vec!["alpha", "Zèbre"]), ("Autres", vec!["Sans catégorie"])]);
        let _ = fs::remove_dir_all(dir);
    }
}
