# DockCraft

DockCraft is a lightweight, high-performance, and customizable macOS-style dock for **Linux (X11/Wayland)** and **Windows 10/11**. Built in pure Rust with `eframe` / `egui`, it provides a native-feeling experience with Gaussian magnification, intelligent hiding, interactive folder stacks, systray background tracking, and a unified cross-platform architecture.

## Key Features

- **3-Zone macOS Architecture**: Pinned applications (Zone 1), active & recently closed applications (Zone 2), and minimized windows, folder stacks & Trash (Zone 3) with adaptive window grouping.
- **4 Screen Edges**: Place the dock on the **Top**, **Bottom**, **Left**, or **Right** edge of any monitor (`always_visible`, `auto_hide`, or `intelligent_dodge`).
- **Interactive Folder Stacks**: Drag and drop folders onto the dock and browse them in **Fan**, **Grid**, or **List** mode.
- **Window Hover Preview (3 Modes)**: Classic macOS label (`off`), clickable window list with close buttons (`list`), or live window thumbnails (`thumbnails`).
- **Background / Systray Tracking**: Keeps active indicator dots for applications minimized to the notification area (Discord, Steam, Spotify, Teams, etc.) and restores them on click.
- **Customizable Active-Icon Click**: Choose between classic macOS behavior (`none`), minimizing the active window (`minimize_active`), or minimizing all windows of the app (`minimize_all`).
- **Native Autostart & Built-in App Launcher**: One-click login startup (XDG autostart on Linux, Registry on Windows) and fast categorized application launcher.
- **Remote Control (CLI & MCP)**: Built-in JSON-RPC 2.0 server (Unix socket on Linux, named pipe on Windows) for scripting and AI agent integration.

## Project Architecture

DockCraft is organized into a modular Cargo workspace:

```mermaid
graph TD
    A[dockcraft] -->|Entrypoint & CLI| B[dockcraft-ui]
    B -->|Render & Interaction| C[dockcraft-platform]
    B -->|IPC / Protocol| D[dockcraft-core]
    C -->|Platform Abstraction| D
    C -->|Win32 API| E[Windows]
    C -->|X11 / Wayland| F[Linux]
```

### Repository Structure

```text
dockcraft/
├── Cargo.toml
├── LICENSE                   # GNU General Public License v3.0
├── README.md
└── crates/
    ├── dockcraft/            # Main binary, CLI flags & panic handler
    ├── dockcraft-core/       # Shared data models, config, i18n & JSON-RPC / MCP
    ├── dockcraft-platform/   # OS abstraction & backends (Win32, X11, Wayland)
    └── dockcraft-ui/         # egui interface, magnification, menus, stacks & previews
```

## Usage

### Build & Run

```bash
cargo run --release
```

### Configuration

DockCraft is configured via `config.toml` (hot-reloaded on save):
- **Linux**: `$XDG_CONFIG_HOME/dockcraft/config.toml` (defaults to `~/.config/dockcraft/config.toml`).
- **Windows**: `%APPDATA%\dockcraft\config.toml`.

### CLI & Remote Control

- `dockcraft --state`: Inspect current dock state, open windows, background apps, and display geometry (JSON).
- `dockcraft --pin <app>` / `--unpin <app>`: Pin or unpin an application.
- `dockcraft --badge <app> <count>`: Display a notification badge counter on an icon (`0` to clear).
- `dockcraft --bounce <app>`: Trigger an attention bounce animation.
- `dockcraft --prefs [tab]`: Open settings (`appearance`, `position`, `windows`, `advanced`).
- `dockcraft --reload` / `--quit`: Hot-reload configuration or exit gracefully.

## License

DockCraft is free software licensed under the **GNU General Public License v3.0 (GPL-3.0-or-later)**. See [`LICENSE`](LICENSE) for details.

---

# DockCraft (Français)

DockCraft est un dock léger, performant et personnalisable inspiré de macOS pour **Linux (X11/Wayland)** et **Windows 10/11**. Développé en Rust pur avec `eframe` / `egui`, il offre une expérience native avec magnification gaussienne, masquage intelligent, piles de dossiers interactives, suivi des applications en zone de notification (systray) et une architecture multiplateforme unifiée.

## Fonctionnalités principales

- **Architecture macOS en 3 zones** : Applications épinglées (Zone 1), applications actives et récemment fermées (Zone 2), fenêtres réduites, piles de dossiers et Corbeille (Zone 3) avec regroupement adaptatif avant réduction de taille.
- **4 bords d'écran** : Positionnement en **Haut**, **Bas**, **Gauche** ou **Droite** sur le moniteur de votre choix (`always_visible`, `auto_hide` ou `intelligent_dodge`).
- **Piles de dossiers interactives (Stacks)** : Glissez-déposez n'importe quel dossier sur le dock et parcourez-le en mode **Éventail**, **Grille** ou **Liste**.
- **Aperçu des fenêtres au survol (3 modes)** : Étiquette macOS classique (`off`), liste interactive avec bouton de fermeture (`list`) ou miniatures visuelles en direct (`thumbnails`).
- **Suivi des applications en arrière-plan (Systray)** : Conserve le point d'activité des applications réduites dans la zone de notification (Discord, Steam, Spotify, Teams, Claude…) et les réouvre au clic.
- **Action personnalisable au clic sur l'icône active** : Comportement macOS classique (`none`), réduction de la fenêtre active (`minimize_active`) ou de toutes les fenêtres de l'application (`minimize_all`).
- **Démarrage automatique & lanceur intégré** : Activation en un clic au démarrage de la session (XDG autostart sous Linux, Registre sous Windows) et lanceur d'applications rapide par catégories.
- **Contrôle à distance (CLI & MCP)** : Serveur JSON-RPC 2.0 intégré (socket Unix sous Linux, named pipe sous Windows) pour les scripts et agents IA.

## Architecture du Projet

DockCraft est organisé en un espace de travail (workspace) Cargo modulaire :

```mermaid
graph TD
    A[dockcraft] -->|Point d'entrée & CLI| B[dockcraft-ui]
    B -->|Rendu & Interaction| C[dockcraft-platform]
    B -->|IPC / Protocole| D[dockcraft-core]
    C -->|Abstraction Plateforme| D
    C -->|API Win32| E[Windows]
    C -->|X11 / Wayland| F[Linux]
```

### Structure du dépôt

```text
dockcraft/
├── Cargo.toml
├── LICENSE                   # Licence publique générale GNU v3.0
├── README.md
└── crates/
    ├── dockcraft/            # Binaire principal, options CLI & gestionnaire de panique
    ├── dockcraft-core/       # Modèles partagés, configuration, i18n & JSON-RPC / MCP
    ├── dockcraft-platform/   # Abstraction OS & backends (Win32, X11, Wayland)
    └── dockcraft-ui/         # Interface egui, magnification, menus, piles & aperçus
```

## Utilisation

### Compilation et lancement

```bash
cargo run --release
```

### Configuration

DockCraft se configure via un fichier `config.toml` (rechargé à chaud à chaque sauvegarde) :
- **Linux** : `$XDG_CONFIG_HOME/dockcraft/config.toml` (par défaut `~/.config/dockcraft/config.toml`).
- **Windows** : `%APPDATA%\dockcraft\config.toml`.

### Ligne de commande (CLI) et contrôle à distance

- `dockcraft --state` : Affiche l'état complet du dock, les fenêtres ouvertes, les applis en systray et la géométrie d'affichage (JSON).
- `dockcraft --pin <app>` / `--unpin <app>` : Épingle ou désépingle une application.
- `dockcraft --badge <app> <n>` : Affiche une pastille de compteur sur une icône (`0` pour masquer).
- `dockcraft --bounce <app>` : Déclenche un rebond d'attention sur une icône.
- `dockcraft --prefs [onglet]` : Ouvre les réglages (`appearance`, `position`, `windows`, `advanced`).
- `dockcraft --reload` / `--quit` : Recharge la configuration à chaud ou quitte proprement.

## Licence

DockCraft est un logiciel libre distribué sous licence **GNU General Public License v3.0 (GPL-3.0-or-later)**. Voir le fichier [`LICENSE`](LICENSE) pour plus de détails.
