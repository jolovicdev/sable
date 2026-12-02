#!/usr/bin/env bash
# Builds release tar.gz, .deb package, and SHA256SUMS into dist/.
# Usage: tools/package-release.sh <version> [target]
set -euo pipefail

version="${1:?usage: $0 <version> [target]}"
version="${version#v}"
target="${2:-x86_64-unknown-linux-gnu}"
arch="$(uname -m)"
case "$target" in
  x86_64-*)  deb_arch="amd64"; tar_arch="x86_64-linux-gnu" ;;
  aarch64-*) deb_arch="arm64"; tar_arch="aarch64-linux-gnu" ;;
  *)         deb_arch="$arch"; tar_arch="$target" ;;
esac

cargo build --release --target "$target" -p sable-ui -p sable-daemon -p sable-cli
if rustup component list --installed 2>/dev/null | grep -q '^rust-src'; then
  TARGET="$target" tools/build-shim.sh
else
  cargo build --profile shim --target "$target" -p sable-shim
fi

rel="target/$target/release"
shim="target/$target/shim/sable-shim"
dist="dist"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$dist"

# --- Tarball ---
pkg="sable-${version}-${tar_arch}"
root="$stage/$pkg"
install -Dm755 "$rel/sable" "$rel/sabled" "$rel/sable-cli" "$shim" -t "$root/bin"
install -Dm644 assets/desktop/dev.sable.Launcher.desktop -t "$root/share/applications"
install -Dm644 assets/icons/dev.sable.Launcher.svg "$root/share/icons/hicolor/scalable/apps/dev.sable.Launcher.svg"
install -Dm644 assets/icons/dev.sable.Launcher.png "$root/share/icons/hicolor/128x128/apps/dev.sable.Launcher.png"
install -Dm644 assets/icons/dev.sable.Launcher-512.png "$root/share/icons/hicolor/512x512/apps/dev.sable.Launcher.png"
install -Dm644 assets/metainfo/dev.sable.Launcher.metainfo.xml -t "$root/share/metainfo"
install -Dm644 assets/systemd/sabled.service assets/systemd/sabled.socket -t "$root/lib/systemd/user"
install -Dm644 LICENSE README.md -t "$root"

cat > "$root/install.sh" <<'EOF'
#!/usr/bin/env sh
set -eu
prefix="${PREFIX:-$HOME/.local}"
dir="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
install -Dm755 "$dir"/bin/sable "$dir"/bin/sabled "$dir"/bin/sable-cli "$dir"/bin/sable-shim -t "$prefix/bin"
install -Dm644 "$dir/share/applications/dev.sable.Launcher.desktop" -t "$prefix/share/applications"
install -Dm644 "$dir/share/icons/hicolor/scalable/apps/dev.sable.Launcher.svg" \
  "$prefix/share/icons/hicolor/scalable/apps/dev.sable.Launcher.svg"
install -Dm644 "$dir/share/icons/hicolor/128x128/apps/dev.sable.Launcher.png" \
  "$prefix/share/icons/hicolor/128x128/apps/dev.sable.Launcher.png"
install -Dm644 "$dir/share/icons/hicolor/512x512/apps/dev.sable.Launcher.png" \
  "$prefix/share/icons/hicolor/512x512/apps/dev.sable.Launcher.png"
install -Dm644 "$dir/share/metainfo/dev.sable.Launcher.metainfo.xml" -t "$prefix/share/metainfo"
echo "Installed Sable to $prefix"
EOF
chmod 755 "$root/install.sh"
tar -C "$stage" -czf "$dist/${pkg}.tar.gz" "$pkg"
artifacts=("${pkg}.tar.gz")

# --- Debian package ---
if command -v dpkg-deb >/dev/null 2>&1; then
  deb="$stage/deb"
  install -Dm755 "$rel/sable" "$rel/sabled" "$rel/sable-cli" "$shim" -t "$deb/usr/bin"
  install -Dm644 assets/desktop/dev.sable.Launcher.desktop -t "$deb/usr/share/applications"
  install -Dm644 assets/icons/dev.sable.Launcher.svg "$deb/usr/share/icons/hicolor/scalable/apps/dev.sable.Launcher.svg"
  install -Dm644 assets/icons/dev.sable.Launcher.png "$deb/usr/share/icons/hicolor/128x128/apps/dev.sable.Launcher.png"
  install -Dm644 assets/icons/dev.sable.Launcher-512.png "$deb/usr/share/icons/hicolor/512x512/apps/dev.sable.Launcher.png"
  install -Dm644 assets/metainfo/dev.sable.Launcher.metainfo.xml -t "$deb/usr/share/metainfo"
  install -Dm644 assets/systemd/sabled.service assets/systemd/sabled.socket -t "$deb/usr/lib/systemd/user"
  install -Dm644 LICENSE "$deb/usr/share/doc/sable/copyright"
  mkdir -p "$deb/DEBIAN"
  cat > "$deb/DEBIAN/control" <<EOF
Package: sable
Version: ${version}
Section: games
Priority: optional
Architecture: ${deb_arch}
Depends: libc6, libudev1
Maintainer: Sable Contributors <https://github.com/jolovicdev/sable>
Homepage: https://github.com/jolovicdev/sable
Description: Linux game library manager for Steam, GOG, Epic, Amazon, itch.io, Wine, Proton and emulators
EOF
  dpkg-deb --root-owner-group --build "$deb" "$dist/sable_${version}_${deb_arch}.deb"
  artifacts+=("sable_${version}_${deb_arch}.deb")
else
  echo "dpkg-deb not found; skipping the .deb package" >&2
fi

# Only this run's artifacts: dist/ may still hold packages of earlier versions.
(cd "$dist" && sha256sum "${artifacts[@]}" > SHA256SUMS)
ls -lh "$dist"
