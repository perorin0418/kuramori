#!/usr/bin/env bash
# RPM を作る。使い方: packaging/build-rpm.sh [aarch64|x86_64]。できた RPM は target/rpm/ に入る。
# rpmbuild の無い環境では、RPMBUILD="tests/in-fedora.sh .tools/fedora.tar rpmbuild" のように指定する。
# 試験は、KURAMORI_BINARY（作ってある実行ファイル）・KURAMORI_VERSION・KURAMORI_OUT（出力先）を渡す。
set -euo pipefail
cd "$(dirname "$0")/.."
arch="${1:-aarch64}"
target="$arch-unknown-linux-musl"
root="$PWD"
version="${KURAMORI_VERSION:-$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["packages"][0]["version"])')}"
out="${KURAMORI_OUT:-$root/target/rpm}"
binary="${KURAMORI_BINARY:-}"
read -ra rpmbuild <<< "${RPMBUILD:-rpmbuild}"

if [ -z "$binary" ]; then
    cargo build --locked --release --target "$target"
    binary="$root/target/$target/release/kuramori"
fi
mkdir -p "$out"
python3 packaging/licenses.py "$target" > "$out/THIRD-PARTY-LICENSES"
"${rpmbuild[@]}" -bb --target "$arch" \
    --define "_topdir $out/work" \
    --define "_rpmdir $out" \
    --define "_rpmfilename %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" \
    --define "_build_id_links none" \
    --define "kuramori_version $version" \
    --define "kuramori_source $root" \
    --define "kuramori_binary $binary" \
    --define "kuramori_licenses $out/THIRD-PARTY-LICENSES" \
    "$root/packaging/kuramori.spec"
ls -l "$out/kuramori-$version-1.$arch.rpm"
