#!/usr/bin/env bash
# Installe et active l'extension GNOME Shell « DockCraft Bridge » pour l'utilisateur courant.
# Installs and enables the "DockCraft Bridge" GNOME Shell extension for the current user.
#
#   Gnome/install-gnome-bridge.sh [--no-enable] [--uninstall] [-h|--help]
set -euo pipefail

UUID="dockcraft-bridge@dockcraft.local"
# extension.js et metadata.json sont à côté de ce script (dépôt et archive .tar.gz).
SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"
TESTED_MAJORS="46 47 48"

case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in fr*) FR=1 ;; *) FR=0 ;; esac
say() { if [ "$FR" = 1 ]; then printf '%s\n' "$1"; else printf '%s\n' "$2"; fi; }
warn() { say "$1" "$2" >&2; }

usage() {
    say "Usage : $0 [--no-enable] [--uninstall]
  (sans option)  copie l'extension dans $DEST puis l'active
  --no-enable    copie seulement
  --uninstall    désactive et supprime l'extension" \
        "Usage: $0 [--no-enable] [--uninstall]
  (no option)    copy the extension to $DEST, then enable it
  --no-enable    copy only
  --uninstall    disable and remove the extension"
}

ACTION=install ENABLE=1
for arg in "$@"; do
    case "$arg" in
        --no-enable) ENABLE=0 ;;
        --uninstall) ACTION=uninstall ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done

# Liste « enabled-extensions » de GNOME Shell (dconf) : sert de repli quand le Shell
# ne connaît pas encore l'extension (Wayland : découverte à la prochaine session).
list_get() { gsettings get org.gnome.shell enabled-extensions 2>/dev/null || true; }
list_add() {
    local cur; cur="$(list_get)"
    [ -n "$cur" ] || return 1
    case "$cur" in *"'$UUID'"*) return 0 ;; esac
    case "$cur" in
        "@as []"|"[]") gsettings set org.gnome.shell enabled-extensions "['$UUID']" ;;
        *) gsettings set org.gnome.shell enabled-extensions "${cur%]}, '$UUID']" ;;
    esac
}
list_remove() {
    local cur new; cur="$(list_get)"
    case "$cur" in *"'$UUID'"*) ;; *) return 0 ;; esac
    new="$(printf '%s' "$cur" | sed -e "s/, '$UUID'//" -e "s/'$UUID', //" -e "s/'$UUID'//")"
    gsettings set org.gnome.shell enabled-extensions "$new"
}

if [ "$ACTION" = uninstall ]; then
    command -v gnome-extensions >/dev/null 2>&1 && gnome-extensions disable "$UUID" 2>/dev/null || true
    command -v gsettings >/dev/null 2>&1 && list_remove || true
    rm -rf "$DEST"
    say "Extension supprimée ($DEST)." "Extension removed ($DEST)."
    exit 0
fi

for f in extension.js metadata.json; do
    [ -f "$SRC/$f" ] || { warn "Fichier introuvable : $SRC/$f" "Missing file: $SRC/$f"; exit 1; }
done

# Version de GNOME Shell : metadata.json n'en annonce que quelques-unes.
if command -v gnome-shell >/dev/null 2>&1; then
    ver="$(gnome-shell --version 2>/dev/null || true)"
    major="$(printf '%s' "$ver" | grep -oE '[0-9]+' | head -n1 || true)"
    case " $TESTED_MAJORS " in
        *" $major "*) [ "$major" = 46 ] || warn "GNOME Shell $major : déclaré mais non testé (seul 46 l'est)." "GNOME Shell $major: declared but untested (only 46 is)." ;;
        *) warn "GNOME Shell « ${ver:-inconnu} » : hors de shell-version ($TESTED_MAJORS), le Shell refusera l'extension." \
                "GNOME Shell '${ver:-unknown}': outside shell-version ($TESTED_MAJORS), the Shell will reject the extension." ;;
    esac
else
    warn "gnome-shell introuvable : installation des fichiers seulement." "gnome-shell not found: copying files only."
fi

rm -rf "$DEST"
mkdir -p "$DEST"
install -m 0644 "$SRC/extension.js" "$SRC/metadata.json" "$DEST/"
say "Extension copiée dans $DEST" "Extension copied to $DEST"

[ "$ENABLE" = 1 ] || exit 0

if command -v gnome-extensions >/dev/null 2>&1 && gnome-extensions enable "$UUID" 2>/dev/null; then
    say "Extension activée." "Extension enabled."
elif command -v gsettings >/dev/null 2>&1 && list_add; then
    say "Le Shell ne connaît pas encore l'extension : elle est inscrite dans enabled-extensions et s'activera à la prochaine ouverture de session (Wayland : déconnexion / reconnexion ; X11 : Alt+F2, r)." \
        "The Shell does not know the extension yet: it is listed in enabled-extensions and will turn on at your next login (Wayland: log out and back in; X11: Alt+F2, r)."
else
    warn "Activation impossible automatiquement. Après reconnexion : gnome-extensions enable $UUID" \
         "Could not enable automatically. After logging back in: gnome-extensions enable $UUID"
    exit 1
fi

if command -v gdbus >/dev/null 2>&1 && gdbus call --session --dest org.dockcraft.Shell \
        --object-path /org/dockcraft/Shell --method org.dockcraft.Shell1.ListWindows >/dev/null 2>&1; then
    say "Pont actif : org.dockcraft.Shell répond sur le bus de session." "Bridge is live: org.dockcraft.Shell answers on the session bus."
else
    say "Test D-Bus : pas encore de réponse (normal avant la reconnexion sous Wayland)." "D-Bus check: no answer yet (expected before re-login on Wayland)."
fi
