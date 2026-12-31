# kuramori

容量の違う USB HDD を 1 つのフォルダ（`/srv/pool`）にまとめ、故障しても復元できる NAS を作るアプリです。最初は 5 台（うち 1 台が復元用）で構築し、後から HDD・SSD の追加や取り外しができます。Raspberry Pi 4 の Fedora で動きます。構築・毎日の保護・復元・HDD の交換を、ブラウザーの画面から行えます。

> **実機での確認がまだです。** [実機での確認](docs/device-check.md)がすべて済むまで、ほかに控えの無いデータを入れないでください。

## 分かっている不具合

次の 2 つは、まだ直していません。**大事なデータを入れる前に、直したバージョンに更新してください。**

- **構築の途中で取った microSD のバックアップには、戻さないでください。** 最後の HDD を登録したときに Pi の時計が遅れていると、使用中の HDD が「以前の交換で外した HDD」と表示され、初期化できてしまいます。構築が終わった後に取ったバックアップなら、起きません。
- HDD が欠けたときに microSD へ一時的に書き込めないと、欠けたことが履歴と Discord の通知に残らないことがあります。`/srv/pool` は読み取り専用になり、画面には表示されます。

## しくみ

- **mergerfs**：データ用の HDD を、1 つのフォルダに見せるソフトです。
- **SnapRAID**：パリティ用の HDD（構築したときは、いちばん大きい 1 台）に、復元用のデータ（パリティ）を作るソフトです。
- **kuramori**：この 2 つを設定し、次のことをします。
  - 毎日 3:00 にパリティを更新します（sync）。毎週日曜 12:00 に、データが壊れていないかを一部ずつ点検します（scrub）。
  - 削除が 100 件か、更新が 500 件を超えたとき、HDD が欠けたとき、故障の兆候があるときは、sync をせずに止めて知らせます。
  - HDD の初期化など、データを失う操作には、Pi の端末に表示される確認コードを求めます。

**守れないもの**：パリティ用の台数（構築したときは 1 台）を超える同時の故障、火事、盗難、最後の sync より後の変更です。消えて困るデータは、別の場所にもう 1 つ保存してください。

## 用意するもの

- Raspberry Pi 4 と、Fedora（aarch64）を入れた microSD
- 最初の構築には、USB HDD 5 台。いちばん大きい 1 台がパリティ用になります（データ用のどれよりも小さくないこと）
- HDD に十分な電力を渡せる、電源付きの USB ケースかハブ

## 入れ方

1. [Releases](https://github.com/perorin0418/kuramori/releases) から `kuramori-<バージョン>-1.aarch64.rpm` を取得します。
2. Pi の端末で実行します。

   ```bash
   sudo dnf install ./kuramori-<バージョン>-1.aarch64.rpm
   sudo systemctl enable --now kuramori
   ```

3. 同じ LAN の PC かスマートフォンで `http://<Pi のアドレス>:8470/` を開き、「構築」の順に進めます。必要なソフトも、画面で了承すると入ります。mergerfs は公式の Releases から入れ、公式にこの Fedora 用の RPM が無いときだけ、kuramori の Releases に置いた RPM（公式のソースを変えずに作ったもの）を入れます。どちらから入れるかは、了承の前に画面に出ます。

画面にログインはありません。同じ LAN の機器だけが開けます。ルーターでインターネットに公開しないでください。

## PC とスマホから使う

画面の「共有」で、samba を入れることを了承し、パスワードを決めると、家の中の端末から `smb://<Pi のアドレス>/pool` で `/srv/pool` を開けます。ユーザー名は `kuramori` です。

- 削除したファイルは `pool` の中の「ごみ箱」に移り、30 日後に自動で消えます（sync が済んでいないファイルは残します）。データ用の HDD の空きがどれも「残す空き」（構築で決めた値。初期値は 50 GB）を下回ると、ごみ箱に残らず完全に消えることがあります。
- 「ごみ箱」の中で削除すると、完全に消えます。自分で作った「ごみ箱」という名前のフォルダの中も同じです。
- プールが読み取り専用のときは、開くことだけができます。
- 使えるのは LAN の中からだけです。外出先から使うには、VPN（Tailscale など）で家のネットワークにつないでください。

## HDD・SSD の追加と取り外し

構築の後は、画面の「構成」で次のことができます。

- **データ用の追加**：`/srv/pool` の容量を増やします。台数に上限はありません。どのパリティ用よりも大きい HDD・SSD は追加できません。
- **データ用の取り外し**：外す HDD のファイルを残りのデータ用に移してから外します。残りの空きが足りないときは始めません。
- **パリティ用の追加・取り外し・入れ替え**：パリティ用は 1 台から 6 台までです。台数と同じ数の HDD が同時に故障しても復元できます。どのデータ用よりも小さい HDD はパリティ用にできません。

追加する HDD・SSD の中身はすべて消えます。始める前に確認コードを求めます。変更の間は定時の sync と scrub をせず、ファイルを移している間やパリティを計算している間は `/srv/pool` が読み取り専用になります。新しい構成の計算が終わるまでは「中止して、元に戻す」でやめられます。途中で Pi を再起動すると、続きから自動で進みます。ただし、追加する HDD の初期化の途中だった変更は中止して元の構成に戻します。確認コードでの確認し直しを待っている変更は、確認コードを入れるまで進みません。

変更の途中（新しい構成の計算が終わる前）にデータ用かパリティ用が欠けると、自動で中止します。「交換」の画面で交換するか、つなぎ直して戻ったことを確認すると、中止が完了します。欠けた後につながり直しても、画面で確認するまで中止は完了しません。追加しようとしていた HDD・SSD は、欠けた HDD の交換先に使えます。

パリティ用が 1 台でも欠けている間は、追加も取り外しも始められません（欠けたパリティ用を外すこともできません）。つなぎ直した場合も、「交換」の画面で戻ったことを確認するまでは欠けているものとします。確認するか、交換してから行ってください。

## 更新と削除

- **更新**：新しい RPM を同じ手順で入れます。設定・HDD の対応表・履歴・タイマーの状態は変わりません。
- **削除**：`sudo dnf remove kuramori` を実行します。HDD のデータ、`/etc/kuramori`、`/var/lib/kuramori`、`/etc/fstab` の行は残ります。
- **Fedora のバージョンを上げたとき**：mergerfs は dnf では自動で更新されません。上げる前に、新しい Fedora 用の RPM が[公式の Releases](https://github.com/trapexit/mergerfs/releases)か [kuramori の Releases](https://github.com/perorin0418/kuramori/releases) にあるかを確認してください。どちらにも無い間は、上げないでください。

## 端末のコマンド

| コマンド | すること |
|---|---|
| `sudo kuramori code` | 画面で依頼した操作の確認コードを表示する |
| `sudo kuramori sync` | sync をいま実行する |
| `sudo kuramori scrub` | scrub をいま実行する |
| `journalctl -u kuramori -u kuramori-sync -u kuramori-scrub` | ログを見る |

## ファイルの場所

| 場所 | 内容 |
|---|---|
| `/etc/kuramori/config.toml` | 件数の上限 |
| `/etc/kuramori/discord-webhook` | Discord の Webhook の URL（root だけが読める） |
| `/var/lib/kuramori/` | HDD の対応表、停止の理由、365 日分の履歴 |
| `/etc/snapraid.conf`、`/etc/fstab` | アプリが書く。変更の前にバックアップを取る |

## 開発

x86_64 か aarch64 の Fedora で開発できます。

```bash
tests/prepare.sh   # 試験に使う本物の SnapRAID・rpm・systemd・firewalld・Samba を .tools/ に用意する
cargo test         # 共有の試験は、パスワードなしの sudo が要る
RPMBUILD="tests/in-fedora.sh .tools/fedora.tar rpmbuild" packaging/build-rpm.sh aarch64
```

`v` で始まるタグ（例：`v0.0.2`）をプッシュすると、GitHub Actions が試験をして、kuramori と mergerfs の aarch64 の RPM を Releases に置きます。mergerfs の RPM は `packaging/build-mergerfs.sh` で作ります。対象の Fedora を上げるときは、`.github/workflows/rpm.yml` の Fedora のバージョンと、試験 `env_0001_mergerfs_rpm_exists` の値も一緒に変えます。公開の後に、この試験が本物の GitHub から mergerfs の RPM を選んで取得します。手元で動かすときは `cargo test --test acceptance env_0001 -- --ignored --nocapture` です。タグは `Cargo.toml` のバージョンに合わせます。

仕様は `spec/` にあります。

## ライセンス

MIT です。含まれるライブラリのライセンスは、RPM の `/usr/share/licenses/kuramori/` に入っています。
