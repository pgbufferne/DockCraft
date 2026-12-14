#!/usr/bin/env bash
# Mesure l'empreinte de dockcraft-layer-host : taille du binaire release (strippé) + RSS au repos, pour
# chaque combinaison de features. Compositeur : sway headless ; GPU : Vulkan logiciel (lavapipe) si absent.
# Usage : scripts/footprint.sh "vulkan,gles" "vulkan" "gles"
set -euo pipefail
export XDG_RUNTIME_DIR="$(mktemp -d)"; chmod 700 "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
export VK_ICD_FILENAMES="${VK_ICD_FILENAMES:-/usr/share/vulkan/icd.d/lvp_icd.json}"
cfg="$(mktemp)"; echo "output HEADLESS-1 resolution 1920x1080 scale 1" > "$cfg"
WAYLAND_DISPLAY= sway -c "$cfg" >/tmp/sway-fp.log 2>&1 &
SWAY=$!; trap 'kill $SWAY 2>/dev/null || true' EXIT
for _ in $(seq 50); do ls "$XDG_RUNTIME_DIR"/wayland-* >/dev/null 2>&1 && break; sleep 0.1; done
export WAYLAND_DISPLAY="$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-* | grep -v lock | head -1)")"
mkdir -p /tmp/fp
for feats in "$@"; do
  cargo build --release -q -p dockcraft-layer-host --example idle --no-default-features --features "$feats"
  bin=target/release/examples/idle; cp "$bin" "/tmp/fp/idle-$feats"
  echo "### features = $feats : binaire $(stat -c %s "$bin" | awk '{printf "%.2f MiB", $1/1048576}')"
  "$bin" 3 2>/dev/null
done
