#!/bin/sh
# Builds dist/: static binary tarball and a .deb. Needs the musl target:
#   rustup target add x86_64-unknown-linux-musl
set -e
cd "$(dirname "$0")/.."
v=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --target x86_64-unknown-linux-musl
bin=target/x86_64-unknown-linux-musl/release/wattlite
rm -rf dist && mkdir -p dist
t=dist/wattlite-$v
mkdir -p $t
cp $bin packaging/wattlite.service packaging/install.sh packaging/uninstall.sh README.md LICENSE $t/
tar -C dist -czf dist/wattlite-$v-linux-x86_64.tar.gz wattlite-$v
rm -rf $t
d=dist/deb
mkdir -p $d/DEBIAN $d/usr/bin $d/lib/systemd/system $d/usr/share/doc/wattlite
install -m755 $bin $d/usr/bin/wattlite
install -m644 packaging/wattlite.service $d/lib/systemd/system/wattlite.service
install -m644 README.md LICENSE $d/usr/share/doc/wattlite/
cat > $d/DEBIAN/control <<CTL
Package: wattlite
Version: $v
Architecture: amd64
Maintainer: Sharkjpg
Section: utils
Priority: optional
Description: Tiny Linux PC power meter: watts, kWh and cost
 Reads RAPL and GPU power sensors, models the rest and the PSU loss, and keeps
 daily and monthly totals. Headless service plus a terminal UI.
CTL
cat > $d/DEBIAN/postinst <<'PI'
#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  systemctl enable --now wattlite.service || true
fi
PI
cat > $d/DEBIAN/prerm <<'PR'
#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then
  systemctl disable --now wattlite.service || true
fi
PR
chmod 755 $d/DEBIAN/postinst $d/DEBIAN/prerm
dpkg-deb --root-owner-group --build $d dist/wattlite_${v}_amd64.deb >/dev/null
rm -rf $d
cd dist && sha256sum * > SHA256SUMS && ls -la
