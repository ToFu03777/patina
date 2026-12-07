#!/usr/bin/env bash
# Baut Patina-Pakete für möglichst viele Linux-Systeme nach dist/:
#   patina-<ver>-x86_64.pkg.tar.zst   Arch, CachyOS, Manjaro, EndeavourOS (pacman -U)
#   patina_<ver>_amd64.deb            Debian 11+, Ubuntu 20.04+, Mint, Pop!_OS (apt install ./…)
#   patina-<ver>-1.x86_64.rpm         Fedora, openSUSE, RHEL/Alma/Rocky 9 (dnf/zypper install ./…)
#   patina-<ver>-x86_64-linux.tar.gz  alle anderen (./install.sh)
# Das Programm wird in Debian 11 gebaut (glibc 2.31) und läuft damit auf allen Systemen mit glibc ≥ 2.30.
# Voraussetzungen: docker; für das Arch-Paket zusätzlich makepkg.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
VER=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
DIST=$ROOT/dist
STAGE=$DIST/stage
CARGO_CACHE=${CARGO_CACHE:-$HOME/.cache/dm-cargo}
mkdir -p "$CARGO_CACHE"
rm -rf "$DIST"
mkdir -p "$STAGE"

echo "== Programm bauen (Debian 11, glibc 2.31)"
docker run --rm -u "$(id -u):$(id -g)" -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/app/target/compat \
    -v "$CARGO_CACHE":/cargo -v "$ROOT":/app -w /app rust:1-bullseye cargo build --release --locked
BIN=$ROOT/target/compat/release/patina

echo "== Dateibaum"
install -Dm755 "$BIN" "$STAGE/usr/bin/patina"
install -Dm644 assets/patina.desktop "$STAGE/usr/share/applications/patina.desktop"
for s in 16 24 32 48 64 128 256 512; do
    install -Dm644 "assets/patina-logo/png/patina-$s.png" "$STAGE/usr/share/icons/hicolor/${s}x${s}/apps/patina.png"
done
install -Dm644 assets/patina-logo/patina-icon.svg "$STAGE/usr/share/icons/hicolor/scalable/apps/patina.svg"
install -Dm644 LICENSE "$STAGE/usr/share/licenses/patina/LICENSE"
install -Dm644 assets/fonts/LICENSE-phosphor.txt "$STAGE/usr/share/licenses/patina/LICENSE-phosphor.txt"
install -Dm644 README.md "$STAGE/usr/share/doc/patina/README.md"

# Bibliotheken, die winit/glow zur Laufzeit per dlopen laden, und optionale Werkzeuge
DESC="Schneller Dateimanager mit Tags, Inhaltssuche, Vorschaubildern und Automatisierungen"

echo "== Universal-Archiv"
TGZ=patina-$VER-x86_64-linux
mkdir -p "$DIST/$TGZ"
cp -a "$STAGE/usr" "$DIST/$TGZ/"
install -m755 packaging/install.sh "$DIST/$TGZ/install.sh"
tar -C "$DIST" --owner=0 --group=0 -czf "$DIST/$TGZ.tar.gz" "$TGZ"
rm -rf "${DIST:?}/$TGZ"

echo "== .deb und .rpm"
docker run --rm -v "$DIST":/dist -v "$ROOT/packaging":/pkg:ro -e VER="$VER" -e DESC="$DESC" \
    -e UID_="$(id -u)" -e GID_="$(id -g)" debian:bookworm-slim bash -euc '
    apt-get update -qq && apt-get install -y -qq rpm >/dev/null
    # --- deb
    D=/tmp/deb; cp -a /dist/stage $D; mkdir -p $D/DEBIAN
    SIZE=$(du -sk $D/usr | cut -f1)
    cat > $D/DEBIAN/control <<EOF
Package: patina
Version: $VER
Architecture: amd64
Maintainer: Patina <patina@localhost>
Installed-Size: $SIZE
Section: utils
Priority: optional
Depends: libc6 (>= 2.30), libgcc-s1, libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6, libwayland-client0
Recommends: libarchive-tools, poppler-utils, ffmpegthumbnailer, librsvg2-bin, bubblewrap, udisks2, avahi-utils, xdg-utils
Suggests: kio-fuse, konsole
Description: $DESC
 Tabs, Drag & Drop, Farb-Tags, Echtzeitsuche in Namen und Inhalten
 (auch PDF und Office), Vorschaubilder, Packen/Entpacken, Geräte und
 Netzwerk, Automatisierungen und Farbschemata.
EOF
    dpkg-deb --root-owner-group -Zxz --build $D /dist/patina_${VER}_amd64.deb >/dev/null
    # --- rpm
    mkdir -p /tmp/rpm/SPECS
    sed -e "s/@VER@/$VER/g" -e "s|@DESC@|$DESC|g" /pkg/patina.spec > /tmp/rpm/SPECS/patina.spec
    rpmbuild -bb --quiet --define "_topdir /tmp/rpm" --define "stage /dist/stage" /tmp/rpm/SPECS/patina.spec
    cp /tmp/rpm/RPMS/x86_64/*.rpm /dist/
    chown "$UID_:$GID_" /dist/*.deb /dist/*.rpm
'

echo "== Arch/CachyOS"
mkdir -p "$DIST/arch"
cp "$DIST/$TGZ.tar.gz" "$DIST/arch/"
sed -e "s/@VER@/$VER/g" -e "s|@DESC@|$DESC|g" packaging/PKGBUILD.in > "$DIST/arch/PKGBUILD"
(cd "$DIST/arch" && PKGDEST="$DIST" makepkg -f --cleanbuild --noconfirm >/dev/null)
rm -rf "$DIST/arch" "$STAGE"

echo "== Fertig:"
ls -lh "$DIST"
