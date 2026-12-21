#!/usr/bin/env bash
# Save a screenshot of the virtual display. Usage: ui-shot.sh <name>
set -euo pipefail
out="${ZISCHT_OUT:-/work/build}"
xwd -root -silent | convert xwd:- "png:$out/${1:?name}.png"
