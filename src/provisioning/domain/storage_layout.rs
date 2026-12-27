//! 構成。どの割り当て名が、どの UUID で、どこにマウントされるか。

use super::shared::{DiskRegister, DiskSlot};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutEntry {
    pub uuid: String,
    pub mount: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageLayout {
    pub entries: BTreeMap<DiskSlot, LayoutEntry>,
}

impl StorageLayout {
    /// `disks_root` は、HDD のマウント先の親（/mnt/disks）。
    pub fn from_register(register: &DiskRegister, disks_root: &str) -> Self {
        let entries = register
            .disks
            .iter()
            .map(|(slot, d)| (*slot, LayoutEntry { uuid: d.uuid.clone(), mount: format!("{disks_root}/{slot}") }))
            .collect();
        Self { entries }
    }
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
