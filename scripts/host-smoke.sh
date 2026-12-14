#!/usr/bin/env bash
# sway headless + Vulkan logiciel (lavapipe) + grim : vérifie que egui dessine réellement dans la surface layer-shell.
# Prérequis : sway, mesa-vulkan-drivers, grim.
set -euo pipefail
export XDG_RUNTIME_DIR="$(mktemp -d)"; chmod 700 "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
cfg="$(mktemp)"; export OUTPUT_SCALE="${OUTPUT_SCALE:-1}"
echo "output HEADLESS-1 resolution 1920x1080 scale $OUTPUT_SCALE" > "$cfg"
WAYLAND_DISPLAY= sway -c "$cfg" >/tmp/sway-host.log 2>&1 &
SWAY=$!; trap 'kill $SWAY 2>/dev/null || true' EXIT
for _ in $(seq 50); do ls "$XDG_RUNTIME_DIR"/wayland-* >/dev/null 2>&1 && break; sleep 0.1; done
export WAYLAND_DISPLAY="$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-* | grep -v lock | head -1)")"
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
read -r _ x y w h < <(grep -o "EXPECT_SET_RECTANGLE.*" "$out" | head -1)
if grep -qE "zwlr_foreign_toplevel_handle_v1@[0-9]+\.set_rectangle\(wl_surface@[0-9]+, $x, $y, $w, $h\)" "$log"; then
  echo "set_rectangle OK : ($x, $y, $w, $h) à l'échelle $OUTPUT_SCALE"
else
  echo "ÉCHEC set_rectangle : attendu ($x, $y, $w, $h)" >&2; grep set_rectangle "$log" | head >&2; exit 1
fi
