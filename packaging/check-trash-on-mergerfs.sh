#!/usr/bin/env bash
# mergerfs の上で smbd から消したファイルが、ごみ箱に残る条件を確かめる（ENV-0011-TRASH-MERGERFS）。
# 1. HDD に空きがあれば、同じ HDD のごみ箱に残る。
# 2. ファイルのある HDD だけが下限（minfreespace）を切っていても、同じ HDD のごみ箱に残る。
# 3. どの HDD の空きも下限を切ると、ごみ箱にフォルダを作れず、完全に消える。
# mergerfs・samba・samba-client を入れた、使い捨てのコンテナの中で root で実行する。
set -euo pipefail
work="$(mktemp -d)"
mkdir -p "$work"/{a,b,pool,samba}
chmod 755 "$work"
mkdir "$work/a/photos" "$work/a/music" "$work/a/docs"
echo naka > "$work/a/docs/z.txt"
echo naka > "$work/a/photos/x.txt"
echo naka > "$work/a/music/y.txt"
test -e /dev/fuse || mknod /dev/fuse c 10 229
# 引数: 下限と、まとめる HDD の指定。
pool() {
    mount -t mergerfs -o "cache.files=off,category.create=pfrd,func.getattr=newest,dropcacheonclose=false,minfreespace=$1,fsname=pool" \
        "$2" "$work/pool"
}
pool 1M "$work/a:$work/b"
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
del() { smbclient -p 10445 //127.0.0.1/pool -U 'root%ci-pass-123' -c "del $1"; }
del photos/x.txt
find "$work/a" "$work/b" -type f
test "$(cat "$work/a/ごみ箱/photos/x.txt")" = naka
echo "ok: 空きがあれば、ごみ箱へ移り、同じ HDD に残った"

remount() {
    for _ in $(seq 100); do umount "$work/pool" 2>/dev/null && break; sleep 0.1; done
    pool "$@"
}

# ファイルのある HDD（a）だけ、下限を切った状態にする。
remount 1M "$work/a=RW,1000T:$work/b=RW,1M"
# 枝ごとの下限が効いていることを先に確かめる。効いていれば、新しいファイルは b にだけできる。
for i in $(seq 10); do echo n > "$work/pool/probe$i"; done
test "$(find "$work/b" -maxdepth 1 -name 'probe*' | wc -l)" = 10
rm "$work"/pool/probe*
del docs/z.txt
find "$work/a" "$work/b" -type f
test "$(cat "$work/a/ごみ箱/docs/z.txt")" = naka
echo "ok: ファイルのある HDD だけ下限を切っていても、同じ HDD のごみ箱に残った"

# どの HDD の空きも下回る下限にする。
remount 1000T "$work/a:$work/b"
if mkdir "$work/pool/new" 2>/dev/null; then echo "下限を切っているのにフォルダを作れた"; exit 1; fi
del music/y.txt
find "$work/a" "$work/b" -type f
test -z "$(find "$work/a" "$work/b" -name y.txt)"
echo "ok: 空きが下限を切ると、ごみ箱に残らず完全に消えた（画面と説明に書いた限界）"
