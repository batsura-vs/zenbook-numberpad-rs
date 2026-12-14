#!/usr/bin/env bash
set -euo pipefail

project=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
target=x86_64-unknown-linux-musl

cargo build --release --locked --target "$target" --manifest-path "$project/Cargo.toml"
version=$(cargo pkgid --manifest-path "$project/Cargo.toml")
version=${version##*#}
version=${version##*@}
name="zenbook-numberpad-$version-linux-x86_64"
binary="$project/target/$target/release/zenbook-numberpad"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$name/bin" "$stage/$name/packaging" "$project/dist"
install -m755 "$binary" "$stage/$name/bin/"
install -m755 "$project/packaging/install.sh" "$stage/$name/packaging/"
install -m644 "$project/packaging/70-zenbook-numberpad.rules" "$project/packaging/zenbook-numberpad.service" "$stage/$name/packaging/"
install -m644 "$project/README.md" "$project/LICENSE" "$stage/$name/"

archive="$project/dist/$name.tar.gz"
tar --create --directory "$stage" \
    --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${SOURCE_DATE_EPOCH:-0}" \
    "$name" | gzip --no-name --best > "$archive"
(cd "$project/dist" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
printf '%s\n' "$archive" "$archive.sha256"
