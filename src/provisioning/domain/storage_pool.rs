//! プールを読み取り専用にする理由。1 つでも残っていれば、書き込みできる状態にしない。

use super::shared::DiskSlot;
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

pub const WATCH_SECONDS: i64 = 300;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum PoolReason {
    Missing { slot: DiskSlot },
    /// 交換中。登録が済むまで、外す HDD をプールとマウントから除く。
    Replacing { slot: DiskSlot, work_id: String, detached: bool },
    /// 構成の変更中で、書き込みを止めている。
    Changing { change_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolState {
    Unmounted,
    ReadWrite,
    ReadOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoragePool {
    pub reasons: Vec<PoolReason>,
}

impl StoragePool {
    /// 加えたら true。既にあれば変えない。
    pub fn add_missing(&mut self, slot: DiskSlot) -> bool {
        let new = !self.is_missing(slot);
        if new {
            self.reasons.push(PoolReason::Missing { slot });
        }
        new
    }

    pub fn is_missing(&self, slot: DiskSlot) -> bool {
        self.reasons.iter().any(|r| matches!(r, PoolReason::Missing { slot: s } if *s == slot))
    }

    pub fn missing(&self) -> Vec<DiskSlot> {
        self.reasons.iter().filter_map(|r| if let PoolReason::Missing { slot } = r { Some(*slot) } else { None }).collect()
    }

    pub fn remove_missing(&mut self, slot: DiskSlot) {
        self.reasons.retain(|r| !matches!(r, PoolReason::Missing { slot: s } if *s == slot));
    }

    pub fn begin_replacing(&mut self, slot: DiskSlot, work_id: &str) {
        self.reasons.retain(|r| !matches!(r, PoolReason::Replacing { .. }));
        self.reasons.push(PoolReason::Replacing { slot, work_id: work_id.to_string(), detached: false });
    }

    pub fn set_detached(&mut self, slot: DiskSlot, value: bool) {
        for r in &mut self.reasons {
            if let PoolReason::Replacing { slot: s, detached, .. } = r
                && *s == slot
            {
                *detached = value;
            }
        }
    }

    pub fn end_replacing(&mut self, work_id: &str) {
        self.reasons.retain(|r| !matches!(r, PoolReason::Replacing { work_id: w, .. } if w == work_id));
    }

    pub fn is_detached(&self, slot: DiskSlot) -> bool {
        self.reasons.iter().any(|r| matches!(r, PoolReason::Replacing { slot: s, detached: true, .. } if *s == slot))
    }

    pub fn begin_change(&mut self, change_id: &str) {
        if !self.reasons.iter().any(|r| matches!(r, PoolReason::Changing { change_id: c } if c == change_id)) {
            self.reasons.push(PoolReason::Changing { change_id: change_id.to_string() });
        }
    }

    pub fn end_change(&mut self, change_id: &str) {
        self.reasons.retain(|r| !matches!(r, PoolReason::Changing { change_id: c } if c == change_id));
    }

    pub fn describe(&self) -> String {
        let text = |r: &PoolReason| match r {
            PoolReason::Missing { slot } => format!("{slot} が欠けている"),
            PoolReason::Replacing { slot, .. } => format!("{slot} を交換している"),
            PoolReason::Changing { .. } => "構成を変更している".to_string(),
        };
        self.reasons.iter().map(text).collect::<Vec<_>>().join("、")
    }
}

/// 点検する時刻か（POL-0201-WATCH）。時計が戻ったときも点検する。
pub fn watch_is_due(last: Option<&Timestamp>, now: &Timestamp) -> bool {
    last.is_none_or(|l| !(0..WATCH_SECONDS).contains(&now.seconds_since(l)))
}

/// ほかのコンテキストに渡す、プールの利用状態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolAccess {
    /// 構築が済んでいる。
    pub built: bool,
    pub state: PoolState,
    /// プールの所有者の Linux のユーザー。
    pub owner: String,
    /// HDD ごとに残す空き（バイト）。どの HDD の空きもこれを下回ると、新しいファイルやフォルダを作れない。
    pub minfree: u64,
}
