#!/usr/bin/env bash
# Test de fumée du backend Wayland sous un compositeur wlroots headless.
#   COMPOSITOR=sway  (défaut) : minimisation non exigée (sway ignore `set_minimized`)
#   COMPOSITOR=labwc          : minimisation, restauration et `set_rectangle` exigés
# Prérequis : sway ou labwc, foot.
set -euo pipefail
COMPOSITOR="${COMPOSITOR:-sway}"
XDG_RUNTIME_DIR="$(mktemp -d)"; chmod 700 "$XDG_RUNTIME_DIR"; export XDG_RUNTIME_DIR
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
case "$COMPOSITOR" in
  sway)
    cfg="$(mktemp)"; echo "output HEADLESS-1 resolution 1280x720 scale 1" > "$cfg"
    WAYLAND_DISPLAY='' sway -c "$cfg" >/tmp/wl-smoke-comp.log 2>&1 & ;;
  labwc)
    cfg="$(mktemp -d)"; echo '<?xml version="1.0"?><labwc_config/>' > "$cfg/rc.xml"
    WAYLAND_DISPLAY='' labwc -C "$cfg" >/tmp/wl-smoke-comp.log 2>&1 &
    export EXPECT_MINIMIZE=1 ;;
  *) echo "COMPOSITOR inconnu : $COMPOSITOR" >&2; exit 2 ;;
esac
COMP=$!; trap 'kill $COMP 2>/dev/null || true' EXIT
# Attend la socket du compositeur (le fichier .lock ne compte pas).
WAYLAND_DISPLAY=''
for _ in $(seq 50); do
  for s in "$XDG_RUNTIME_DIR"/wayland-*; do
    [ -S "$s" ] && WAYLAND_DISPLAY="$(basename "$s")" && break
  done
  [ -n "$WAYLAND_DISPLAY" ] && break
  sleep 0.1
done
[ -n "$WAYLAND_DISPLAY" ] || { echo "ÉCHEC : le compositeur n'a créé aucune socket Wayland (journal : /tmp/wl-smoke-comp.log)" >&2; exit 1; }
export WAYLAND_DISPLAY

out="$(mktemp)"; log="$(mktemp)"
WAYLAND_DEBUG=1 cargo test -p dockcraft-platform --features wayland --test wayland_smoke -- --nocapture "$@" >"$out" 2>"$log" || { cat "$out"; tail -30 "$log" >&2; exit 1; }
grep -E "^test |test result|minimisation" "$out" "$log" | sed 's/^[^:]*://' || true

# `set_rectangle` doit arriver au compositeur avec les coordonnées locales logiques attendues.
read -r _ x y w h < <(grep -o "EXPECT_SET_RECTANGLE.*" "$out" | head -1) \
  || { echo "ÉCHEC : le test n'a pas affiché EXPECT_SET_RECTANGLE (sortie du test ci-dessous)" >&2; cat "$out" >&2; exit 1; }
if grep -qE "zwlr_foreign_toplevel_handle_v1@[0-9]+\.set_rectangle\(wl_surface@[0-9]+, $x, $y, $w, $h\)" "$log"; then
  echo "set_rectangle OK : ($x, $y, $w, $h) local à la surface du dock"
else
  echo "ÉCHEC set_rectangle : attendu ($x, $y, $w, $h)" >&2; grep set_rectangle "$log" | head >&2; exit 1
fi
