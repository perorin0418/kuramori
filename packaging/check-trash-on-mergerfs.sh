#!/usr/bin/env bash
# 空きが下限（minfreespace）を切った HDD ばかりの mergerfs で、smbd から消したファイルが、
# 同じ HDD のごみ箱に残ることを確かめる（ENV-0011-TRASH-MERGERFS）。
# mergerfs・samba・samba-client を入れた、使い捨てのコンテナの中で root で実行する。
set -euo pipefail
work="$(mktemp -d)"
mkdir -p "$work"/{a,b,pool,samba}
chmod 755 "$work"
mkdir "$work/a/photos"
echo naka > "$work/a/photos/x.txt"
test -e /dev/fuse || mknod /dev/fuse c 10 229
# どの HDD の空きも下回る下限にする。
mount -t mergerfs -o cache.files=off,category.create=pfrd,func.getattr=newest,dropcacheonclose=false,minfreespace=1000T,fsname=pool \
    "$work/a:$work/b" "$work/pool"
trap 'kill "$(cat "$work/samba/smbd.pid")" 2>/dev/null || true; sleep 1; umount "$work/pool" || true' EXIT
cat > "$work/smb.conf" <<CONF
[global]
   security = user
   load printers = no
   disable spoolss = yes
   smb ports = 10445
   passdb backend = tdbsam:$work/samba/passdb.tdb
   private dir = $work/samba
   lock directory = $work/samba
   state directory = $work/samba
   cache directory = $work/samba
   pid directory = $work/samba
   log file = $work/samba/log

[pool]
   path = $work/pool
   read only = no
   valid users = root
   vfs objects = recycle
   recycle:repository = ./ごみ箱
   recycle:exclude_dir = ごみ箱
   recycle:keeptree = yes
   recycle:versions = yes
   recycle:touch = yes
   recycle:directory_mode = 0755
CONF
mkdir -p /run/samba
printf 'ci-pass-123\nci-pass-123\n' | smbpasswd -c "$work/smb.conf" -s -a root
smbd -D -s "$work/smb.conf"
for _ in $(seq 100); do smbclient -p 10445 -L //127.0.0.1 -N > /dev/null 2>&1 && break; sleep 0.1; done
smbclient -p 10445 //127.0.0.1/pool -U 'root%ci-pass-123' -c 'del photos/x.txt'
find "$work/a" "$work/b" -type f
test "$(cat "$work/a/ごみ箱/photos/x.txt")" = naka
echo "ok: ごみ箱へ移り、同じ HDD に残った"
