//! 構成。どの割り当て名が、どの UUID で、どこにマウントされるか。

use super::shared::{DiskRegister, DiskSlot};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutEntry {
    pub uuid: String,
    pub mount: String,
}

/// データ用の取り外しでファイルを移している間だけ使う、書きかけのファイルの名前の形（SnapRAID の exclude の書き方）。
pub const MOVING_PATTERN: &str = "*.kuramori-moving";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageLayout {
    pub entries: BTreeMap<DiskSlot, LayoutEntry>,
    /// データ用の取り外しでファイルを移している。書きかけのファイルを sync の対象から外す。
    pub evacuating: bool,
    /// 取り外すデータ用。ファイルを移した後の sync では、空のフォルダを指して、SnapRAID に削除として反映させる。
    /// （SnapRAID は、ファイルの記録が残る HDD の行を削除すると、content を読めない。）
    pub emptied: Option<DiskSlot>,
    /// `emptied` の HDD の代わりに、空のフォルダではなく、その HDD の番兵ファイルを写したフォルダを指す。
    pub kept: bool,
}

impl StorageLayout {
    /// `disks_root` は、HDD のマウント先の親（/mnt/disks）。
    pub fn from_register(register: &DiskRegister, disks_root: &str) -> Self {
        let entries = register
            .disks
            .iter()
            .map(|(slot, d)| (*slot, LayoutEntry { uuid: d.uuid.clone(), mount: format!("{disks_root}/{slot}") }))
            .collect();
        Self { entries, evacuating: false, emptied: None, kept: false }
    }

    /// OS のディスクのほかに content ファイルを置く割り当て名（INV-0X84Z462-CONTENT-PLACE）。
    pub fn content_slots(&self) -> Vec<DiskSlot> {
        content_slots(self.entries.keys().copied().filter(|s| Some(*s) != self.emptied))
    }
}

/// content ファイルの置き場所。OS のディスクと番号の小さいデータ用を、3 か所かパリティ用の台数に 1 を
/// 加えた数の多い方まで選ぶ。OS と全データ用でも「パリティ用の台数 + 1」に足りないときだけ、番号の小さい
/// パリティ用にも足りない数だけ置く。
pub fn content_slots(slots: impl Iterator<Item = DiskSlot>) -> Vec<DiskSlot> {
    let (parity, data): (Vec<DiskSlot>, Vec<DiskSlot>) = slots.partition(DiskSlot::is_parity);
    let (mut data, mut parity) = (data, parity);
    data.sort();
    parity.sort();
    let needed = parity.len() + 1;
    let total = needed.max(3);
    let mut chosen: Vec<DiskSlot> = data.iter().copied().take(total - 1).collect();
    let short = needed.saturating_sub(data.len() + 1);
    chosen.extend(parity.into_iter().take(short));
    chosen
}

/// パリティ用の HDD が content ファイルを置くときに要る容量：データ用の最大の容量に 2% を加えた値。
pub fn content_parity_capacity(largest_data: u64) -> u64 {
    largest_data.saturating_add(largest_data.div_ceil(50))
}

/// 1 台の HDD の、いまの状態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskState {
    Ready,
    NotMounted,
    WrongUuid(String),
    Unreadable,
}

impl DiskState {
    pub fn is_ready(&self) -> bool {
        *self == Self::Ready
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Self::Ready => "正常",
            Self::NotMounted => "マウントされていない",
            Self::WrongUuid(_) => "別の HDD がマウントされている",
            Self::Unreadable => "読めない",
        }
    }
}
