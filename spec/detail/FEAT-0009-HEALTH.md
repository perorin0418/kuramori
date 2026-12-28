---
format: sdh/detail@1
derives_from:
  - { id: FEAT-0009-HEALTH, blob: e62e811837a2e7b172e0b70ff07693a002451a5f }
---
# 故障の兆候の詳細

## AI が決めたこと

- **前の起動の I/O エラー**：起動ごとの sdb などの名前と、UUID・シリアルの対応を /var/lib/kuramori/device-names.json に 50 回分残し、ログの名前を HDD に結び付ける。どちらも読めなかったか、シリアルの無いディスクの I/O エラーは、すべての HDD の兆候にする。
- **I/O エラーとみなす記録**：「I/O error」と「critical medium error」。
- **SMART の値の表が無いとき**：総合判定が合格でも、読めたとしない。不合格なら兆候にする。
- **総合判定だけが分かるとき**：不合格は兆候として示し、SMART を読めたとはしない。
- **登録のときに smartctl を実行できなかった HDD**：SMART を読めるはずの HDD として登録し、後で読めなければ停止する。
- **戻った HDD の確認**：USB の切断だけを確認済みにする。ほかの兆候による停止は残す。
