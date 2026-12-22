# Names the scripts share. Source it, do not run it:
#   source "$(dirname "${BASH_SOURCE[0]}")/names.sh"
# It only sets shell variables (nothing is exported).

# The terminal's own names (its identity comes from the upstream patch "Call
# the build ZischT"). Scripts take them from here only.
TERMINAL_BIN_NAME=zischt                   # binary under /target/release
TERMINAL_TOKEN_VAR=ZISCHT_TOKEN            # variable the terminal reads the server token from
TERMINAL_HOME_DIR=.zischt                  # its directory under $HOME (.mcp.json)
TERMINAL_XDG_NAME=zischt                   # its directory under the XDG config/state/data/cache dirs
TERMINAL_APP_ID=org.zischt.ZischT          # application id
TERMINAL_LOG_NAME=zischt.log               # its log file under the XDG state dir
TERMINAL_WM_CLASS='^org\.zischt\.ZischT$'  # xdotool --class pattern (regex, case-insensitive) for its window

# The build container. The two volumes are internal build-cache names that
# only these scripts use: they keep their old names because docker cannot
# rename a volume and the target volume (about 37 GB) does not fit on the
# disk a second time. To move to new names: create the volumes, copy the
# contents across (docker run --rm -v old:/from -v new:/to IMAGE cp -a
# /from/. /to/) and change these two lines.
BUILD_IMAGE=zischt-build
BUILD_CARGO_VOLUME=warp-local-cargo
BUILD_TARGET_VOLUME=warp-local-target
# The Debian container that builds the .deb and .rpm packages, and its own
# build output (the crates' sources are shared through the cargo volume).
BUILD_IMAGE_DEB=zischt-build-deb
BUILD_TARGET_VOLUME_DEB=zischt-build-deb-target
