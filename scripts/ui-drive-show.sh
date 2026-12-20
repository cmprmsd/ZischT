#!/usr/bin/env bash
# Open the Warp Drive panel and take a screenshot (drive-show-panel); with
# UI_DRIVE_OPEN=notebook also open e2e-notebook from the panel
# (drive-show-notebook). Run through WARP_UI_SCRIPT of run-headless.sh.
#   UI_DRIVE_NOTEBOOK  x y of e2e-notebook in the panel (default 113 208, the
#                      third entry after "MCP Servers" and "Rules")
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/ui-drive-lib.sh"
focus_window
open_drive_panel || echo "ui-drive-show: the Drive panel did not open" >&2
shot drive-show-panel
if [[ "${UI_DRIVE_OPEN:-}" == notebook ]]; then
    # shellcheck disable=SC2086
    click ${UI_DRIVE_NOTEBOOK:-113 208}
    # Away from the panel, whose hover card would cover the notebook text.
    xdotool mousemove 1100 300
    sleep 2
    shot drive-show-notebook
fi
