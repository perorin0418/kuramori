//! HDD の交換。

use super::shared::{DiskCapacity, DiskIdentity, DiskSlot};
use crate::provisioning::domain::storage_layout::{content_parity_capacity, content_slots};
use crate::foundation::domain::problem::{Outcome, Problem};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const GB: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplacementState {
    Detected,
    Holding,
    Initializing,
    Initialized,
    Restoring,
    Completed,
    Withdrawn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskReplacement {
    pub id: String,
    pub run_id: String,
    pub slot: DiskSlot,
    pub state: ReplacementState,
    /// 最初に外す HDD。
    pub old: DiskIdentity,
    /// この交換で外した HDD の UUID。交換用には選べない（INV-0415）。
    pub removed: Vec<String>,
    /// 同じ HDD の識別情報。ファイルシステムを読めなくなった HDD は、これで見分ける。
    #[serde(default)]
    pub removed_disks: Vec<DiskIdentity>,
    /// まだ読める HDD を、故障の兆候で交換している。
    pub by_sign: bool,
    /// 動いている sync が無いことを確かめ、取り外せる状態にした。
    pub can_unplug: bool,
    pub initialization_id: String,
    pub registered: bool,
    pub recovery_id: String,
    /// 直近に成功した sync の時点の、この HDD のファイルの合計。
    pub file_bytes: u64,
    /// 停止とプールの理由を取り除くところまで済んだか。
    pub settled: bool,
    pub reason: String,
    /// 復元をあきらめた。欠けている残りの HDD の交換には、台数の条件を当てはめない（INV-0407）。
    #[serde(default)]
    pub given_up: bool,
    /// 中止中の変更で、復元をあきらめて始めた交換の、復元できないもの。空でなければ、初期化の後にそのままあきらめる。
    #[serde(default)]
    pub given_up_files: Vec<String>,
}

impl DiskReplacement {
    pub fn is_open(&self) -> bool {
        !matches!(self.state, ReplacementState::Completed | ReplacementState::Withdrawn)
    }

    /// 確認コードで復元をあきらめて始めた、終わっていない交換か。
    pub fn gave_up_at_start(&self) -> bool {
        self.is_open() && !self.given_up_files.is_empty()
    }

    /// この交換で外した HDD か。`serial_is_shared` は、同じシリアルの HDD がほかにもあること（シリアルでは見分けられない）。
    pub fn has_removed(&self, uuids: &[String], identity: &DiskIdentity, serial_is_shared: bool) -> bool {
        let same = |d: &DiskIdentity| (&d.model, &d.serial, d.capacity) == (&identity.model, &identity.serial, identity.capacity);
        uuids.iter().any(|u| self.removed.contains(u))
            || (!serial_is_shared && !identity.serial.is_empty() && self.removed_disks.iter().any(same))
    }
}

/// 交換用の HDD に要る容量（INV-0408）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapacityRange {
    pub min: DiskCapacity,
    pub max: Option<DiskCapacity>,
    /// content ファイルを置くパリティ用の容量。データ用にその 2% を加えた容量が、これ以下であること。
    pub content_parity: Option<DiskCapacity>,
}

impl CapacityRange {
    pub fn of(slot: DiskSlot, capacities: &BTreeMap<DiskSlot, DiskCapacity>, file_bytes: u64) -> Self {
        let content: Vec<DiskSlot> = content_slots(capacities.keys().copied()).into_iter().filter(DiskSlot::is_parity).collect();
        if slot.is_parity() {
            let data = capacities.iter().filter(|(s, _)| !s.is_parity()).map(|(_, c)| c.0).max().unwrap_or(0);
            let min = if content.contains(&slot) { content_parity_capacity(data) } else { data };
            return Self { min: DiskCapacity::from_bytes(min), max: None, content_parity: None };
        }
        // 2% と 1 GB は、XFS の管理領域の分。端数は切り上げる。
        let needed = file_bytes + file_bytes.div_ceil(50) + GB;
        let old = capacities.get(&slot).map_or(needed, |c| c.0);
        Self {
            min: DiskCapacity::from_bytes(needed.min(old)),
            max: capacities.iter().filter(|(s, _)| s.is_parity()).map(|(_, c)| *c).min(),
            content_parity: content.iter().filter_map(|s| capacities.get(s)).copied().min(),
        }
    }

    pub fn check(&self, capacity: DiskCapacity) -> Outcome<()> {
        let refused = || format!("この HDD の容量（{capacity}、{} バイト）では交換できません。", grouped(capacity.0));
        if capacity < self.min || self.max.is_some_and(|m| capacity > m) {
            return Err(Problem::new(refused(), format!("必要な容量は、{}です。別の HDD を選んでください。", self.describe())));
        }
        let needed = content_parity_capacity(capacity.0);
        if let Some(parity) = self.content_parity.filter(|p| needed > p.0) {
            return Err(Problem::new(
                refused(),
                format!(
                    "content ファイルを置くパリティ用には {} バイトの容量が要りますが、いまは {} バイトです。容量の小さい HDD を選んでください。",
                    grouped(needed),
                    grouped(parity.0)
                ),
            ));
        }
        Ok(())
    }

    pub fn describe(&self) -> String {
        let min = format!("{}（{} バイト）以上", self.min, grouped(self.min.0));
        // content ファイルの分を引いた上限も合わせて、小さい方を示す。
        let by_content = self.content_parity.map(|p| DiskCapacity::from_bytes(p.0 / 51 * 50 + (p.0 % 51).saturating_sub(1)));
        match self.max.into_iter().chain(by_content).min() {
            Some(max) => format!("{min}、{max}（{} バイト）以下", grouped(max.0)),
            None => min,
        }
    }
}

/// 3 桁ごとに区切る。
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let parts: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|c| std::str::from_utf8(c).ok()).collect();
    parts.join(",")
}
