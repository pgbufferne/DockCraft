# DockCraft

DockCraft is a lightweight, high-performance, and customizable macOS-style dock for **Linux (X11, Wayland experimental)** and **Windows 10/11**. Built in pure Rust with `eframe` / `egui` (OpenGL rendering, with `wgpu` as a fallback), it provides a native-feeling experience with Gaussian magnification, intelligent hiding, interactive folder stacks, systray background tracking, and a unified cross-platform architecture.

## Key Features

- **3-Zone macOS Architecture**: Pinned applications (Zone 1), active & recently closed applications (Zone 2), and minimized windows, folder stacks & Trash (Zone 3) with adaptive window grouping.
- **4 Screen Edges**: Place the dock on the **Top**, **Bottom**, **Left**, or **Right** edge of any monitor (`always_visible`, `auto_hide`, or `intelligent_dodge`).
- **Interactive Folder Stacks**: Drag and drop folders onto the dock and browse them in **Fan**, **Grid**, or **List** mode.
- **Small footprint**: under 50 MB of RAM on X11 and under 70 MB on Windows (measured by the author), and no redraw while nothing changes.
- **Window Hover Preview (3 Modes)**: Classic macOS label (`off`), clickable window list with close buttons (`list`), or live window thumbnails (`thumbnails`).
- **Background / Systray Tracking**: Keeps active indicator dots for applications minimized to the notification area (Discord, Steam, Spotify, Teams, etc.) and restores them on click. This relies on best-effort heuristics and may not detect every application.
- **Customizable Active-Icon Click**: Choose between classic macOS behavior (`none`), minimizing the active window (`minimize_active`), or minimizing all windows of the app (`minimize_all`).
- **Native Autostart & Built-in App Launcher**: One-click login startup (XDG autostart on Linux, Registry on Windows) and fast categorized application launcher.
- **Remote Control (CLI & MCP)**: Built-in JSON-RPC 2.0 server (Unix socket on Linux, named pipe on Windows) for scripting and AI agent integration.

## Platform Support

| Platform | Status |
| --- | --- |
| Linux, X11 session | Supported |
| Windows 10 / 11 | Supported |
| Linux, Wayland (wlroots-like) | Experimental, opt-in build (`--features wayland`). Needs `zwlr_layer_shell_v1` and `zwlr_foreign_toplevel_management_v1` (Sway, Hyprland, labwc, river, Wayfire…); otherwise DockCraft tries the GNOME bridge, then X11 / XWayland. See *Wayland* below. |
| Linux, GNOME on Wayland | Experimental. Window list through the `dockcraft-bridge` GNOME Shell extension, dock window placed through XWayland. See *GNOME* below. |

## Project Architecture

DockCraft is organized into a modular Cargo workspace:

```mermaid
graph TD
    A[dockcraft] -->|Entrypoint & CLI| B[dockcraft-ui]
    B -->|Render & Interaction| C[dockcraft-platform]
    B -->|IPC / Protocol| D[dockcraft-core]
    C -->|Platform Abstraction| D
    C -->|Win32 API| E[Windows]
    C -->|X11 / Wayland / GNOME| F[Linux]
```

### Repository Structure

```text
dockcraft/
├── Cargo.toml
├── LICENSE                   # GNU General Public License v3.0
├── README.md
├── config/                   # config.example.toml (documented defaults)
├── assets/                   # Icons and logo
├── docs/                     # Architecture, development, packaging and user guides
├── locales/                  # Translations (en and fr are embedded in the binary)
├── Gnome/                    # GNOME Shell extension "DockCraft Bridge"
├── site/                     # Project web page
└── crates/
    ├── dockcraft/            # Main binary, CLI flags & panic handler
    ├── dockcraft-core/       # Shared data models, config, i18n & JSON-RPC / MCP
    ├── dockcraft-platform/   # OS abstraction & backends (Win32, X11, Wayland, GNOME)
    ├── dockcraft-layer-host/ # Wayland layer-shell surface + egui/wgpu renderer (feature `wayland`)
    └── dockcraft-ui/         # egui interface, magnification, menus, stacks & previews
```

## Usage

### Download

Each [release](https://github.com/pgbufferne/DockCraft/releases/latest) provides installers: `.msi` and `.zip` for Windows, `.deb` and `.rpm` for Linux, and a portable `.tar.gz`. `SHA256SUMS.txt` lists the SHA-256 checksum of every file (`sha256sum -c SHA256SUMS.txt --ignore-missing`).

```bash
sudo apt install ./dockcraft_*_amd64.deb     # Debian, Ubuntu, Mint
sudo dnf install ./dockcraft-*.rpm           # Fedora (openSUSE: sudo zypper install ./dockcraft-*.rpm)
```

The Windows installer is not code-signed, so Windows SmartScreen may show a warning the first time: choose "More info", then "Run anyway". The Linux packages are built with `--features wayland`, so they contain the X11, GNOME and Wayland backends. Only English and French are built into the program; the German and Spanish files ship in the `.tar.gz` and `.zip` archives (see [`docs/PACKAGING.md`](docs/PACKAGING.md)).

### Build & Run

Requirements: Rust 1.95 or newer and a working OpenGL driver (Mesa is fine). On Debian/Ubuntu: `sudo apt install build-essential pkg-config libx11-dev libxcb1-dev libxkbcommon-dev libgl1-mesa-dev`.

```bash
cargo run --release
```

Only one dock runs per session: starting `dockcraft` again while it is already running exits immediately. By default the dock renders with OpenGL (`glow`); if that fails at startup it falls back to `wgpu` automatically. You can force an engine with `[render] backend` in the configuration, or for one run with `--renderer glow|wgpu` (X11 and Windows; the Wayland host ignores the option and follows `[render] backend`).

Installers (`.deb`, `.rpm`, `.msi`) and the release procedure are described in [`docs/PACKAGING.md`](docs/PACKAGING.md).

### Wayland (experimental)

```bash
cargo run --release --features wayland
```

The backend is chosen at startup: `--backend auto|x11|wayland|gnome` (or `DOCKCRAFT_BACKEND`) when given; otherwise Wayland only if the compositor advertises both `zwlr_layer_shell_v1` and `zwlr_foreign_toplevel_management_v1`; otherwise the GNOME bridge if it answers on D-Bus; otherwise X11 (this needs `DISPLAY`, i.e. XWayland). A forced backend never falls back silently.

On Wayland the dock is a `wlr-layer-shell` surface drawn by `dockcraft-layer-host` (egui + wgpu, no winit). The context menu, the built-in launcher, folder stacks, window previews and the preferences window all work there. Some features depend on the compositor: live thumbnails need `ext-image-copy-capture-v1`, and exact intelligent hiding needs the private `dockcraft_dock_v1` protocol (otherwise only a maximized or fullscreen active window hides the dock). Compositors that lack `zwlr_layer_shell_v1` or `zwlr_foreign_toplevel_management_v1` (GNOME, and KDE Plasma for the window list) do not use this backend. Packaging notes: [`docs/PACKAGING-WAYLAND.md`](docs/PACKAGING-WAYLAND.md).

### GNOME (experimental)

The `gnome` backend is built by default. It reads the window list and acts on windows through the `dockcraft-bridge@dockcraft.local` GNOME Shell extension, found in [`Gnome/`](Gnome/), and places the dock window through XWayland. Install the extension from the repository root, then log out and back in:

```bash
mkdir -p ~/.local/share/gnome-shell/extensions
cp -r Gnome ~/.local/share/gnome-shell/extensions/dockcraft-bridge@dockcraft.local
# after logging back in
gnome-extensions enable dockcraft-bridge@dockcraft.local
```

Limits: no reserved screen space (maximized windows can cover the dock), no intelligent hiding and no live thumbnails. The extension has been tested on GNOME Shell 46 only. Without it, DockCraft runs through X11 / XWayland. Protocol: [`docs/GNOME-BRIDGE.md`](docs/GNOME-BRIDGE.md).

### Configuration

DockCraft is configured via `config.toml` (hot-reloaded on save):
- **Linux**: `$XDG_CONFIG_HOME/dockcraft/config.toml` (defaults to `~/.config/dockcraft/config.toml`).
- **Windows**: `%APPDATA%\dockcraft\config.toml`.

Every option, with its default value, is documented in [`config/config.example.toml`](config/config.example.toml).

### CLI & Remote Control

- `dockcraft --state`: Inspect current dock state, open windows, background apps, and display geometry (JSON).
- `dockcraft --pin <app>` / `--unpin <app>`: Pin or unpin an application.
- `dockcraft --badge <app> <count>`: Display a notification badge counter on an icon (`0` to clear).
- `dockcraft --bounce <app>`: Trigger an attention bounce animation.
- `dockcraft --prefs [tab]`: Open settings (`appearance`, `position`, `windows`, `advanced`).
- `dockcraft --reload` / `--quit`: Hot-reload configuration or exit gracefully.
- `dockcraft --backend auto|x11|wayland|gnome`: Force the desktop backend for this run (default `auto`; also `DOCKCRAFT_BACKEND`). Windows accepts only `auto`.
- `dockcraft --config <file>`: Use another `config.toml` (when starting the dock).
- `dockcraft --renderer glow|wgpu`: Force the rendering engine for this run (X11 and Windows).

### MCP (AI agents)

The control socket also speaks the [Model Context Protocol](https://modelcontextprotocol.io) (`initialize`, `tools/list`, `tools/call`) and exposes the tools `dock_pin`, `dock_unpin`, `dock_bounce`, `dock_badge`, `dock_reload`, `dock_state` and `dock_prefs`. On Linux the socket is `$XDG_RUNTIME_DIR/dockcraft.sock`, reachable only by your user. An MCP client that expects a stdio server can be bridged with `socat`:

```json
{ "mcpServers": { "dockcraft": { "command": "socat", "args": ["STDIO", "UNIX-CONNECT:/run/user/1000/dockcraft.sock"] } } }
```

Replace `1000` with your user id. Note that `dock_state` returns the titles of your open windows: only connect agents you trust.

## License

DockCraft is free software licensed under the **GNU General Public License v3.0 (GPL-3.0-or-later)**. See [`LICENSE`](LICENSE) for details.

---

# DockCraft (Français)

DockCraft est un dock léger, performant et personnalisable inspiré de macOS pour **Linux (X11, Wayland expérimental)** et **Windows 10/11**. Développé en Rust pur avec `eframe` / `egui` (rendu OpenGL, `wgpu` en secours), il offre une expérience native avec magnification gaussienne, masquage intelligent, piles de dossiers interactives, suivi des applications en zone de notification (systray) et une architecture multiplateforme unifiée.

## Fonctionnalités principales

- **Architecture macOS en 3 zones** : Applications épinglées (Zone 1), applications actives et récemment fermées (Zone 2), fenêtres réduites, piles de dossiers et Corbeille (Zone 3) avec regroupement adaptatif avant réduction de taille.
- **4 bords d'écran** : Positionnement en **Haut**, **Bas**, **Gauche** ou **Droite** sur le moniteur de votre choix (`always_visible`, `auto_hide` ou `intelligent_dodge`).
- **Piles de dossiers interactives (Stacks)** : Glissez-déposez n'importe quel dossier sur le dock et parcourez-le en mode **Éventail**, **Grille** ou **Liste**.
- **Empreinte réduite** : moins de 50 Mo de RAM sous X11 et moins de 70 Mo sous Windows (mesures de l'auteur), et aucun redessin tant que rien ne change.
- **Aperçu des fenêtres au survol (3 modes)** : Étiquette macOS classique (`off`), liste interactive avec bouton de fermeture (`list`) ou miniatures visuelles en direct (`thumbnails`).
- **Suivi des applications en arrière-plan (Systray)** : Conserve le point d'activité des applications réduites dans la zone de notification (Discord, Steam, Spotify, Teams, Claude…) et les réouvre au clic. Ce suivi repose sur des heuristiques au mieux : toutes les applications ne sont pas forcément détectées.
- **Action personnalisable au clic sur l'icône active** : Comportement macOS classique (`none`), réduction de la fenêtre active (`minimize_active`) ou de toutes les fenêtres de l'application (`minimize_all`).
- **Démarrage automatique & lanceur intégré** : Activation en un clic au démarrage de la session (XDG autostart sous Linux, Registre sous Windows) et lanceur d'applications rapide par catégories.
- **Contrôle à distance (CLI & MCP)** : Serveur JSON-RPC 2.0 intégré (socket Unix sous Linux, named pipe sous Windows) pour les scripts et agents IA.

## Plateformes prises en charge

| Plateforme | État |
| --- | --- |
| Linux, session X11 | Prise en charge |
| Windows 10 / 11 | Prise en charge |
| Linux, Wayland (type wlroots) | Expérimental, à activer à la compilation (`--features wayland`). Demande `zwlr_layer_shell_v1` et `zwlr_foreign_toplevel_management_v1` (Sway, Hyprland, labwc, river, Wayfire…) ; sinon DockCraft essaie le pont GNOME, puis X11 / XWayland. Voir *Wayland* plus bas. |
| Linux, GNOME sous Wayland | Expérimental. Liste des fenêtres par l'extension GNOME Shell `dockcraft-bridge`, fenêtre du dock placée via XWayland. Voir *GNOME* plus bas. |

## Architecture du Projet

DockCraft est organisé en un espace de travail (workspace) Cargo modulaire :

```mermaid
graph TD
    A[dockcraft] -->|Point d'entrée & CLI| B[dockcraft-ui]
    B -->|Rendu & Interaction| C[dockcraft-platform]
    B -->|IPC / Protocole| D[dockcraft-core]
    C -->|Abstraction Plateforme| D
    C -->|API Win32| E[Windows]
    C -->|X11 / Wayland / GNOME| F[Linux]
```

### Structure du dépôt

```text
dockcraft/
├── Cargo.toml
├── LICENSE                   # Licence publique générale GNU v3.0
├── README.md
├── config/                   # config.example.toml (valeurs par défaut documentées)
├── assets/                   # Icônes et logo
├── docs/                     # Architecture, développement, paquets et guide utilisateur
├── locales/                  # Traductions (en et fr sont embarquées dans le binaire)
├── Gnome/                    # Extension GNOME Shell « DockCraft Bridge »
├── site/                     # Page web du projet
└── crates/
    ├── dockcraft/            # Binaire principal, options CLI & gestionnaire de panique
    ├── dockcraft-core/       # Modèles partagés, configuration, i18n & JSON-RPC / MCP
    ├── dockcraft-platform/   # Abstraction OS & backends (Win32, X11, Wayland, GNOME)
    ├── dockcraft-layer-host/ # Surface layer-shell Wayland + rendu egui/wgpu (fonctionnalité `wayland`)
    └── dockcraft-ui/         # Interface egui, magnification, menus, piles & aperçus
```

## Utilisation

### Téléchargement

Chaque [version](https://github.com/pgbufferne/DockCraft/releases/latest) fournit des installeurs : `.msi` et `.zip` pour Windows, `.deb` et `.rpm` pour Linux, et une archive portable `.tar.gz`. `SHA256SUMS.txt` donne la somme SHA-256 de chaque fichier (`sha256sum -c SHA256SUMS.txt --ignore-missing`).

```bash
sudo apt install ./dockcraft_*_amd64.deb     # Debian, Ubuntu, Mint
sudo dnf install ./dockcraft-*.rpm           # Fedora (openSUSE : sudo zypper install ./dockcraft-*.rpm)
```

L'installeur Windows n'est pas signé : Windows SmartScreen peut afficher un avertissement la première fois (« Informations complémentaires », puis « Exécuter quand même »). Les paquets Linux sont compilés avec `--features wayland` : ils contiennent les backends X11, GNOME et Wayland. Seuls l'anglais et le français sont embarqués dans le programme ; les fichiers allemand et espagnol sont fournis dans les archives `.tar.gz` et `.zip` (voir [`docs/PACKAGING.md`](docs/PACKAGING.md)).

### Compilation et lancement

Prérequis : Rust 1.95 ou plus récent et un pilote OpenGL fonctionnel (Mesa convient). Sous Debian/Ubuntu : `sudo apt install build-essential pkg-config libx11-dev libxcb1-dev libxkbcommon-dev libgl1-mesa-dev`.

```bash
cargo run --release
```

Un seul dock par session : relancer `dockcraft` alors qu'il tourne déjà se termine immédiatement. Par défaut le rendu utilise OpenGL (`glow`) ; en cas d'échec au démarrage, le dock bascule automatiquement sur `wgpu`. Vous pouvez imposer un moteur avec `[render] backend` dans la configuration, ou pour une seule exécution avec `--renderer glow|wgpu` (X11 et Windows ; l'hôte Wayland ignore l'option et suit `[render] backend`).

Les installeurs (`.deb`, `.rpm`, `.msi`) et la procédure de publication sont décrits dans [`docs/PACKAGING.md`](docs/PACKAGING.md).

### Wayland (expérimental)

```bash
cargo run --release --features wayland
```

Le backend est choisi au démarrage : `--backend auto|x11|wayland|gnome` (ou `DOCKCRAFT_BACKEND`) s'il est précisé ; sinon Wayland uniquement si le compositeur annonce `zwlr_layer_shell_v1` **et** `zwlr_foreign_toplevel_management_v1` ; sinon le pont GNOME s'il répond sur D-Bus ; sinon X11 (il faut alors `DISPLAY`, donc XWayland). Un backend imposé ne bascule jamais silencieusement sur un autre.

Sous Wayland, le dock est une surface `wlr-layer-shell` dessinée par `dockcraft-layer-host` (egui + wgpu, sans winit). Le menu contextuel, le lanceur intégré, les piles de dossiers, l'aperçu des fenêtres et la fenêtre des réglages y sont disponibles. Certaines fonctions dépendent du compositeur : les miniatures demandent `ext-image-copy-capture-v1`, et le masquage intelligent exact demande le protocole privé `dockcraft_dock_v1` (sinon seule une fenêtre active maximisée ou en plein écran masque le dock). Les compositeurs sans `zwlr_layer_shell_v1` ou sans `zwlr_foreign_toplevel_management_v1` (GNOME, et KDE Plasma pour la liste des fenêtres) n'utilisent pas ce backend. Notes de paquetage : [`docs/PACKAGING-WAYLAND.md`](docs/PACKAGING-WAYLAND.md).

### GNOME (expérimental)

Le backend `gnome` est compilé par défaut. Il lit la liste des fenêtres et agit sur elles par l'extension GNOME Shell `dockcraft-bridge@dockcraft.local`, dans [`Gnome/`](Gnome/), et place la fenêtre du dock via XWayland. Installez l'extension depuis la racine du dépôt, puis fermez et rouvrez la session :

```bash
mkdir -p ~/.local/share/gnome-shell/extensions
cp -r Gnome ~/.local/share/gnome-shell/extensions/dockcraft-bridge@dockcraft.local
# après la reconnexion
gnome-extensions enable dockcraft-bridge@dockcraft.local
```

Limites : pas d'espace réservé à l'écran (les fenêtres maximisées peuvent recouvrir le dock), pas de masquage intelligent ni de miniatures. L'extension n'a été testée que sur GNOME Shell 46. Sans elle, DockCraft passe par X11 / XWayland. Protocole : [`docs/GNOME-BRIDGE.md`](docs/GNOME-BRIDGE.md).

### Configuration

DockCraft se configure via un fichier `config.toml` (rechargé à chaud à chaque sauvegarde) :
- **Linux** : `$XDG_CONFIG_HOME/dockcraft/config.toml` (par défaut `~/.config/dockcraft/config.toml`).
- **Windows** : `%APPDATA%\dockcraft\config.toml`.

Toutes les options, avec leur valeur par défaut, sont documentées dans [`config/config.example.toml`](config/config.example.toml).

### Ligne de commande (CLI) et contrôle à distance

- `dockcraft --state` : Affiche l'état complet du dock, les fenêtres ouvertes, les applis en systray et la géométrie d'affichage (JSON).
- `dockcraft --pin <app>` / `--unpin <app>` : Épingle ou désépingle une application.
- `dockcraft --badge <app> <n>` : Affiche une pastille de compteur sur une icône (`0` pour masquer).
- `dockcraft --bounce <app>` : Déclenche un rebond d'attention sur une icône.
- `dockcraft --prefs [onglet]` : Ouvre les réglages (`appearance`, `position`, `windows`, `advanced`).
- `dockcraft --reload` / `--quit` : Recharge la configuration à chaud ou quitte proprement.
- `dockcraft --backend auto|x11|wayland|gnome` : Impose le backend de bureau pour cette exécution (défaut `auto` ; variable `DOCKCRAFT_BACKEND` aussi). Windows n'accepte que `auto`.
- `dockcraft --config <fichier>` : Utilise un autre `config.toml` (au lancement du dock).
- `dockcraft --renderer glow|wgpu` : Impose le moteur de rendu pour cette exécution (X11 et Windows).

### MCP (agents IA)

Le socket de contrôle parle aussi le [Model Context Protocol](https://modelcontextprotocol.io) (`initialize`, `tools/list`, `tools/call`) et expose les outils `dock_pin`, `dock_unpin`, `dock_bounce`, `dock_badge`, `dock_reload`, `dock_state` et `dock_prefs`. Sous Linux, le socket est `$XDG_RUNTIME_DIR/dockcraft.sock`, accessible uniquement à votre utilisateur. Un client MCP qui attend un serveur stdio peut être relié avec `socat` :

```json
{ "mcpServers": { "dockcraft": { "command": "socat", "args": ["STDIO", "UNIX-CONNECT:/run/user/1000/dockcraft.sock"] } } }
```

Remplacez `1000` par votre identifiant d'utilisateur. Attention : `dock_state` renvoie les titres de vos fenêtres ouvertes, ne connectez que des agents de confiance.

## Licence

DockCraft est un logiciel libre distribué sous licence **GNU General Public License v3.0 (GPL-3.0-or-later)**. Voir le fichier [`LICENSE`](LICENSE) pour plus de détails.
