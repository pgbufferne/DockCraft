## Guide de développement, compilation et tests (dockcraft)

Ce document regroupe les commandes de compilation, les vérifications de qualité (CI) et les procédures de test en local.

### 1. Prérequis système (Debian / Ubuntu)

• Rust : version 1.95 ou supérieure (édition 2024).
• Paquets de développement (X11 + OpenGL + Wayland/Vulkan) :
```
sudo apt install build-essential pkg-config \
  libx11-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libgl1-mesa-dev libwayland-dev libvulkan-dev xvfb python3
```

### 2. Compilation


Pourquoi la feature wayland est-elle optionnelle ?

• Multiplateforme : La crate dockcraft-layer-host (basée sur smithay-client-toolkit) ne compile pas sous Windows. Garder wayland en feature optionnelle permet à cargo build de fonctionner nativement sur Windows et sur les systèmes Linux sans bibliothèques Wayland.
• Architecture double : Sans wayland, le dock utilise eframe/winit + OpenGL (glow). Avec --features wayland, le binaire embarque en plus l'hôte natif wlr-layer-shell (egui + wgpu/Vulkan).

Commandes de compilation

```
# Compilation rapide (X11 / Windows uniquement)
cargo build

# Compilation complète release (X11 + hôte Wayland, identique aux paquets .deb/.rpm)
cargo build --release --locked --features wayland
```

### 3. Validation locale & CI (après application d'un patch)

La CI (.github/workflows/ci.yml) rejette tout code qui ne respecte pas rustfmt ou qui génère le moindre avertissement clippy (-D warnings).

#### Étape 1 : Auto-correction rapide (formatage et lints)

```
cargo fmt --all
cargo clippy --workspace --all-targets --features wayland --fix --allow-dirty
```

#### Étape 2 : Vérifications strictes (identiques à la CI)

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --features wayland -- -D warnings
```

#### Étape 3 : Tests unitaires et d'intégration

Les tests d'intégration X11 nécessitent un serveur X virtuel (xvfb-run) en environnement headless :
```
xvfb-run -a cargo test --workspace --features wayland
```
Scripts de fumée (smoke tests) et d'empreinte mémoire disponibles dans scripts/ :
```
bash scripts/host-smoke.sh
bash scripts/wayland-smoke.sh
bash scripts/footprint.sh
```

#### Étape 4 : Licences tierces (si Cargo.lock a été modifié)

```

python3 tools/gen-third-party-licenses.py
```

### 4. Règles d'architecture (à rappeler aux agents IA)

#### 1. Zéro code unsafe : [workspace.lints.rust] unsafe_code = "forbid" est actif sur tout le workspace.
#### 2. Isolation de la plateforme : dockcraft-ui ne doit jamais importer directement x11::, win32::, wayland:: ou desktop_entry::DesktopIndex. Tout passe par les traits et types de dockcraft_platform et dockcraft_core (voir docs/ABSTRACTION_LAYER.md).
#### 3. Compatibilité Wayland : Toute modification sur dockcraft-platform ou dockcraft-ui doit être vérifiée avec --features wayland pour ne pas casser dockcraft-layer-host ni crates/dockcraft/src/wayland_host.rs.