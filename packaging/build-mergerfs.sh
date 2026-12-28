#!/usr/bin/env bash
# 公式の mergerfs のソースから、いま動かしている Fedora 用の RPM を、改変せずに作る。
# 公式のリリースに、対象の Fedora 用の RPM が無いときに配るため。使い方: packaging/build-mergerfs.sh <出力先>
# root で実行する（公式の Makefile が、所有者を root に変えるため）。使い捨てのコンテナの中で使う。
# 要るもの: git rpm-build gcc-c++ make which libatomic
set -euo pipefail
version=2.42.0
commit=ce3737ff3314ee0eb5edc38720b1a3f1fcb0e153 # タグが付け替えられても、確かめたソースだけを使う。
mkdir -p "$1"
out="$(realpath "$1")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git clone --quiet --depth 1 --branch "$version" https://github.com/trapexit/mergerfs.git "$work/mergerfs"
cd "$work/mergerfs"
test "$(git rev-parse HEAD)" = "$commit"
make rpm
# ソースの RPM も一緒に配る。使っているライブラリのライセンスの文も、この中にある。
cp "rpmbuild/RPMS/$(uname -m)/mergerfs-$version-1.fc$(rpm -E %fedora).$(uname -m).rpm" rpmbuild/SRPMS/*.src.rpm "$out/"
ls -l "$out"
