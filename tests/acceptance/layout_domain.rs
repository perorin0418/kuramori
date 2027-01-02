//! 構成の変更の、HDD の操作を伴わない規則（割り当て名・content ファイルの置き場所・パリティ用の設定）。

use kuramori::inventory::domain::disk_identity::DiskSlot;
use kuramori::provisioning::domain::storage_layout::{content_parity_capacity, content_slots};

fn slots(text: &[&str]) -> Vec<DiskSlot> {
    text.iter().map(|t| DiskSlot::parse(t).unwrap()).collect()
}

fn placed(text: &[&str]) -> Vec<String> {
    content_slots(slots(text).into_iter()).iter().map(|s| s.name()).collect()
}

/// INV-0X82DCSD-PARITY-LEVEL：割り当て名は d1 からと parity1〜parity6 だけを受け付ける。
#[test]
fn slot_names() {
    let got: Vec<Option<String>> = ["d1", "d12", "parity6", "parity7", "d0", "d01", "parity", "x1"]
        .iter()
        .map(|t| DiskSlot::parse(t).map(|s| s.name()))
        .collect();
    println!("実際: 解釈={got:?}");
    assert_eq!(got, [Some("d1".into()), Some("d12".into()), Some("parity6".into()), None, None, None, None, None]);
}

/// AC-0005-40-CONTENTMOVE：d1 を取り外した後は、OS のほかに d2 と d3 に置く。
#[test]
fn ac_0005_40_contentmove() {
    let got = placed(&["d2", "d3", "d4", "parity1"]);
    println!("実際: content を置く HDD={got:?}（ほかに OS のディスク）");
    assert_eq!(got, ["d2", "d3"]);
}

/// AC-0005-41-CONTENTPARITY：データ用 4 台・パリティ用 3 台では、OS と d1・d2・d3 の 4 か所。
#[test]
fn ac_0005_41_contentparity() {
    let got = placed(&["d1", "d2", "d3", "d4", "parity1", "parity2", "parity3"]);
    println!("実際: content を置く HDD={got:?}（ほかに OS のディスク）");
    assert_eq!(got, ["d1", "d2", "d3"]);
}

/// INV-0X84Z462-CONTENT-PLACE：OS と全データ用で足りないときだけ、番号の小さいパリティ用にも置く。
#[test]
fn inv_0x84z462_content_place_uses_parity_only_when_short() {
    let got = placed(&["d1", "parity1", "parity2", "parity3"]);
    println!("実際: content を置く HDD={got:?}（ほかに OS のディスク）");
    // 必要な保存先は 4 か所。OS と d1 で 2 か所なので、parity1 と parity2 に置く。
    assert_eq!(got, ["d1", "parity1", "parity2"]);
    let required = content_parity_capacity(4_000_000_000_000);
    println!("実際: content を置くパリティ用に要る容量={required}");
    assert_eq!(required, 4_080_000_000_000);
}
