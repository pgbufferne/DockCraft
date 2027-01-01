# Packaging and releases / Paquets et publications

**EN** — How DockCraft's installers are built, what they contain, and how a release is published.
**FR** — Comment les installeurs de DockCraft sont construits, ce qu'ils contiennent, et comment publier une version.

## What each package contains / Contenu des paquets

| Package | Installs |
| --- | --- |
| `.deb` | `/usr/bin/dockcraft`, the `.desktop` entry, icons (48, 64, 128, 256 px), `/usr/share/doc/dockcraft/` (`copyright` = GPL v3, `THIRD_PARTY_LICENSES.md`) |
| `.rpm` | the same files, plus `/usr/share/licenses/dockcraft/LICENSE` |
| `.msi` | `Program Files\DockCraft\bin\dockcraft.exe` (added to `PATH` as an optional feature), a Start Menu shortcut, `LICENSE.txt` and `THIRD_PARTY_LICENSES.txt` in `Program Files\DockCraft`, and links in *Apps & features* |
| `.tar.gz` (Linux) | the executable, `LICENSE`, `THIRD_PARTY_LICENSES.md`, `README.md`, `config.example.toml`, the icon, `dockcraft.desktop`, `locales/` |
| `.zip` (Windows) | `dockcraft.exe`, `LICENSE`, `THIRD_PARTY_LICENSES.md`, `README.md`, `config.example.toml`, the icon, `locales/` |

**EN** — The Linux binary is built with `--features wayland` (X11, GNOME and Wayland backends). English and French are embedded in every binary. The `.deb`, `.rpm` and `.msi` do not install `locales/`: for German or Spanish, copy `de.toml` / `es.toml` into `<config dir>/dockcraft/locales/` (`~/.config` on Linux, `%APPDATA%` on Windows). No package installs the GNOME Shell extension (`Gnome/`).
**FR** — Le binaire Linux est compilé avec `--features wayland` (backends X11, GNOME et Wayland). L'anglais et le français sont embarqués dans tous les binaires. Les paquets `.deb`, `.rpm` et `.msi` n'installent pas `locales/` : pour l'allemand ou l'espagnol, copiez `de.toml` / `es.toml` dans `<dossier de configuration>/dockcraft/locales/` (`~/.config` sous Linux, `%APPDATA%` sous Windows). Aucun paquet n'installe l'extension GNOME Shell (`Gnome/`).

**Runtime libraries / Bibliothèques d'exécution (Linux).** The executable loads OpenGL/X11 libraries when it starts (`dlopen`), so the package manager does not detect them by itself. They are declared by hand:

- `.deb` (`[package.metadata.deb]` in `crates/dockcraft/Cargo.toml`): `libgl1`, `libegl1`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libx11-6`, `libx11-xcb1`, `libxcursor1`, `libxi6`, `libxrender1`, `libxcb1`, plus the Wayland host's `libwayland-client0`, `libwayland-egl1`, `libvulkan1` (and `libgl1-mesa-dri`, `mesa-vulkan-drivers`, `adwaita-icon-theme` as recommendations). The Wayland libraries are listed in `docs/PACKAGING-WAYLAND.md`.
- `.rpm` (`[package.metadata.generate-rpm.requires]`): the same libraries by file name (`libEGL.so.1()(64bit)`, `libwayland-client.so.0()(64bit)`, `libvulkan.so.1()(64bit)`…), which works on Fedora and openSUSE.

If you add a dependency that loads another library at run time, update both lists.

## Build locally / Construire en local

```bash
# Before any release: refresh the licenses of the embedded libraries
python3 tools/gen-third-party-licenses.py

# Linux .deb  (cargo install --locked cargo-deb) -- built with the Wayland host, like the release workflow
cargo build --release --features wayland
cargo deb -p dockcraft --no-build           # -> target/debian/dockcraft_<version>-1_amd64.deb
dpkg -c target/debian/*.deb                 # list the contents
dpkg -I target/debian/*.deb                 # dependencies

# Linux .rpm  (cargo install --locked cargo-generate-rpm)
cargo build --release --features wayland
cargo generate-rpm -p crates/dockcraft      # -> target/generate-rpm/*.rpm
rpm -qpl target/generate-rpm/*.rpm          # contents
rpm -qpR target/generate-rpm/*.rpm          # requirements

# Windows .msi  (cargo install --locked cargo-wix; needs the WiX Toolset v3)
cargo build --release -p dockcraft        # -p: the Wayland host (dockcraft-layer-host) does not build on Windows
cargo wix -p dockcraft --no-build --nocapture   # -> target\wix\*.msi
```

The installer definition is `crates/dockcraft/wix/main.wxs`. Keep it ASCII (it is declared `windows-1252`).

A `.deb` built on your machine requires your machine's glibc or newer. The release workflow builds on Ubuntu 22.04, which keeps the packages installable on older distributions.

## Publish a release / Publier une version

1. Set the new version in the workspace `Cargo.toml`, refresh the lock file (`cargo update -w`), then run `python3 tools/gen-third-party-licenses.py` and commit.
2. Create and push the tag: `git tag v0.4.4 && git push origin v0.4.4`.
3. `.github/workflows/release.yml` builds the Linux and Windows packages and attaches them to a GitHub release with a `SHA256SUMS.txt` file. It stops if the tag does not match the crate version, or if `THIRD_PARTY_LICENSES.md` is out of date.

`.github/workflows/ci.yml` runs on every push and pull request: formatting, clippy (`-D warnings`), the tests (the X11 integration test runs under Xvfb), the license file, and the website CSS.

## Known limits / Limites connues

- **FR** — L'installeur Windows n'est pas signé : Windows SmartScreen affichera un avertissement au premier lancement. Une signature (certificat de signature de code) est nécessaire pour l'éviter.
- **FR** — Une mise à jour de l'installeur pendant que le Dock tourne peut demander de fermer l'application ou de redémarrer : fermez d'abord le Dock (`dockcraft --quit`).
- **EN** — The Windows installer is not code-signed: Windows SmartScreen shows a warning the first time it runs.
- **EN** — Upgrading while the dock is running may ask to close the application or to restart: quit it first (`dockcraft --quit`).
