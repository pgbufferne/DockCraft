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

Non requises : `libxkbcommon` (feature `xkbcommon` de sctk désactivée ; les modificateurs sont lus en brut depuis
`wl_keyboard`), `libwayland-cursor` (repli de curseur en Rust pur). Les autres `.so` vus sous `strace` (`libX11-xcb`,
`libxcb-*`, `libgbm`, `libgallium`, `libEGL_mesa`, `libGLdispatch`, `libvulkan_lvp`, `libLLVM`…) sont chargés par le **pilote** :
ils viennent des paquets de pilotes, pas de DockCraft.

Pilotes (recommandés) : `mesa-vulkan-drivers`, `libgl1-mesa-dri` + `libegl-mesa0` ; thème de curseur pour le repli
`wl_cursor` (seulement sans `wp_cursor_shape_v1`) : `adwaita-icon-theme`.

## `crates/dockcraft/Cargo.toml`

```toml
[package.metadata.deb]
depends = "$auto, libwayland-client0, libvulkan1, libegl1, libwayland-egl1"
recommends = "mesa-vulkan-drivers, libgl1-mesa-dri, adwaita-icon-theme"

[package.metadata.generate-rpm.requires]
"libwayland-client.so.0()(64bit)" = "*"
"libvulkan.so.1()(64bit)" = "*"
"libEGL.so.1()(64bit)" = "*"
"libwayland-egl.so.1()(64bit)" = "*"
```
Build minimal (`--no-default-features --features vulkan` sur `dockcraft-layer-host`) : seules `libwayland-client` et
`libvulkan.so.1` sont nécessaires. Noms Debian vérifiés (`dpkg -S`, Ubuntu 24.04) ; noms Fedora/openSUSE et syntaxe
`generate-rpm` **non vérifiés ici** (pas de dnf/zypper/cargo-generate-rpm) : confirmer par `rpm -qpR` sur le paquet construit.
Si une autre partie du workspace lie `libwayland-client` (feature `dlopen` de wayland-sys non unifiée), elle réapparaîtra
dans `$auto` sans conflit.
