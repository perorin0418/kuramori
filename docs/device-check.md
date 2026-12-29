# 実機での確認

自動の試験では、HDD・mkfs・mergerfs・SMART・再起動・SELinux を代役で試しています。本物の Raspberry Pi 4 と HDD で、次のすべてを確認してから、大事なデータを入れてください。**5 台の HDD の中身はすべて消えます。** 消してよい HDD だけをつないで行います。

結果は、確認した日・Fedora と kernel のバージョン（`uname -r`）と一緒に、表の「結果」に残します。違う動きをしたものは、直してからもう一度確認します。

## 1. 導入

| 確認すること | 合格の条件 | 結果 |
|---|---|---|
| `sudo dnf install ./kuramori-….aarch64.rpm` | 入る。足りないパッケージのエラーが出ない | |
| `sudo systemctl enable --now kuramori` | `systemctl status kuramori` が active になる | |
| LAN の別の機器で `http://<Pi>:8470/` を開く | 画面が出る | |
| `sudo firewall-cmd --list-all` と `--permanent --list-all` | kuramori（8470/tcp）のほかは、導入の前と同じ | |
| `ls -ld /etc/kuramori /var/lib/kuramori /run/kuramori` | 3 つともある。後ろの 2 つは root だけが読める | |

## 2. 構築

| 確認すること | 合格の条件 | 結果 |
|---|---|---|
| 「構築」の調査 | 5 台の型番・シリアル・容量・接続の速さが、HDD のラベルと合う。microSD は初期化の対象に出ない | |
| ソフトの導入 | mergerfs 2.41.0 以上と SnapRAID が入る | |
| 初期化 | 選んだ 1 台だけが初期化される。ほかの HDD の UUID が変わらない | |
| `findmnt` | 5 台と `/srv/pool` がある | |
| 画面の「動作の試験」 | 7 項目がすべて合格する（途中で 1 回、了承して再起動する） | |
| `systemctl list-timers` | 試験に合格した後にだけ、sync と scrub の次の予定が出る | |

## 3. サービスの停止と更新

| 確認すること | 合格の条件 | 結果 |
|---|---|---|
| `sudo systemctl restart kuramori` の後に `ls /srv/pool` | プールがそのまま使える（mergerfs が一緒に終了しない） | |
| 同じ RPM を `sudo dnf reinstall` | 設定・対応表・履歴・タイマーが変わらない | |

## 4. 異常のとき

| 確認すること | 合格の条件 | 結果 |
|---|---|---|
| `/srv/pool` にファイルを書き込んでいる間に、データ用の HDD の USB を 1 本抜く | 5 分以内に「HDD が欠けています」と出る。残りの 3 台だけの読み取り専用に変わり、開いていたファイルにも書き込めなくなる。microSD に書き込まれない。画面の故障の兆候に、USB の切断が出る | |
| 抜いたまま `sudo kuramori sync` | sync されずに終わる | |
| USB をつなぎ直す | 5 分以内に「戻りました」と出る。画面で戻ったことを確認すると、また書き込める | |
| 1 台を別の HDD に交換する | 画面の「交換」で復元が終わり、全ファイルのハッシュ値（`sha256sum`）が交換の前と一致する。交換していない 4 台の UUID（`lsblk -o NAME,SERIAL,UUID`）が変わらない | |
| 1 台を抜いたまま再起動する | OS が起動し、画面に欠けが出る | |
| 画面の「復元」で、削除したフォルダを 1 つ復元する | フォルダの中の全ファイルのハッシュ値が、削除の前と一致する | |
| 構築が終わった後に取った microSD のバックアップに戻し、画面の手順のとおりにする | 5 台が初期化の対象に出ず、手順の後に元の構成に戻る | |

USB の切断は、カーネルのログの文から見つけています。Fedora のバージョンを上げたら、いちばん上の行（USB を抜く確認）をもう一度行ってください。

## 5. 消さずに繰り返せる確認

HDD の中身は消えません。Fedora か kuramori を更新した後と、月に 1 回くらい確認します。

| 確認すること | 合格の条件 | 結果 |
|---|---|---|
| 再起動の後の `findmnt` | 5 台と `/srv/pool` がある | |
| `systemctl list-timers` | sync と scrub の次の予定が出る | |
| 画面の HDD の一覧 | 5 台とも健康状態が出る。読めない HDD には注意が出る | |
| `sudo ausearch -m avc -ts boot` | kuramori・snapraid・mergerfs・mount の拒否が無い | |

故障の兆候（SMART の不良、電圧不足）は、安全に起こせないので、実機では確認しません。ログの実例を使う自動の試験だけで確認しています。

## 6. ファイル共有

構築と sync が済んだ後に確認します。共有から削除するのは、試すために入れたファイルだけにしてください。

| 確認すること | 合格の条件 | 結果 |
|---|---|---|
| 画面の「共有」で、samba の導入を了承し、パスワードを決める | 確認コードを入れると「開くことも、保存もできます」と出る | |
| iPhone か Android と、Windows の PC から `pool` を開く | 違うパスワードでは開けない。kuramori と設定したパスワードで開ける | |
| それぞれの端末で、ファイルを保存し、削除する | 保存できる。削除したファイルは「ごみ箱」の中に、同じフォルダの階層で残る | |
| `ls -l /srv/pool` | 保存したファイルの所有者が、構築で指定したユーザーになっている | |
| 端末で `pool` を開いたまま、HDD を 1 台外す | 接続がいったん切れ、つなぎ直すと、開けるが保存できない | |
| HDD をつなぎ直し、画面で書き込みを再開する | 端末でつなぎ直すと、保存できる | |
| Pi を再起動する | `systemctl is-active smb` が active。同じパスワードで開けて、保存できる | |
| `sudo firewall-cmd --list-services`、`getsebool samba_share_fusefs`、`sudo ausearch -m avc -ts boot` | samba があり、samba_share_fusefs は on で、smbd の拒否が無い | |
| `systemctl list-timers kuramori-purge.timer` | 次の 5:00 の予定が出る | |
| 外のネットワーク（スマートフォンの回線など）から開く | 開けない | |
