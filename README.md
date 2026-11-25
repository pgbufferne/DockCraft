# DockCraft

Dock de bureau inspiré de macOS, en Rust pur (zéro Electron / WebView) : `egui` + `wgpu`, configuration TOML,
pilotable par CLI / JSON-RPC / MCP. **V1 : Linux X11 (Xorg, Cinnamon/Muffin).**

## Construire et lancer

Prérequis : Rust ≥ 1.95 (imposé par eframe 0.37), un pilote Vulkan ou OpenGL (Mesa suffit).

```bash
cargo build --release                 # binaire : target/release/dockcraft
./target/release/dockcraft           # lance le Dock
cp config/config.example.toml ~/.config/dockcraft/config.toml

dockcraft --pin firefox              # épingle (et enregistre dans config.toml)
dockcraft --badge firefox 3          # pastille ; 0 la retire
dockcraft --bounce firefox
dockcraft --reload
dockcraft --state                    # état JSON (+ diagnostic d'affichage)
dockcraft --prefs [onglet]           # fenêtre de préférences (appearance | position | windows | advanced)
```

Tests : `xvfb-run -a -s "-screen 0 1280x800x24" cargo test --workspace`
(le test `x11_smoke` joue le rôle d'un gestionnaire de fenêtres et vérifie les messages EWMH réellement émis).

## Arborescence

```
craftdock/
├── Cargo.toml                      # workspace, versions exactes (=x.y.z)
├── config/config.example.toml
└── crates/
    ├── dockcraft-core/            # sans dépendance système ni UI
    │   └── src/ config.rs        # DockConfig, sauvegarde atomique, ConfigStore (notify)
    │            geometry.rs  ipc.rs  magnify.rs  model.rs
    ├── dockcraft-platform/
    │   ├── src/ backend.rs         # trait DesktopBackend, StrutReservation, IconImage
    │   │        desktop_entry.rs   # parsing .desktop, index, fenêtre → application, Exec
    │   │        icons.rs  launch.rs
    │   │        x11/{mod,atoms,ewmh,windows,events}.rs   # V1 : complet (x11rb)
    │   │        wayland.rs         # phase 2 : stub documenté (layer-shell, foreign-toplevel)
    │   │        win32.rs           # phase 3 : stub documenté (AppBar, SetWinEventHook)
    │   └── tests/x11_smoke.rs
    ├── dockcraft-ui/              # eframe/egui + wgpu, fenêtre transparente
    │   └── src/ app.rs  icons.rs  launcher.rs  render.rs
    │            settings_ui.rs   # menu contextuel + préférences (show_viewport_deferred)
    │            visibility.rs    # masquage automatique / esquive intelligente
    └── dockcraft/                 # binaire + CLI (clap)
```

## État

| Fonction | État |
|---|---|
| Fenêtre dock EWMH (type, sticky, above, tous bureaux, struts, région d'entrée SHAPE) | vérifié (Xvfb) |
| Suivi des fenêtres (`_NET_CLIENT_LIST`, `_NET_ACTIVE_WINDOW`, `PropertyNotify`) | vérifié (Xvfb) |
| `.desktop` : `_GTK_APPLICATION_ID`, `StartupWMClass`, `WM_CLASS`, `/proc/<pid>/cmdline` | tests unitaires |
| Icônes : thème Freedesktop (SVG `resvg`, PNG `image`), repli `_NET_WM_ICON` | vérifié (captures) |
| Activer / minimiser / fermer (`_NET_ACTIVE_WINDOW`, `WM_CHANGE_STATE`, `_NET_CLOSE_WINDOW`) | vérifié (messages reçus) |
| Magnification gaussienne exacte (déformation de l'axe) | tests + captures |
| 3 zones + séparateurs, points, pastilles, rebond, étiquette, drop de fichier | implémenté |
| Lanceur intégré (bouton « Applications » : recherche, grille, flèches, Entrée, Échap) | vérifié (Xvfb + Openbox) |
| Dock toujours centré, même curseur en bout de barre ; pic de magnification sous le curseur | tests + captures |
| Centrage sur la position **mesurée** de la fenêtre (le WM peut la décaler) + diagnostic `dockcraft --state` (clé `display`) | vérifié (décalage simulé) |
| Struts pris en compte par un vrai WM (Openbox : zone de travail réduite de la hauteur du Dock) | vérifié |
| IPC JSON-RPC + MCP (`tools/list`, `tools/call`) sur socket Unix | testé de bout en bout |
| Configuration complète (`DockConfig`), plages validées, sauvegarde atomique avec debounce 200 ms | tests |
| Rechargement à chaud de `config.toml` (notify), sans écho de nos écritures, fichier invalide ignoré | tests + Xvfb |
| Menu contextuel (clic droit sur séparateur / fond) et fenêtre de préférences à 4 onglets | vérifié (captures) |
| Struts recalculés à chaud (position, taille, moniteur, mode de masquage) | vérifié (Openbox) |
| Masquage : `auto_hide` (contact du bord + délai) et `intelligent_dodge` (fenêtre active) | vérifié (Xvfb) |
| **Non fait** : glisser-déposer pour réordonner, rendu des piles (éventail/grille/liste), miniatures d'image des fenêtres (seule la liste des titres existe), thème Cinnamon réel | — |
| Non testé sur matériel réel : Cinnamon/Muffin, HiDPI, multi-écrans, dispositions Left/Right | — |
