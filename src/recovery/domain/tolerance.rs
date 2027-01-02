//! パリティで復元できる台数の条件と、その免除（INV-0407）。

use super::shared::DiskSlot;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// `target` の交換で台数が足りないとき、`target` のほかに復元に使えない割り当て名を返す。
/// `rewritten` は、別の段のパリティを書き込み始めたまま中止した HDD。復元に使えない。
pub fn exceeded(target: DiskSlot, missing: &[DiskSlot], rewritten: Option<DiskSlot>, parity: usize) -> Option<Vec<DiskSlot>> {
    // データ用がそろっていれば、パリティはそこから計算し直せる。
    if target.is_parity() && !missing.iter().any(DiskSlot::is_data) {
        return None;
    }
    let others: BTreeSet<DiskSlot> = missing.iter().copied().chain(rewritten).filter(|s| *s != target).collect();
    (others.len() + 1 > parity).then(|| others.into_iter().collect())
}

/// 復元をあきらめることを受け入れた後の、台数の条件の免除。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Waiver(BTreeSet<DiskSlot>);

impl Waiver {
    pub fn applies(&self, slot: DiskSlot) -> bool {
        self.0.contains(&slot)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 欠けていない割り当て名を外す。
    pub fn keep(&mut self, missing: &[DiskSlot]) {
        self.0.retain(|s| missing.contains(s));
    }

    /// 交換が終わった割り当て名を外し、受け入れた後に残った欠けを加える。
    pub fn after_replacement(&mut self, done: DiskSlot, left: &[DiskSlot]) {
        self.0.remove(&done);
        self.0.extend(left.iter().copied().filter(|s| *s != done));
    }
}
