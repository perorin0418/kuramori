//! HDD の対応表。割り当て名・識別情報・UUID の正しい値は、ここだけに置く。

use super::disk_identity::{DiskIdentity, DiskSlot};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredDisk {
    pub identity: DiskIdentity,
    pub uuid: String,
    pub registered_at: Timestamp,
    /// 登録したときの、カーネルのログの位置。これより後の記録だけを、この HDD の兆候として数える。
    pub log_position: String,
    pub smart_readable: bool,
    /// 登録し直す前の接続位置。そこで起きた切断を、見落とさないために残す。
    #[serde(default)]
    pub former_ports: Vec<FormerPort>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormerPort {
    pub port: String,
    /// 登録し直したときの、カーネルのログの位置。これより後のこの端子の記録は、別の HDD のもの。
    pub until: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedDisk {
    pub slot: DiskSlot,
    pub disk: RegisteredDisk,
    /// この HDD を外した交換の ID。構築の途中で替えたときは空。
    pub replacement_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskRegister {
    pub disks: BTreeMap<DiskSlot, RegisteredDisk>,
    #[serde(default)]
    pub removed: Vec<RemovedDisk>,
}

impl DiskRegister {
    /// 空いている割り当て名に登録する。同じ HDD を 2 つの割り当て名には登録しない（INV-0106）。
    pub fn register(&mut self, slot: DiskSlot, disk: RegisteredDisk) -> Outcome<()> {
        if self.disks.contains_key(&slot) {
            return Err(Problem::new(format!("{slot} には、既に HDD が登録されています。"), "ほかの割り当て名を選んでください。"));
        }
        self.reject_duplicate(slot, &disk)?;
        self.disks.insert(slot, disk);
        Ok(())
    }

    /// 交換した HDD に置き換える。割り当て名は変えない（INV-0107）。
    pub fn replace(&mut self, slot: DiskSlot, disk: RegisteredDisk, replacement_id: &str) -> Outcome<()> {
        self.reject_duplicate(slot, &disk)?;
        if let Some(old) = self.disks.insert(slot, disk) {
            self.removed.push(RemovedDisk { slot, disk: old, replacement_id: replacement_id.to_string() });
        }
        Ok(())
    }

    /// 構築が済む前に故障した HDD の登録を取り消す。
    pub fn unregister(&mut self, slot: DiskSlot) {
        if let Some(old) = self.disks.remove(&slot) {
            self.removed.push(RemovedDisk { slot, disk: old, replacement_id: String::new() });
        }
    }

    /// 構成の変更の結果にする。`remove` を外し、`rename` の HDD の割り当て名を付け替え、`insert` を加える（置き換える）。
    pub fn apply_change(
        &mut self,
        remove: Option<DiskSlot>,
        rename: Option<(DiskSlot, DiskSlot)>,
        insert: Option<(DiskSlot, RegisteredDisk)>,
        change_id: &str,
    ) -> Outcome<()> {
        if let Some(slot) = remove
            && let Some(old) = self.disks.remove(&slot)
        {
            self.removed.push(RemovedDisk { slot, disk: old, replacement_id: change_id.to_string() });
        }
        if let Some((from, to)) = rename
            && let Some(disk) = self.disks.remove(&from)
        {
            self.disks.insert(to, disk);
        }
        if let Some((slot, disk)) = insert {
            self.replace(slot, disk, change_id)?;
        }
        Ok(())
    }

    fn reject_duplicate(&self, slot: DiskSlot, disk: &RegisteredDisk) -> Outcome<()> {
        match self.disks.iter().find(|(s, d)| **s != slot && (d.uuid == disk.uuid || d.identity == disk.identity)) {
            Some((other, _)) => Err(Problem::new(
                format!("この HDD は、既に {other} に登録されています。"),
                "1 台の HDD は、1 つの割り当て名にだけ使えます。",
            )),
            None => Ok(()),
        }
    }

    pub fn slot_of_uuid(&self, uuid: &str) -> Option<DiskSlot> {
        self.disks.iter().find(|(_, d)| d.uuid == uuid).map(|(s, _)| *s)
    }

    pub fn slot_of_identity(&self, identity: &DiskIdentity) -> Option<DiskSlot> {
        self.disks.iter().find(|(_, d)| d.identity == *identity).map(|(s, _)| *s)
    }

    pub fn removed_with_uuid(&self, uuid: &str) -> Option<&RemovedDisk> {
        self.removed.iter().rev().find(|r| r.disk.uuid == uuid)
    }

    pub fn shares_uuid(&self, other: &DiskRegister) -> bool {
        other.disks.values().any(|d| self.slot_of_uuid(&d.uuid).is_some())
    }

    /// 同じ NAS の対応表で、`other` より後のものか。
    pub fn is_newer_than(&self, other: &DiskRegister) -> bool {
        // 外した記録があるほうが新しい。Pi は時計を持たず、日時が戻ることがあるので、日時より先に比べる。
        let has_removed = |a: &DiskRegister, b: &DiskRegister| b.disks.values().any(|d| a.removed_with_uuid(&d.uuid).is_some());
        if has_removed(self, other) || has_removed(other, self) {
            return has_removed(self, other);
        }
        self.shares_uuid(other)
            && self.disks.values().any(|d| other.disks.values().all(|o| d.registered_at.millis_since(&o.registered_at) > 0))
    }

    /// データ用と parity1 が 1 台ずつ以上ある（以後の操作で台数は増減する）。
    pub fn is_complete(&self) -> bool {
        self.disks.contains_key(&DiskSlot::PARITY1) && !self.data_slots().is_empty()
    }

    /// 最初の構築の 5 台がすべて登録されている。
    pub fn has_initial_layout(&self) -> bool {
        DiskSlot::INITIAL.iter().all(|s| self.disks.contains_key(s))
    }

    /// 登録してある割り当て名（データ用の番号順、続けてパリティ用のレベル順）。
    pub fn slots(&self) -> Vec<DiskSlot> {
        self.disks.keys().copied().collect()
    }

    pub fn data_slots(&self) -> Vec<DiskSlot> {
        self.disks.keys().copied().filter(DiskSlot::is_data).collect()
    }

    pub fn parity_slots(&self) -> Vec<DiskSlot> {
        self.disks.keys().copied().filter(DiskSlot::is_parity).collect()
    }
}
