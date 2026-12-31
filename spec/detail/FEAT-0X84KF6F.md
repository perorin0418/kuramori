---
format: sdh/detail@1
derives_from:
  - { id: FEAT-0X84KF6F-REMOVE-DATA, blob: 600ea5c648a75610ed76cdee1e0e751c52d6e7b9 }
---
# データ用の取り外しの詳細

## AI が決めたこと

- **SnapRAID からの取り外し**：ファイルの記録が残る data の行を削除すると SnapRAID は content を読めないため、取り外す HDD の行を空のフォルダに向けて --force-empty で sync し、その後で行を削除する。
- **ごみ箱に移した日時**：コピーしたごみ箱のファイルは、移した日時を var/trash-carry.json に記録し、次の自動削除の実行でごみ箱の記録に取り込む。
- **一時の名前**：「.kuramori-moving」で終わる名前にする。取り外しを始める前に、すべてのデータ用に同じ形の名前が無いことを確かめる。
