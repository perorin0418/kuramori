---
format: sdh/detail@1
derives_from:
  - { id: FEAT-0011-REPLACE, blob: f1b5155ef098cc53c947a68c633c25ccb655bb34 }
---
# 交換の詳細

## AI が決めたこと

- **パリティの再作成が済んでいないことを示すフラグ**：parity1 の交換で再作成を始める前に /var/lib/kuramori/parity-unfinished.json を作り、検証が通ったら消す。このファイルがある間は、次の sync の前にパリティを作り直し、sync の後の検証が通るまで成功としない。SnapRAID は、中身の無いパリティでも、変更が無ければ sync を成功で終えるため。強制のオプションは使わない。
- **外した HDD の見分け方**：UUID と識別情報で見分ける。UUID が消えていても、シリアルがほかの HDD と重複していなければ、シリアルで見分ける。
