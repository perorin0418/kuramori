---
format: sdh/detail@1
derives_from:
  - { id: FEAT-0009-HEALTH, blob: 3c194420711bb4a4b1bd209fc261f52f701fda11 }
---
# 故障の兆候の詳細

## AI が決めたこと

- **前の起動の I/O エラー**：起動ごとの sdb などの名前と UUID の対応を /var/lib/kuramori/device-names.json に 50 回分残し、ログの名前を HDD に結び付ける。対応が分からない I/O エラーは、すべての HDD の兆候にする。
- **I/O エラーとみなす記録**：「I/O error」と「critical medium error」。
- **SMART の値の表が無いとき**：総合判定が合格でも、読めたとしない。不合格なら兆候にする。
