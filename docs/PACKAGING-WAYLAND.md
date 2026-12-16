# Dépendances de la branche Wayland (`.deb` / `.rpm`)

Relevé sur le binaire release **egui 0.37 / wgpu 30.0.2 / sctk 0.21.1** avec `readelf -d` (liées au chargement) et
`strace -f -e openat` (ouvertes à l'exécution), sous sway headless : chemin Vulkan et chemin GLES.

> **Changement par rapport à la version précédente** : `libwayland-client.so.0` n'est **plus** `DT_NEEDED`. Avec ces versions
> le binaire ne lie plus que `libc`, `libm` et `libgcc_s` ; libwayland-client est ouverte par `dlopen`. `$auto` (cargo-deb) et
> la détection automatique de rpm **ne la voient donc plus** : elle doit être déclarée explicitement.

## Bibliothèques ouvertes par `dlopen`

| Bibliothèque | Utilisée par | Paquet Debian/Ubuntu | Fedora | openSUSE |
|---|---|---|---|---|
| `libwayland-client.so.0` | connexion Wayland (toujours) | `libwayland-client0` | `libwayland-client` | `libwayland-client0` |
| `libvulkan.so.1` | backend Vulkan | `libvulkan1` | `vulkan-loader` | `libvulkan1` |
| `libEGL.so.1` | repli GLES | `libegl1` | `libglvnd-egl` | `libEGL1` |
| `libwayland-egl.so.1` | repli GLES (`wl_egl_window`) | `libwayland-egl1` | `libwayland-egl` | `libwayland-egl1` |

Non requises **par l'hôte Wayland** : `libxkbcommon` (feature `xkbcommon` de sctk désactivée ; les modificateurs sont lus en
brut depuis `wl_keyboard`), `libwayland-cursor` (repli de curseur en Rust pur). Les paquets les déclarent quand même (voir
plus bas) : c'est le même binaire qui sert les sessions X11, via eframe/winit. Les autres `.so` vus sous `strace` (`libX11-xcb`,
`libxcb-*`, `libgbm`, `libgallium`, `libEGL_mesa`, `libGLdispatch`, `libvulkan_lvp`, `libLLVM`…) sont chargés par le **pilote** :
ils viennent des paquets de pilotes, pas de DockCraft.

Pilotes (recommandés) : `mesa-vulkan-drivers`, `libgl1-mesa-dri` + `libegl-mesa0` ; thème de curseur pour le repli
`wl_cursor` (seulement sans `wp_cursor_shape_v1`) : `adwaita-icon-theme`.

## `crates/dockcraft/Cargo.toml`

Les dépendances Wayland **s'ajoutent** aux dépendances X11 / OpenGL existantes (extrait, dans l'ordre du fichier) :

```toml
[package.metadata.deb]
depends = "$auto, libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrender1, libxcb1, libwayland-client0, libwayland-egl1, libvulkan1"
recommends = "libgl1-mesa-dri, mesa-vulkan-drivers, adwaita-icon-theme"

[package.metadata.generate-rpm.requires]
# … entrées X11 / OpenGL existantes (libEGL, libGL, libxkbcommon, libX11, libXcursor, libXi, libXrender, libxcb) …
"libwayland-client.so.0()(64bit)" = "*"
"libwayland-egl.so.1()(64bit)" = "*"
"libvulkan.so.1()(64bit)" = "*"
```
`libegl1` / `libEGL.so.1` figuraient déjà dans les listes X11 : pas de doublon. Build minimal (`--no-default-features --features vulkan` sur
`dockcraft-layer-host`) : seules `libwayland-client` et `libvulkan.so.1` sont nécessaires côté Wayland.

## Construction des paquets

Les dépendances ci-dessus n'ont de sens que si le binaire contient l'hôte layer-shell, donc **les paquets Linux se construisent avec
`--features wayland`** (feature de `dockcraft`, qui active `dockcraft-platform/wayland` et `dockcraft-layer-host`).
`.github/workflows/release.yml` (job Linux, conteneur Ubuntu 22.04) fait :

```bash
cargo build --release --locked --features wayland
cargo deb -p dockcraft --no-build
cargo generate-rpm -p crates/dockcraft
rpm -qpR target/generate-rpm/*.rpm        # dépendances du .rpm, affichées dans le journal
```

`libvulkan-dev`, `libwayland-dev` et `rpm` sont installés dans le conteneur (`rpm` sert uniquement à `rpm -qpR`). Les commandes locales
équivalentes sont dans [`PACKAGING.md`](PACKAGING.md). Le job Windows (`.msi`, `.zip`) ne compile pas l'hôte Wayland : voir `PACKAGING.md`.

Noms Debian vérifiés (`dpkg -S`, Ubuntu 24.04) ; noms Fedora/openSUSE et syntaxe `generate-rpm` **non vérifiés ici** (pas de
dnf/zypper/cargo-generate-rpm) : relire la sortie de `rpm -qpR` dans le journal de la release, ou la lancer sur le paquet construit.
Si une autre partie du workspace lie `libwayland-client` (feature `dlopen` de wayland-sys non unifiée), elle réapparaîtra
dans `$auto` sans conflit.
