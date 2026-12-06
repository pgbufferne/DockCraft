# DockCraft

**DockCraft** is a lightweight, high-performance macOS-style dock for **Linux (X11)** and **Windows 10/11**, written in pure Rust with `eframe` / `egui`.

> **Platform Support Status:**
> - **Linux (X11)**: Supported (Cinnamon, XFCE, MATE, i3, Openbox, GNOME/KDE X11)
> - **Windows 10 / 11**: Supported (native Win32 / DWM integration)
> - **Linux (Wayland)**: Planned (next milestone via `wlr-layer-shell`)

📖 **Looking for detailed instructions on customization, shortcuts, stacks, and CLI options?** Read the **[User Guide](docs/USER_GUIDE.md)**.

---

## Key Features

- **3-Zone macOS Layout**:
  - **Zone 1**: Application launcher & pinned apps (with drag-and-drop reordering).
  - **Zone 2**: Running & recently closed applications, plus background/systray apps.
  - **Zone 3**: Minimized windows (with optional grouping into the app icon), interactive folder stacks, and Trash.
- **Smooth Gaussian Magnification & 4 Screen Edges**: Place the dock on the **Top**, **Bottom**, **Left**, or **Right** edge of any monitor, with `always_visible`, `auto_hide`, or `intelligent_dodge` hiding modes.
- **Interactive Folder Stacks**: Drag and drop folders onto the dock to browse them in **Fan**, **Grid**, or **List** mode.
- **Window Hover Preview**: Classic macOS label (`off`), interactive window list with close buttons (`list`), or live window thumbnails (`thumbnails`).
- **Smart First-Run Detection**: Automatically detects your system's default file manager, web browser, mail client, and terminal on first launch.
- **Hot-Reloadable `config.toml` & CLI / JSON-RPC**: Live configuration updates and remote control via CLI flags (`--state`, `--pin`, `--badge`, `--bounce`, `--prefs`).

## Project Architecture

```mermaid
graph TD
    A[dockcraft] -->|CLI & Entrypoint| B[dockcraft-ui]
    B -->|Rendering & Interaction| C[dockcraft-platform]
    B -->|State, Config & IPC| D[dockcraft-core]
    C -->|Platform Abstraction| D
    C -->|Win32 / DWM| E[Windows 10/11]
    C -->|X11 / EWMH| F[Linux X11]
```

### Workspace Structure

```text
dockcraft/
├── Cargo.toml
├── LICENSE                   # GNU General Public License v3.0
├── README.md
├── docs/
│   └── USER_GUIDE.md         # Complete end-user documentation (EN / FR)
└── crates/
    ├── dockcraft/            # Main binary, CLI flags & panic handler
    ├── dockcraft-core/       # Data models, config, i18n & JSON-RPC 2.0
    ├── dockcraft-platform/   # OS abstraction & backends (Win32, X11)
    └── dockcraft-ui/         # egui interface, magnification, menus, stacks & previews
```

## Quick Start

### Build from Source

```bash
cargo build --release
```
The compiled binary is available at `target/release/dockcraft` (or `target\release\dockcraft.exe` on Windows).

### Basic CLI Commands

```bash
dockcraft --state              # Print live dock state, windows & geometry (JSON)
dockcraft --prefs              # Open the graphical settings window
dockcraft --pin <app_id>       # Pin an application
dockcraft --unpin <app_id>     # Unpin an application
dockcraft --reload             # Reload config.toml immediately
dockcraft --quit               # Exit DockCraft gracefully
```

## License

DockCraft is free software licensed under the **GNU General Public License v3.0 (GPL-3.0-or-later)**. See [`LICENSE`](LICENSE) for details.
