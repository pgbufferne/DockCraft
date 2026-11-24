# DockCraft

Dock de bureau inspiré de macOS, écrit en **Rust pur** — zéro Electron, zéro WebView.
Rendu `egui` + `wgpu` (ou `glow`), configuration TOML, pilotage par CLI et JSON-RPC 2.0
sur socket Unix.

**V1 : Linux X11 (Xorg, Cinnamon/Muffin).** Wayland et Windows sont des stubs documentés
(phases 2 et 3).

## Points forts

- **Sûreté** : `[workspace.lints.rust] unsafe_code = "forbid"` sur toutes les crates, sans exception.
- **Pas de Chromium** : uniquement `egui`/`eframe`/`wgpu`. Fenêtre transparente, sans décoration,
  typée `_NET_WM_WINDOW_TYPE_DOCK` côté X11.
- **Pilotable** : chaque opération (`--pin`, `--badge`, `--bounce`, …) est exposée en JSON-RPC 2.0
  sur un socket Unix local (`0600`).
- **Fidèle à macOS** : magnification gaussienne par déformation continue de l'axe. La bande reste
  centrée, le pic est toujours sous le curseur, sans saut aux extrémités.
- **Vrai dock EWMH** : type `DOCK`, `STICKY`/`ABOVE`, tous bureaux, struts `_NET_WM_STRUT_PARTIAL`
  + `_NET_WM_STRUT`, région d'entrée SHAPE.
- **Diagnostic** : `dockcraft --state` renvoie un JSON complet (épingles, fenêtres, pastilles,
  géométrie *mesurée* vs *demandée*, moniteurs RandR, PPP effectif).

## Prérequis

- Rust ≥ 1.95 (imposé par `eframe` 0.37 ; édition 2024).
- Un pilote Vulkan ou OpenGL (Mesa suffit).
- Session X11 (`DISPLAY` défini) en V1.

## Construire et lancer

```bash
cargo build --release                          # binaire : target/release/dockcraft
cp config/config.example.toml ~/.config/dockcraft/config.toml
./target/release/dockcraft                     # lance le Dock
```

Le serveur est **unique par utilisateur** : une seconde instance est refusée avec `AddrInUse`.
Le socket vit sur `$XDG_RUNTIME_DIR/dockcraft.sock`, ou `/tmp/dockcraft-<uid>.sock` en repli.

## CLI

Sans option, `dockcraft` démarre le Dock lui-même. Avec option, il envoie **une** commande
JSON-RPC à l'instance en cours et imprime la réponse JSON.

| Option | Effet |
|---|---|
| *(aucune)* | Lance le Dock |
| `--pin APP` | Épingle (`firefox` ou `firefox.desktop`) |
| `--unpin APP` | Retire une épinglée |
| `--badge APP N` | Pastille de notification ; `N = 0` la retire |
| `--bounce APP` | Fait rebondir l'icône |
| `--reload` | Relit `config.toml` |
| `--state` | État JSON (épingles, fenêtres, pastilles, `display`) |
| `--quit` | Ferme l'instance en cours |
| `--config FICHIER` | Chemin de `config.toml` (défaut : `~/.config/dockcraft/config.toml`) |

Une seule commande à la fois : passer `--pin` et `--badge` ensembles est une erreur d'usage.

## Configuration

`~/.config/dockcraft/config.toml`, toutes sections optionnelles (`#[serde(default)]`) ; un fichier
partiel ou absent est valide. Les valeurs hors bornes sont **rognées** plutôt que refusées
(`Config::sanitize`). Écriture atomique (`.toml.tmp` + rename).

| Section | Clés (défaut) |
|---|---|
| *(racine)* | `pinned = ["nemo.desktop", "firefox.desktop", "org.gnome.Terminal.desktop"]` |
| `[dock]` | `position = "bottom"` (`bottom`/`left`/`right`), `icon_size = 48`, `spacing = 6`, `margin = 6`, `padding = 8`, `autohide = false`, `monitor = ""` (nom RandR exact ou indice, vide = principal), `launcher_command = ""` (vide = lanceur intégré ; sinon `split_exec` appliqué) |
| `[magnification]` | `enabled = true`, `factor = 1.9` (≤ 4), `sigma_icons = 1.5` |
| `[running]` | `mode = "recent"` (`recent`/`all`), `recent_count = 3` |
| `[appearance]` | `theme = "system"` (`system`/`light`/`dark`), `corner_radius = 18`, `shelf_opacity = 0.55`, `show_labels = true` |
| `[render]` | `backend = "wgpu"` (`wgpu`/`glow`) |
| `[[stacks]]` | `path = "~/Downloads"`, `label`, `display = "fan"` (`fan`/`grid`/`list`) |

Bornes appliquées : `icon_size ∈ [16, 160]`, `spacing ∈ [0, 40]`, `margin ∈ [0, 80]`,
`padding ∈ [0, 40]`, `factor ∈ [1, 4]`, `sigma_icons ∈ [0.5, 6]`, `shelf_opacity ∈ [0, 1]`,
`corner_radius ∈ [0, 60]`.

`--pin`/`--unpin` persistent immédiatement la liste `pinned` dans `config.toml`.

## IPC — JSON-RPC 2.0

Un message JSON par ligne sur socket Unix (`0600`). Aucune authentification : la sécurité repose
sur les permissions du socket et de `$XDG_RUNTIME_DIR`.

Méthodes : `dock.pin`, `dock.unpin`, `dock.badge`, `dock.bounce`, `dock.reload`, `dock.state`,
`dock.quit`. Les identifiants d'application sont normalisés (`firefox` → `firefox.desktop`).

```bash
echo '{"jsonrpc":"2.0","id":1,"method":"dock.badge","params":{"app":"firefox","count":3}}' \
  | socat - UNIX-CONNECT:$XDG_RUNTIME_DIR/dockcraft.sock
```

Codes d'erreur : `-32700` (JSON invalide), `-32601` (méthode inconnue), `-32602` (paramètre
manquant ou application introuvable), `-32603` (erreur interne).

## Architecture

```
dockcraft/
├── Cargo.toml                       # workspace, versions exactes (=x.y.z), unsafe interdit
├── config/config.example.toml
└── crates/
    ├── dockcraft-core/              # sans dépendance système ni UI
    │   └── src/
    │       config.rs                # Config TOML, DockPosition, sanitize, expand_tilde
    │       geometry.rs              # PxRect (pixels physiques)
    │       ipc.rs                   # Command, dispatch JSON-RPC, transport Unix
    │       magnify.rs               # Magnification gaussienne (déformation d'axe)
    │       model.rs                 # DockModel, DockLayout, DockItem, regroupement
    ├── dockcraft-platform/          # features : x11 (défaut), wayland
    │   ├── src/
    │   │   backend.rs               # trait DesktopBackend, StrutReservation, IconImage
    │   │   desktop_entry.rs         # parseur .desktop, index XDG, résolution fenêtre→app
    │   │   icons.rs                 # thème Freedesktop (resvg / image)
    │   │   launch.rs                # spawn détaché (process_group(0), E/S null)
    │   │   x11/{mod,atoms,ewmh,windows,events}.rs   # V1 : complet (x11rb)
    │   │   wayland.rs               # phase 2 : stub documenté
    │   │   win32.rs                 # phase 3 : stub documenté
    │   └── tests/x11_smoke.rs
    ├── dockcraft-ui/                # eframe/egui, features : wgpu (défaut), glow
    │   └── src/
    │       app.rs                   # DockApp, métriques, géométrie, IPC handler, peinture
    │       icons.rs                 # IconLoader asynchrone (thread + textures egui)
    │       launcher.rs              # lanceur intégré (viewport secondaire)
    │       render.rs                # palette verre, bounce, Frame (axe principal)
    └── dockcraft/                   # binaire + CLI (clap)
        └── src/main.rs
```

### Détail des modules

- **`dockcraft-core::magnify`** — le cœur mathématique. Facteur local
  `s(t) = 1 + A·exp(−t²/2σ²)`. On ne grossit pas chaque icône : on **déforme l'axe** par la
  primitive `G(τ) = τ + A·σ·√(π/2)·erf(τ/σ√2)`, ce qui garantit l'absence de chevauchement, le
  pic sous le curseur et le centrage invariant de la bande. Le point de pic `p` est la racine
  unique de `f(p) = p − u − (h/2)[erf((L−p)/s) − erf(p/s)]`, trouvée par bissection (48 itérations,
  fonction strictement croissante). `erf` par Abramowitz & Stegun 7.1.26 (erreur absolue < 1,5·10⁻⁷).
- **`dockcraft-core::model`** — trois zones (`zone1` = lanceur + épinglées, `zone2` = actives non
  épinglées, `zone3` = piles + minimisées + corbeille), séparateurs entre zones non vides,
  regroupement des fenêtres par `app_id` (`wm_class` en repli, `win:<id>` en dernier recours),
  ordre `recent` maintenu à chaque changement de fenêtre active.
- **`dockcraft-platform::desktop_entry`** — parseur `.desktop` : localisation `Name[fr_FR]` →
  `Name[fr]` → `Name`, actions (`Desktop Action …`), codes `%f %F %u %U %i %c %k %%`, découpage
  `Exec` avec guillemets et échappements, `exec_key` qui suit `flatpak run <id>` et ignore
  `env VAR=x`. Résolution fenêtre → application dans cet ordre : `_GTK_APPLICATION_ID`,
  `StartupWMClass`, `WM_CLASS` (classe puis instance), identifiant `.desktop` puis dernier
  composant d'un identifiant DNS inversé, `/proc/<pid>/cmdline` (`flatpak`, interpréteurs
  reconnus), `Name`. Les entrées `TryExec` introuvables sont ignorées.
- **`dockcraft-platform::x11`** — quatre sous-modules : `atoms` (requêtes groupées via
  `x11rb::atom_manager!`), `ewmh` (propriétés DOCK + envoi `_NET_WM_STATE` par paires +
  `_NET_WM_DESKTOP` à la racine, `SUBSTRUCTURE_REDIRECT|SUBSTRUCTURE_NOTIFY`), `windows` (lecture
  *pipeline* des propriétés, `_NET_WM_ICON` en choisissant la plus petite taille ≥ demandée),
  `events` (thread dédié, `PropertyNotify` sur la racine et les clients, coalescence 25 ms,
  comparaison à l'instantané précédent pour éviter les wake-ups inutiles,
  `RandrScreenChangeNotify` → `ScreenChanged`).
- **`dockcraft-ui::app`** — `DockApp` implémente `eframe::App` avec séparation `logic()` / `ui()` /
  `clear_color()`. La **géométrie** est mesurée (`translate_coordinates` + `get_geometry`) après
  chaque placement car le WM peut décaler la fenêtre ; le dessin se centre sur la position
  **réelle**. La région cliquable (SHAPE input) n'est réémise que lorsqu'elle change. `Frame`
  abstrait l'axe principal pour les trois positions.
- **`dockcraft-ui::icons`** — un thread dédié résout le thème (`gsettings`, hors thread UI) et
  rastérise ; les textures egui sont créées dans `poll()`. Taille arrondie à un multiple de 16
  pour limiter les re-générations. Icône manquante : marquée `failed`, repli par lettre initiale.
- **`dockcraft-ui::launcher`** — `ViewportId` secondaire (`show_viewport_immediate`) : recherche
  multi-mots, grille 6 colonnes, flèches + Entrée, Échap, fermeture sur perte de focus après
  400 ms de grâce. Le bouton « Applications » bascule ouvert/fermé si `launcher_command` est vide ;
  sinon il exécute `launcher_command` via `split_exec`.

### Features cargo

- `dockcraft-platform` : `x11` (défaut) → `x11rb` ; `wayland` → `smithay-client-toolkit`.
- `dockcraft-ui` : `wgpu` (défaut) ; `glow`. Le choix effectif se fait à l'exécution via
  `[render] backend`, mais seules les features compilées sont disponibles
  (`Renderer::default()` en dernier recours).

## Tests

```bash
xvfb-run -a -s "-screen 0 1280x800x24" cargo test --workspace
```

`tests/x11_smoke.rs` joue le rôle d'un gestionnaire de fenêtres minimal et vérifie les messages
EWMH réellement émis (`_NET_WM_STATE`, `_NET_WM_STRUT_PARTIAL`, `WM_CHANGE_STATE`,
`_NET_CLOSE_WINDOW`, `_NET_ACTIVE_WINDOW`).

Couverture unitaire notable :

- `magnify.rs` — erreur `erf`, layout d'identité (sans curseur / intensité nulle), pic sous le
  curseur à toute position (y compris extrémités), centrage invariant, continuité et monotonie
  des spans, croissance conforme à `max_growth`, `hit_test`.
- `config.rs` — aller-retour TOML, fichier partiel, `sanitize`.
- `ipc.rs` — aller-retour JSON-RPC, normalisation d'identifiants, codes d'erreur, socket Unix
  bout-en-bout (deux instances → `AddrInUse`).
- `desktop_entry.rs` — localisation, actions, codes `%`, `exec_key` avec `flatpak`, candidats
  `/proc/<pid>/cmdline`, cinq stratégies de résolution.
- `backend.rs` — struts mesurés depuis le bord de l'**écran virtuel** (et non du moniteur),
  prémultiplication ARGB.
- `model.rs` — découpage en zones, ordre `recent`, `pin` / `unpin` / `move_pinned`, `next_window`
  avec rotation.

## État

| Fonction | État |
|---|---|
| Fenêtre dock EWMH (type, sticky, above, tous bureaux, struts, SHAPE input) | implémenté (`x11/ewmh.rs`), testé Xvfb |
| Suivi des fenêtres (`_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, `PropertyNotify`) | implémenté (`x11/windows.rs`, `x11/events.rs`), testé Xvfb |
| `.desktop` : `_GTK_APPLICATION_ID`, `StartupWMClass`, `WM_CLASS`, `/proc/<pid>/cmdline` | implémenté, tests unitaires |
| Icônes : thème Freedesktop (SVG `resvg`, PNG `image`), repli `_NET_WM_ICON` | implémenté |
| Activer / minimiser / fermer | implémenté (`_NET_ACTIVE_WINDOW`, `WM_CHANGE_STATE`, `_NET_CLOSE_WINDOW`) |
| Magnification gaussienne (déformation d'axe, centrage invariant) | implémenté, tests |
| 3 zones + séparateurs, points, pastilles, rebond, étiquette, drop de fichier | implémenté |
| Lanceur intégré (recherche, grille, flèches, Entrée, Échap) | implémenté |
| Centrage sur la position **mesurée** + diagnostic `--state` (`display`) | implémenté |
| IPC JSON-RPC 2.0 sur socket Unix | implémenté, test bout-en-bout |
| **Non fait (V1.1)** : glisser-déposer pour réordonner, rendu des piles (éventail / grille / liste), menus contextuels, auto-hide, thème Cinnamon réel | — |
| Wayland | stub (`wayland.rs`), `BackendError::Unsupported` sur chaque opération |
| Windows | stub (`win32.rs`), idem |
| Non testé sur matériel réel : Cinnamon/Muffin, HiDPI, multi-écrans, positions Left/Right | — |

## Défauts connus

1. **`exec_key("/usr/bin/env firefox")` → `"env"`** — `skip_while` filtre `"env"` par égalité
   exacte ; `"/usr/bin/env"` n'est pas sauté. Utiliser `basename(t) == "env"`.
2. **`candidates_from_cmdline(["env", "FOO=bar", "firefox"])` → `"foo=bar"`** — la branche
   `is_interp` prend le premier argument non-option comme script. Sauter les tokens contenant `=`.
3. **Struts non réémis après reassertion** — `apply_geometry` appelle `reserve_space` une fois ;
   `poll_geometry` peut re-placer la fenêtre jusqu'à 3 fois, mais la zone de travail du WM reste
   calée sur la position *demandée*. Réémettre le strut quand `win_geom` change.

## Notes de conception

- **Aucun `unsafe`** : la règle du workspace s'applique à toutes les crates. X11 via `x11rb`,
  rendu via `wgpu`/`glow`, lancement de processus via `Command::process_group(0)` + E/S détachées
  (pas de zombie).
- **Double rôle de la fenêtre native** : egui crée la fenêtre via winit, mais l'`X11Backend` la
  configure comme dock via `raw-window-handle` au premier `logic()`.
  `with_window_type(X11WindowType::Dock)` côté viewport est une ceinture, les propriétés EWMH
  explicites sont les bretelles.
- **Rebond** : paraboles amorties `4·φ·(1−φ)·h·(1−t/D)` sur 3 s, arrêt anticipé dès que
  l'application acquiert une fenêtre (lancement) ; `--bounce` ne s'arrête qu'à la fin.
- **Langue** : code, commentaires, logs et interface en français ; identifiants de l'API publique
  (`Command`, `DesktopBackend`, `StrutReservation`…) en anglais.

## Feuille de route

- **V1.1** — corriger les trois défauts ci-dessus ; retirer du code le sous-ensemble MCP greffé
  sur le même socket (inutile pour un dock ; seule la CLI a besoin de JSON-RPC) ; glisser-déposer
  pour réordonner ; rendu des piles ; menus contextuels ; auto-hide.
- **Phase 2 — Wayland** : `zwlr_layer_shell_v1` (`exclusive_zone` pour remplacer les struts),
  `zwlr_foreign_toplevel_management_v1` (ou `ext_foreign_toplevel_list_v1` + `zcosmic_toplevel_*`)
  pour la liste et le focus. Réutilise `desktop_entry.rs`, `icons.rs`, `launch.rs` tels quels.
  Point d'entrée dans `dockcraft-ui` : ajouter un bras `RawWindowHandle::Wayland` dans
  `bind_native_window` (actuellement seul X11 est reconnu) et court-circuiter `poll_geometry`
  (le compositeur seul place la surface). Test : `weston --backend=headless` ou `cage -d` en CI.
- **Phase 3 — Windows 10/11** : AppBar (`SHAppBarMessage`) pour remplacer les struts,
  `SetWinEventHook` + `EnumWindows` pour la liste, `SetForegroundWindow`/`ShowWindow`/`WM_CLOSE`
  pour les actions. Remplacements nécessaires dans `dockcraft-platform` : `.lnk` + index du menu
  Démarrer à la place de `desktop_entry.rs`, `SHGetFileInfo` à la place de `icons.rs`,
  `ShellExecuteExW` à la place de `launch.rs`. Point d'entrée dans `dockcraft-ui` : bras
  `RawWindowHandle::Win32` dans `bind_native_window`, et abstraction de `DesktopIndex` derrière
  le trait `AppCatalog` (aujourd'hui `DockApp` référence le type concret).