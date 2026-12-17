#!/usr/bin/env bash
# sway headless + Vulkan logiciel (lavapipe) + grim : vérifie que egui dessine réellement dans la surface layer-shell.
# Prérequis : sway, mesa-vulkan-drivers, grim.
set -euo pipefail
XDG_RUNTIME_DIR="$(mktemp -d)"; chmod 700 "$XDG_RUNTIME_DIR"; export XDG_RUNTIME_DIR
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
export VK_ICD_FILENAMES="${VK_ICD_FILENAMES:-/usr/share/vulkan/icd.d/lvp_icd.json}"
cfg="$(mktemp)"; export OUTPUT_SCALE="${OUTPUT_SCALE:-1}"
echo "output HEADLESS-1 resolution 1920x1080 scale $OUTPUT_SCALE" > "$cfg"
WAYLAND_DISPLAY='' sway -c "$cfg" >/tmp/sway-host.log 2>&1 &
SWAY=$!; trap 'kill $SWAY 2>/dev/null || true' EXIT
# Attend la socket du compositeur (le fichier .lock ne compte pas).
WAYLAND_DISPLAY=''
for _ in $(seq 50); do
  for s in "$XDG_RUNTIME_DIR"/wayland-*; do
    [ -S "$s" ] && WAYLAND_DISPLAY="$(basename "$s")" && break
  done
  [ -n "$WAYLAND_DISPLAY" ] && break
  sleep 0.1
done
[ -n "$WAYLAND_DISPLAY" ] || { echo "ÉCHEC : le compositeur n'a créé aucune socket Wayland (journal : /tmp/sway-host.log)" >&2; exit 1; }
export WAYLAND_DISPLAY
log="$(mktemp)"
out="$(mktemp)"
WAYLAND_DEBUG=1 cargo test -p dockcraft-layer-host --test host_smoke -- --nocapture "$@" >"$out" 2>"$log" || { cat "$out"; tail -30 "$log" >&2; exit 1; }
grep -E "^test |test result" "$out" || true
# Curseur : la trace du protocole doit montrer la forme « pointer » (4) puis « text » (9) envoyées au compositeur
# (wp_cursor_shape_v1) ou, à défaut, un `wl_pointer.set_cursor` (repli thème wl_cursor).
if grep -qE "wp_cursor_shape_device_v1@[0-9]+\.set_shape\([0-9]+, 4\)" "$log" && grep -qE "wp_cursor_shape_device_v1@[0-9]+\.set_shape\([0-9]+, 9\)" "$log"; then
  echo "curseur OK : wp_cursor_shape_v1 (pointer puis text)"
elif grep -qE "wl_pointer@[0-9]+\.set_cursor\([0-9]+, wl_surface" "$log"; then
  echo "curseur OK : repli wl_cursor (cursor-shape absent)"
else
  echo "ÉCHEC curseur : aucune requête set_shape / set_cursor dans la trace" >&2; grep -E "set_shape|set_cursor" "$log" | head >&2; exit 1
fi

# `set_rectangle` : coordonnées locales à la surface du dock, en unités logiques (échelle fractionnaire incluse).
read -r _ x y w h < <(grep -o "EXPECT_SET_RECTANGLE.*" "$out" | head -1) \
  || { echo "ÉCHEC : le test n'a pas affiché EXPECT_SET_RECTANGLE (sortie du test ci-dessous)" >&2; cat "$out" >&2; exit 1; }
if grep -qE "zwlr_foreign_toplevel_handle_v1@[0-9]+\.set_rectangle\(wl_surface@[0-9]+, $x, $y, $w, $h\)" "$log"; then
  echo "set_rectangle OK : ($x, $y, $w, $h) à l'échelle $OUTPUT_SCALE"
else
  echo "ÉCHEC set_rectangle : attendu ($x, $y, $w, $h)" >&2; grep set_rectangle "$log" | head >&2; exit 1
fi

# `wl_region.add` : coordonnées LOCALES logiques (pixels physiques locaux ÷ échelle), jamais négatives.
read -r _ rx ry rw rh < <(grep -o "EXPECT_INPUT_REGION.*" "$out" | head -1)
if grep -qE "wl_region@[0-9]+\.add\($rx, $ry, $rw, $rh\)" "$log"; then
  echo "région d'entrée OK : wl_region.add($rx, $ry, $rw, $rh) à l'échelle $OUTPUT_SCALE"
else
  echo "ÉCHEC région d'entrée : attendu wl_region.add($rx, $ry, $rw, $rh)" >&2; grep "wl_region@.*add(" "$log" | head -5 >&2; exit 1
fi
