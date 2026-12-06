#!/usr/bin/env bash
# Build the Linux release archive into dist/.
#
#   packaging/build-linux-tarball.sh               build, then pack
#   packaging/build-linux-tarball.sh --skip-build  pack the binary that is there
#
# The result is dist/Formant-<version>-linux-x86_64.tar.gz and a .sha256 file.
# The binary links to the glibc and the PipeWire of the build machine, so the
# release build runs on an old distribution (see .github/workflows/release.yml).
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
if [ -z "$version" ]; then
    echo "Could not read the version from Cargo.toml" >&2
    exit 1
fi

name="Formant-$version-linux-x86_64"
stage="dist/$name"

if [ "${1:-}" != "--skip-build" ]; then
    cargo build --release --locked -p formant
fi

rm -rf "$stage" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256"
mkdir -p "$stage"

install -m755 target/release/formant "$stage/formant"
strip "$stage/formant"
install -m755 packaging/linux/install.sh "$stage/install.sh"
install -m755 packaging/linux/uninstall.sh "$stage/uninstall.sh"
install -m644 packaging/linux/formant.desktop "$stage/formant.desktop"
install -m644 packaging/linux/formant.png "$stage/formant.png"
install -m644 LICENSE README.md THIRD-PARTY-NOTICES.md CHANGELOG.md "$stage/"

tar -C dist --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")

echo "Wrote dist/$name.tar.gz ($(du -h "dist/$name.tar.gz" | cut -f1))"
