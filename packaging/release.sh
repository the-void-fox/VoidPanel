#!/usr/bin/env bash
# Релиз для любого Linux x86_64: бинарник под glibc 2.28 (cargo-zigbuild — так он
# запускается на дистрибутивах последних лет, а не только на той системе, где собран)
# и архив с udev-правилом, сервисом, ярлыком и примерами.
#
#   nix-shell -p cargo-zigbuild zig --run packaging/release.sh
#
# Готовое — в dist/: архив и его sha256.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
target=x86_64-unknown-linux-gnu
name=voidpanel-$version-x86_64-linux

cargo zigbuild --release --target "$target.2.28"

rm -rf "dist/$name" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256"
mkdir -p "dist/$name/examples"
install -m755 "target/$target/release/voidpanel" "dist/$name/"
cp README.md LICENSE config.example.toml nix/voidpanel.svg \
  packaging/70-voidpanel.rules packaging/voidpanel.service packaging/voidpanel.desktop "dist/$name/"
cp examples/*.rhai "dist/$name/examples/"
tar -C dist -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
echo "dist/$name.tar.gz"
