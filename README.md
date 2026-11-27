# DockCraft

DockCraft is a lightweight, high-performance, and customizable dock for Linux (X11/Wayland) and Windows 10/11. Built with Rust and `egui`, it provides a native-feeling experience with Gaussian magnification, intelligent hiding, and a unified architecture for cross-platform app management.

## Project Architecture

DockCraft is organized into a modular Cargo workspace:

```mermaid
graph TD
    A[dockcraft-ui] -->|Render & Interaction| B[dockcraft-platform]
    A -->|IPC / Protocol| C[dockcraft-core]
    B -->|Platform Abstraction| C
    B -->|Win32 API| D[Windows]
    B -->|X11 / Wayland| E[Linux]
    
    subgraph "Core Workspace"
        C
        B
        A
    end
```

### Repository Structure

```text
dockcraft/
├── Cargo.toml
├── crates/
│   ├── dockcraft-core/       # Shared logic & IPC definitions
│   │   └── src/
│   ├── dockcraft-platform/   # Abstraction & platform-specific backends
│   │   ├── src/
│   │   │   ├── win32/        # Windows implementation
│   │   │   ├── x11/          # X11 implementation
│   │   │   └── wayland/      # Wayland implementation
│   │   └── tests/
│   └── dockcraft-ui/         # egui application
│       └── src/
└── README.md
```

### Crates

- **`dockcraft-core`**: The brain of the application. Contains shared data models (`DockItem`, `Config`), IPC communication protocols (JSON-RPC 2.0), and core business logic (magnification math, layout management).
- **`dockcraft-platform`**: The abstraction layer. Defines the `DesktopBackend` and `AppCatalog` traits, implementing them for each platform (Win32 API for Windows, X11/Wayland for Linux).
- **`dockcraft-ui`**: The GUI layer using `eframe`/`egui`. Handles rendering, input, and user preferences.

## File Breakdown

- **`crates/dockcraft-platform/src/`**:
  - `lib.rs`: Platform entry point; defines unified traits.
  - `win32/`: Windows backend (API hooks, named pipe IPC, catalog of `.lnk` files).
  - `x11/` / `wayland/`: Linux backend (EWMH/NetWM protocols).
- **`crates/dockcraft-ui/src/`**:
  - `app.rs`: Main application loop.
  - `settings_ui.rs`: Preference window and configuration management.
  - `menu_ui.rs`: Right-click context menus.
- **`crates/dockcraft-core/src/`**:
  - `ipc.rs`: Protocol definition (JSON-RPC) for CLI/MCP interaction.
  - `model.rs`: Dock state (pinned apps, active windows).

## Usage

### Configuration
The dock is configured via a `config.toml` file.
- **Linux**: `$XDG_CONFIG_HOME/dockcraft/config.toml` (defaults to `~/.config/dockcraft/config.toml`).
- **Windows**: `%APPDATA%\dockcraft\config.toml`.

### Key Features & Parameters
- **Intelligent Hiding**: Adjust `hide_mode` to `AlwaysVisible`, `AutoHide`, or `IntelligentDodge`.
- **Magnification**: Enable Gaussian magnification and configure `magnification_factor` and `magnification_size`.
- **Remote Control**: The dock exposes a local socket (Unix socket on Linux, named pipe on Windows).
  - Use `dockcraft --state` to check status.
  - Use `dockcraft --pin <app>` or `dockcraft --badge <app> <count>` for integration with other scripts or MCP clients.

---

# DockCraft

DockCraft est un dock léger, performant et personnalisable pour Linux (X11/Wayland) et Windows 10/11. Développé en Rust avec `egui`, il offre une expérience native avec magnification gaussienne, masquage intelligent et une architecture unifiée pour la gestion multiplateforme des applications.

## Architecture du Projet

DockCraft est organisé en un espace de travail (workspace) Cargo modulaire :

```mermaid
graph TD
    A[dockcraft-ui] -->|Rendu & Interaction| B[dockcraft-platform]
    A -->|IPC / Protocole| C[dockcraft-core]
    B -->|Abstraction Plateforme| C
    B -->|API Win32| D[Windows]
    B -->|X11 / Wayland| E[Linux]
    
    subgraph "Core Workspace"
        C
        B
        A
    end
```

### Crates (Bibliothèques)

- **`dockcraft-core`**: Le cerveau de l'application. Contient les modèles de données partagés (`DockItem`, `Config`), les protocoles de communication IPC (JSON-RPC 2.0), et la logique métier (calculs de magnification, gestion du layout).
- **`dockcraft-platform`**: La couche d'abstraction. Définit les traits `DesktopBackend` et `AppCatalog`, implémentés pour chaque plateforme (API Win32 pour Windows, X11/Wayland pour Linux).
- **`dockcraft-ui`**: La couche graphique utilisant `eframe`/`egui`. Gère le rendu, les entrées utilisateurs et les préférences.

## Résumé des Fichiers

- **`crates/dockcraft-platform/src/`**:
  - `lib.rs`: Point d'entrée plateforme ; définit les traits unifiés.
  - `win32/`: Backend Windows (hooks API, IPC via named pipes, catalogue de fichiers `.lnk`).
  - `x11/` / `wayland/`: Backend Linux (protocoles EWMH/NetWM).
- **`crates/dockcraft-ui/src/`**:
  - `app.rs`: Boucle principale de l'application.
  - `settings_ui.rs`: Fenêtre de préférences et gestion de la configuration.
  - `menu_ui.rs`: Menus contextuels (clic droit).
- **`crates/dockcraft-core/src/`**:
  - `ipc.rs`: Définition du protocole (JSON-RPC) pour l'interaction CLI/MCP.
  - `model.rs`: État du dock (applications épinglées, fenêtres actives).

## Utilisation

### Configuration
Le dock se configure via un fichier `config.toml`.
- **Linux**: `$XDG_CONFIG_HOME/dockcraft/config.toml` (par défaut `~/.config/dockcraft/config.toml`).
- **Windows**: `%APPDATA%\dockcraft\config.toml`.

### Fonctionnalités & Paramètres clés
- **Masquage intelligent**: Ajustez `hide_mode` sur `AlwaysVisible`, `AutoHide` ou `IntelligentDodge`.
- **Magnification**: Activez la magnification gaussienne et configurez `magnification_factor` et `magnification_size`.
- **Contrôle à distance**: Le dock expose un socket local (Unix socket sous Linux, named pipe sous Windows).
  - Utilisez `dockcraft --state` pour vérifier l'état.
  - Utilisez `dockcraft --pin <app>` ou `dockcraft --badge <app> <n>` pour l'intégration avec d'autres scripts ou clients MCP.
