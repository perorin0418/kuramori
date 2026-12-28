#!/usr/bin/env bash
# 試験に使う本物の道具（SnapRAID・rpm・systemd・firewalld）を .tools/ に用意する。
# パッケージを取得して展開するだけなので、root の権限は要らず、いまの OS には何も入れない。Fedora で実行する。
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT
arch="$(uname -m)"
release="$(rpm -E %fedora)"
rpms="$PWD/.tools/rpms-$release" # 次に作り直すときのために残す。
packages=(bash coreutils systemd systemd-rpm-macros firewalld rpm rpm-build fedora-release-common snapraid
    util-linux e2fsprogs iproute curl audit)

mkdir -p "$rpms" "$work/root"
dnf download --resolve --alldeps --setopt=install_weak_deps=False --releasever "$release" \
    --arch "$arch" --arch noarch --destdir "$rpms" "${packages[@]}"
mkdir -p "$work/root/usr/bin" "$work/root/usr/lib" "$work/root/usr/lib64"
ln -s usr/bin usr/lib usr/lib64 "$work/root/"
ln -s usr/bin "$work/root/sbin"
ln -s bin "$work/root/usr/sbin"
for file in "$rpms"/*.rpm; do
    rpm2archive - < "$file" | tar -xz -C "$work/root" --keep-directory-symlink \
        --exclude './usr/share/doc' --exclude './usr/share/man' --exclude './usr/share/locale' --exclude './usr/lib/.build-id'
    # 読み取り専用のフォルダにも、後のパッケージを展開できるようにする。
    find "$work/root" -type d ! -perm -u=rwx -exec chmod u+rwx {} +
done
install -m 0755 "$work/root/usr/bin/snapraid" .tools/snapraid
# パッケージの導入の処理が作るリンク。Fedora Server と同じ設定にする。
ln -sf firewalld-server.conf "$work/root/etc/firewalld/firewalld.conf"
# 入っているパッケージとして記録し、kuramori の RPM が必要とするものがそろうかを、本物の rpm で調べられるようにする。
mkdir "$work/root/rpms"
cp "$rpms"/*.rpm "$work/root/rpms/"
tests/in-fedora.sh "$work/root" sh -c 'rpm --initdb && rpm -U --justdb --noscripts --notriggers --nodeps --replacefiles --nosignature /rpms/*.rpm'
rm -rf "$work/root/rpms"
# 小さなファイルの多いフォルダのまま置くと、遅いファイルシステムで時間がかかるので、1 つのファイルにまとめる。
chmod -R u+r "$work/root"
tar -cf .tools/fedora.tar -C "$work/root" .
echo "用意できました: .tools/snapraid、.tools/fedora.tar"
