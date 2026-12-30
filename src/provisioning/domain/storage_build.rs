//! NAS の構築の段階。

use super::shared::{DiskCapacity, DiskIdentity, DiskSlot};
use crate::foundation::domain::problem::{Outcome, Problem};
use serde::{Deserialize, Serialize};
use super::storage_layout::{content_parity_capacity, content_slots};
use std::collections::BTreeMap;

pub const DEFAULT_MINFREE: u64 = 50_000_000_000;
const SMALLEST_MINFREE: i64 = 1_000_000_000;
const SMALL_DISK: u64 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildState {
    Planning,
    Assigned,
    Initialized,
    Pooled,
    Configured,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageBuild {
    pub id: String,
    pub state: BuildState,
    pub assigned: BTreeMap<DiskSlot, DiskIdentity>,
    pub owner: String,
    pub minfree: u64,
}

impl StorageBuild {
    pub fn new(id: String) -> Self {
        Self { id, state: BuildState::Planning, assigned: BTreeMap::new(), owner: String::new(), minfree: DEFAULT_MINFREE }
    }

    pub fn is_configured(&self) -> bool {
        self.state == BuildState::Configured
    }

    pub fn has_pool(&self) -> bool {
        self.state >= BuildState::Pooled
    }

    /// 割り当てる。容量は `registered`（登録済みの HDD）とも比べる（INV-0207）。
    pub fn assign(
        &mut self,
        wanted: &BTreeMap<DiskSlot, DiskIdentity>,
        registered: &BTreeMap<DiskSlot, DiskIdentity>,
    ) -> Outcome<()> {
        if self.state > BuildState::Assigned {
            return Err(Problem::new("5 台の初期化は済んでいるので、割り当てを変えられません。", "このまま構築を続けてください。"));
        }
        let mut all = self.assigned.clone();
        all.extend(registered.clone());
        all.extend(wanted.clone());
        let ids: Vec<&DiskIdentity> = all.values().collect();
        if let Some(twice) = ids.iter().enumerate().find_map(|(i, a)| ids[..i].contains(a).then_some(a)) {
            return Err(Problem::new(
                format!("同じ HDD を 2 つの割り当て名に使えません（{}）。", twice.describe()),
                "割り当て名ごとに、別の HDD を選んでください。",
            ));
        }
        check_parity(&all.iter().map(|(s, d)| (*s, d.capacity)).collect())?;
        self.assigned = all;
        self.state = BuildState::Assigned;
        Ok(())
    }

    /// この対応表が、いまの構築のものか。登録を取り消す途中では、割り当てに無い HDD が対応表に残る。
    /// 接続位置は、接続し直すと変わるので比べない。
    pub fn owns(&self, disks: &BTreeMap<DiskSlot, DiskIdentity>) -> bool {
        let same = |a: &DiskIdentity, b: &DiskIdentity| (&a.model, &a.serial, a.capacity) == (&b.model, &b.serial, b.capacity);
        let mut known = disks.iter().filter_map(|(slot, d)| Some((self.assigned.get(slot)?, d))).peekable();
        known.peek().is_some() && known.all(|(a, d)| same(a, d))
    }

    pub fn finish_initialization(&mut self) {
        if self.state <= BuildState::Assigned {
            self.state = BuildState::Initialized;
        }
    }

    pub fn replace_failed(&mut self, slot: DiskSlot) {
        self.assigned.remove(&slot);
        self.state = BuildState::Planning;
    }

    pub fn smallest_data(&self) -> Option<DiskCapacity> {
        self.assigned.iter().filter(|(s, _)| !s.is_parity()).map(|(_, d)| d.capacity).min()
    }

    /// 1 TB 未満のデータ用の HDD。残す空きの注意を出す。
    pub fn small_disks(&self) -> Vec<(DiskSlot, DiskCapacity)> {
        self.assigned.iter().filter(|(s, d)| !s.is_parity() && d.capacity.0 < SMALL_DISK).map(|(s, d)| (*s, d.capacity)).collect()
    }

    /// パリティ用と同じ容量のデータ用の HDD。残す空きを小さくすると、パリティが収まらないおそれがある。
    pub fn as_large_as_parity(&self) -> Vec<DiskSlot> {
        let Some(parity) = self.assigned.get(&DiskSlot::PARITY1) else { return vec![] };
        self.assigned.iter().filter(|(s, d)| !s.is_parity() && d.capacity == parity.capacity).map(|(s, _)| *s).collect()
    }

    pub fn set_minfree(&mut self, bytes: i64) -> Outcome<()> {
        let fits = self.smallest_data().is_none_or(|c| (bytes as u64) < c.0);
        if bytes < SMALLEST_MINFREE || !fits {
            return Err(Problem::new(
                "残す空きの値が正しくありません。",
                "1 GB 以上で、一番小さいデータ用の HDD の容量より小さい整数を入れてください。",
            ));
        }
        self.minfree = bytes as u64;
        Ok(())
    }
}

pub fn check_parity(capacities: &BTreeMap<DiskSlot, DiskCapacity>) -> Outcome<()> {
    if !crate::inventory::domain::disk_survey::parity_is_largest(capacities) {
        return Err(Problem::new(
            "パリティ用の HDD の容量が足りません。",
            "パリティ用には、データ用のどの HDD の容量以上でもある HDD を割り当ててください。",
        ));
    }
    // content ファイルを置くパリティ用は、その分の余裕が要る（INV-0X84Z462-CONTENT-PLACE）。
    let Some(largest) = capacities.iter().filter(|(s, _)| s.is_data()).map(|(_, c)| c.0).max() else { return Ok(()) };
    let required = content_parity_capacity(largest);
    for slot in content_slots(capacities.keys().copied()).into_iter().filter(DiskSlot::is_parity) {
        if capacities[&slot].0 < required {
            return Err(Problem::new(
                format!("{slot} には content ファイルも置くので、容量が {required} バイト以上必要です。"),
                format!("{required} バイト以上の HDD を割り当ててください。"),
            ));
        }
    }
    Ok(())
}
