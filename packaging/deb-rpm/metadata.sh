# What the .deb and .rpm packages say about themselves, beyond the PKGBUILDs.
# Read by scripts/make-deb-rpm.sh.
#
# Linked libraries are not listed: dpkg-shlibdeps and rpm find them in the
# binary. The terminal also loads libraries at run time (winit, wgpu,
# fontconfig), which neither tool sees; those are named here, by each
# distribution's package names. The rest follows the PKGBUILD's depends and
# optdepends. The names exist on Debian 12 and 13, Ubuntu 24.04 and Fedora 45.

metadata_zischt() {
    binary=opt/zischt/zischt
    # At most 79 characters.
    summary="Terminal with an agent that talks only to your own server (based on Warp)"
    description="ZischT is a build of the open-source Warp terminal without login that talks
only to a server you name, usually zischt-server on the same machine. It is
not affiliated with Warp or Denver Technologies, Inc."
    deb_section=x11
    deb_depends=(
        bzip2 ca-certificates curl fontconfig hicolor-icon-theme xdg-utils xz-utils
        libegl1 libfontconfig1 libwayland-client0 libwayland-egl1 libx11-6 libx11-xcb1
        libxcb1 libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0
    )
    deb_recommends=(adwaita-icon-theme libgl1-mesa-dri libvulkan1 mesa-vulkan-drivers zischt-server)
    deb_suggests=(gnome-keyring kdialog python3 python3-yaml zenity)
    rpm_license='AGPL-3.0-only AND MIT'
    rpm_requires=(
        bash bzip2 ca-certificates curl fontconfig hicolor-icon-theme xdg-utils xz
        libglvnd-egl libwayland-client libwayland-egl libX11 libX11-xcb
        libxcb libXcursor libXi libxkbcommon libxkbcommon-x11
    )
    rpm_recommends=(adwaita-cursor-theme mesa-dri-drivers mesa-vulkan-drivers vulkan-loader zischt-server)
    rpm_suggests=(gnome-keyring kdialog python3 python3-pyyaml zenity)
}

metadata_zischt-server() {
    binary=usr/bin/zischt-server
    summary="Companion server of the ZischT terminal: runs its agent on your providers"
    description="The server the ZischT terminal talks to. It runs on your machine, as a systemd
user service, and sends requests only to the model providers in its config."
    deb_section=net
    # The certificates it checks providers against.
    deb_depends=(ca-certificates)
    deb_recommends=()
    deb_suggests=(zischt)
    rpm_license='AGPL-3.0-only'
    rpm_requires=(ca-certificates)
    rpm_recommends=()
    rpm_suggests=(zischt)
}
