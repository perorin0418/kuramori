---
format: sdh/detail@1
derives_from:
  - { id: FEAT-0X84KF73-PARITY, blob: fd759e778e425a3cf43dd806f91f4076dc168cb5 }
---
# パリティ用の詳細

## AI が決めたこと

- **parity のファイル名**：レベルによらず snapraid.parity にする。番号の付け替えは、マウント先の変更だけで済ませる。
- **強制のオプション**：追加・変更・番号の付け替えになる取り外しの後の sync には --force-full を付ける。
