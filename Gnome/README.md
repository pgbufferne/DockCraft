# DockCraft Bridge — extension GNOME Shell / GNOME Shell extension

**Français** · [English](#english)

## Français

GNOME n'expose ni `wlr-layer-shell` ni `wlr-foreign-toplevel-management` : une application ne peut donc pas lister les fenêtres des autres sous Wayland. Cette extension tourne **dans** GNOME Shell et publie sur le bus de session (D-Bus) ce dont DockCraft a besoin : la liste des fenêtres (Wayland et X11), leur activation, leur minimisation, leur fermeture et la géométrie de la fenêtre active.

- Nom D-Bus : `org.dockcraft.Shell` — objet `/org/dockcraft/Shell` — interface `org.dockcraft.Shell1` (`ApiVersion` = 2).
- Référence complète de l'interface et correspondance avec `DesktopBackend` / `WindowInfo` : [`docs/GNOME-BRIDGE.md`](../../../docs/GNOME-BRIDGE.md).

### Versions de GNOME Shell

| Version | État |
| --- | --- |
| 46 (Mutter 46.2, Ubuntu 24.04) | **Testée** (en headless) |
| 47, 48 | Déclarées dans `metadata.json`, **non testées** |
| Autres | Refusées par GNOME Shell (`shell-version`) |

Si vous utilisez 47 ou 48, vos retours sont bienvenus : indiquez la sortie de `gnome-shell --version`.

### Installation (utilisateur)

Depuis la racine du dépôt :

```bash
scripts/install-gnome-bridge.sh          # copie l'extension et l'active
scripts/install-gnome-bridge.sh --no-enable   # copie seulement
scripts/install-gnome-bridge.sh --uninstall   # désactive et supprime
```

Ou à la main :

```bash
cp -r extensions/gnome-shell/dockcraft-bridge@dockcraft.local ~/.local/share/gnome-shell/extensions/
gnome-extensions enable dockcraft-bridge@dockcraft.local
```

> **Sous Wayland, GNOME Shell ne découvre une extension nouvellement installée qu'à la prochaine ouverture de session** : déconnectez-vous puis reconnectez-vous, puis lancez `gnome-extensions enable dockcraft-bridge@dockcraft.local` si le script ne l'a pas déjà inscrite. Sous X11, `Alt+F2`, `r`, `Entrée` recharge le Shell.

### Vérification

```bash
gnome-extensions info dockcraft-bridge@dockcraft.local      # État : ACTIVE

gdbus call --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell \
     --method org.dockcraft.Shell1.ListWindows

# Même chose, JSON lisible :
gdbus call --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell \
     --method org.dockcraft.Shell1.ListWindows \
  | python3 -c "import ast,json,sys; print(json.dumps(json.loads(ast.literal_eval(sys.stdin.read())[0]), indent=2, ensure_ascii=False))"

# Suivre les signaux (WindowsChanged, ActiveGeometryChanged) :
gdbus monitor --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell
```

Actions (l'identifiant `id` vient de `ListWindows`) :

```bash
gdbus call --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell \
     --method org.dockcraft.Shell1.Activate 12345   # aussi Minimize, Close
```

### Dépannage

- `ServiceUnknown` : l'extension n'est pas active. GNOME désactive aussi les extensions pendant le verrouillage de l'écran ; le nom D-Bus disparaît puis revient au déverrouillage.
- Erreurs au chargement : `journalctl --user -b -g dockcraft` ou `journalctl /usr/bin/gnome-shell -b | grep -i dockcraft`.
- `gnome-extensions info` affiche `OUT OF DATE` : la version de GNOME Shell n'est pas dans `shell-version`.

---

## English

GNOME exposes neither `wlr-layer-shell` nor `wlr-foreign-toplevel-management`, so a regular application cannot list other applications' windows under Wayland. This extension runs **inside** GNOME Shell and publishes on the session bus (D-Bus) what DockCraft needs: the window list (Wayland and X11), activate / minimize / close, and the active window's geometry.

- D-Bus name: `org.dockcraft.Shell` — object `/org/dockcraft/Shell` — interface `org.dockcraft.Shell1` (`ApiVersion` = 2).
- Full interface reference and mapping to `DesktopBackend` / `WindowInfo`: [`docs/GNOME-BRIDGE.md`](../../../docs/GNOME-BRIDGE.md).

### GNOME Shell versions

| Version | Status |
| --- | --- |
| 46 (Mutter 46.2, Ubuntu 24.04) | **Tested** (headless) |
| 47, 48 | Declared in `metadata.json`, **untested** |
| Others | Rejected by GNOME Shell (`shell-version`) |

On 47 or 48, feedback is welcome: please include the output of `gnome-shell --version`.

### Install (per user)

From the repository root:

```bash
scripts/install-gnome-bridge.sh          # copy and enable
scripts/install-gnome-bridge.sh --no-enable   # copy only
scripts/install-gnome-bridge.sh --uninstall   # disable and remove
```

Or by hand:

```bash
cp -r extensions/gnome-shell/dockcraft-bridge@dockcraft.local ~/.local/share/gnome-shell/extensions/
gnome-extensions enable dockcraft-bridge@dockcraft.local
```

> **On Wayland, GNOME Shell only discovers a newly installed extension at the next login**: log out and back in, then run `gnome-extensions enable dockcraft-bridge@dockcraft.local` if the script has not already registered it. On X11, `Alt+F2`, `r`, `Enter` reloads the Shell.

### Check it works

```bash
gnome-extensions info dockcraft-bridge@dockcraft.local      # State: ACTIVE

gdbus call --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell \
     --method org.dockcraft.Shell1.ListWindows

# Same, pretty-printed JSON:
gdbus call --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell \
     --method org.dockcraft.Shell1.ListWindows \
  | python3 -c "import ast,json,sys; print(json.dumps(json.loads(ast.literal_eval(sys.stdin.read())[0]), indent=2, ensure_ascii=False))"

# Watch signals (WindowsChanged, ActiveGeometryChanged):
gdbus monitor --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell
```

Actions (`id` comes from `ListWindows`):

```bash
gdbus call --session --dest org.dockcraft.Shell --object-path /org/dockcraft/Shell \
     --method org.dockcraft.Shell1.Activate 12345   # also Minimize, Close
```

### Troubleshooting

- `ServiceUnknown`: the extension is not active. GNOME also disables extensions while the screen is locked; the D-Bus name disappears and comes back on unlock.
- Load errors: `journalctl --user -b -g dockcraft` or `journalctl /usr/bin/gnome-shell -b | grep -i dockcraft`.
- `gnome-extensions info` shows `OUT OF DATE`: the running GNOME Shell version is not listed in `shell-version`.
