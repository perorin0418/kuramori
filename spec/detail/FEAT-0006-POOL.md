---
format: sdh/detail@1
derives_from:
  - { id: FEAT-0006-POOL, blob: 9d18b5bb562369d108230c9bc919172b78bb801b }
---
# プールの点検の詳細

## AI が決めたこと

- **構築の記録か対応表を読めない間**：fstab に書いた構成で点検し、欠けたら読み取り専用にする。書き込みできる状態には変えない。
