#!/usr/bin/env bash
# 本物の smbd を、いまの OS から切り離して動かす（共有の試験用）。新しい名前空間の中で実行する。
# 標準入力に渡されたスクリプトのパスを 1 行ずつ Fedora（tests/prepare.sh が作る .tools/samba）の中で実行し、
# 終了コードを返す。標準入力が閉じると終わり、smbd も一緒に終わる。
# 使い方: smb-box.sh <.tools/samba> <試験の環境> <作業フォルダ> <共有するフォルダの場所> <プールの所有者の uid>
set -euo pipefail
samba="$1" world="$2" box="$3" pool="$4" uid="$5"
root="$box/root"
mkdir -p "$root" "$box/pool" "$box/etc"
# 展開した Fedora は、すべての試験で使うので、書き換えずに重ねる。
mount -t tmpfs tmpfs "$root"
for dir in usr; do mkdir -p "$root/$dir"; mount --bind "$samba/$dir" "$root/$dir"; mount -o remount,bind,ro "$root/$dir"; done
ln -s usr/bin "$root/bin"; ln -s usr/bin "$root/sbin"; ln -s usr/lib "$root/lib"; ln -s usr/lib64 "$root/lib64"
cp -a "$samba/etc" "$samba/var" "$root/"
mkdir -p "$root/dev" "$root/proc" "$root/run/samba" "$root/tmp" "$root/root" "$root$world"
mount --rbind /dev "$root/dev"
# コンテナの中では proc を新しくマウントできないので、外のものを見せる。プロセスは、番号のファイルで指す。
mount --rbind /proc "$root/proc"
mount --bind "$world" "$root$world"
# 試験の環境がプールのフォルダを作り直しても、箱の中のマウントが外れないように、上の階層を分ける。
mount -t tmpfs tmpfs "$root$(dirname "$pool")"
mkdir "$root$pool"
mount --bind "$box/pool" "$root$pool"
printf 'root:x:0:0::/root:/bin/sh\nalice:x:%s:%s::/nonexistent:/sbin/nologin\nkuramori:x:2222:2222::/nonexistent:/sbin/nologin\nnobody:x:65534:65534::/:/sbin/nologin\n' "$uid" "$uid" > "$root/etc/passwd"
printf 'root:x:0:\nalice:x:%s:\nkuramori:x:2222:\nnobody:x:65534:\n' "$uid" > "$root/etc/group"
chroot "$root" ip link set lo up
echo ready
while IFS= read -r script; do
    code=0
    # プールのアンマウントは、chroot の外で行う（中からは、マウントの一覧に出ない）。
    if [ "$script" = unmount-pool ]; then
        umount "$root$pool" || code=$?
        echo "$code"
        continue
    fi
    env -i PATH=/usr/sbin:/usr/bin HOME=/root LC_ALL=C.UTF-8 chroot "$root" bash "$script" > "$script.out" 2>&1 < /dev/null || code=$?
    echo "$code"
done
