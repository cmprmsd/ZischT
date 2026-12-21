# Names the scripts share. Source it, do not run it:
#   source "$(dirname "${BASH_SOURCE[0]}")/names.sh"
# It only sets shell variables (nothing is exported).

# The terminal's own names, as the current terminal build has them. The
# terminal keeps its warp-local identity until Task 2 of the ZischT rename
# plan (docs/superpowers/plans/2026-12-21-zischt-rename.md); that task changes
# this block and nothing else in the scripts.
TERMINAL_BIN_NAME=warp-oss                 # binary under /target/release
TERMINAL_TOKEN_VAR=WARP_LOCAL_TOKEN        # variable the terminal reads the server token from
TERMINAL_HOME_DIR=.warp-local              # its directory under $HOME (.mcp.json)
TERMINAL_XDG_NAME=warp-terminal-local      # its directory under the XDG config/state/data/cache dirs
TERMINAL_APP_ID=org.warplocal.WarpLocal    # application id
TERMINAL_LOG_NAME=warp-local.log           # its log file under the XDG state dir
TERMINAL_WM_CLASS=warp                     # xdotool --class pattern (case-insensitive) for its window

# The build container. The two volumes are internal build-cache names that
# only these scripts use: they keep their old names because docker cannot
# rename a volume and the target volume (about 37 GB) does not fit on the
# disk a second time. To move to new names: create the volumes, copy the
# contents across (docker run --rm -v old:/from -v new:/to IMAGE cp -a
# /from/. /to/) and change these two lines.
BUILD_IMAGE=zischt-build
BUILD_CARGO_VOLUME=warp-local-cargo
BUILD_TARGET_VOLUME=warp-local-target
