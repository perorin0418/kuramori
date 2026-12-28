#!/usr/bin/env bash
# 取得した Fedora（tests/prepare.sh が作る）の中で、root のつもりでコマンドを動かす。いまの OS は変えない。
# 使い方: tests/in-fedora.sh <展開したフォルダか、.tools/fedora.tar> <コマンド> [引数…]
# このリポジトリと一時フォルダは、同じパスで見える。tar を渡すと、一時フォルダに展開し、終わったら消す。
set -euo pipefail
root="$(realpath "$1")"
shift
repo="$(realpath "$(dirname "$0")/..")"
if [ -f "$root" ]; then
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    tar -xf "$root" -C "$work"
    root="$work"
fi
temp="$(realpath "${TMPDIR:-/tmp}")"
mkdir -p "$root/dev" "$root/proc" "$root$repo" "$root$temp"
unshare --map-root-user --mount bash -c '
    set -e
    root="$1"
    mount --rbind /dev "$root/dev"
    mount --rbind /proc "$root/proc"
    mount --bind "$2" "$root$2"
    # 一時フォルダの中に root があるので、重ねずに 1 段だけ見せる。
    mount --bind "$3" "$root$3"
    shift 3
    exec env -i PATH=/usr/sbin:/usr/bin HOME=/root LC_ALL=C.UTF-8 SYSTEMD_OFFLINE=1 chroot "$root" "$@"
' in-fedora "$root" "$repo" "$temp" "$@"
