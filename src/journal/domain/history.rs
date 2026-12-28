//! 履歴。追加だけができ、1 年を過ぎたものは削除する。

use super::operation_record::{OperationKind, OperationOutcome, OperationRecord};
use crate::foundation::domain::timestamp::Timestamp;

pub const RETENTION_DAYS: i64 = 365;
pub const OVERDUE_HOURS: i64 = 72;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub records: Vec<OperationRecord>,
    /// 読み取れなかった行。書き直すときも、失わないようにそのまま残す。
    pub damaged: Vec<String>,
}

/// 1 日 1 回の確認を、いつ行うか。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DailyCheck {
    done: Option<String>,
    failed_at: Option<Timestamp>,
}

impl DailyCheck {
    /// その日にまだ成功していなければ行う。失敗したら、5 分おきにやり直す。
    pub fn is_due(&self, now: &Timestamp) -> bool {
        self.done.as_ref() != Some(&now.date()) && self.failed_at.is_none_or(|at| !(0..300).contains(&now.seconds_since(&at)))
    }

    pub fn end(&mut self, now: &Timestamp, succeeded: bool) {
        if succeeded {
            self.done = Some(now.date());
        }
        self.failed_at = (!succeeded).then_some(*now);
    }
}

impl History {
    pub fn has(&self, id: &str) -> bool {
        self.records.iter().any(|r| r.id == id)
    }

    /// 同じ実行の ID の記録は、1 件しか受け付けない（INV-0601）。加えたら true。
    pub fn append(&mut self, record: OperationRecord) -> bool {
        if self.has(&record.id) {
            return false;
        }
        self.records.push(record);
        true
    }

    pub fn last(&self, kind: OperationKind, outcome: OperationOutcome) -> Option<&OperationRecord> {
        self.records.iter().rev().find(|r| r.kind == kind && r.outcome == outcome)
    }

    pub fn latest(&self, kind: OperationKind) -> Option<&OperationRecord> {
        self.records.iter().rev().find(|r| r.kind == kind)
    }

    /// 365 日を過ぎた記録を消す。最後に成功した sync と、構築が済んだ記録は残す（INV-0602）。
    pub fn prune(&mut self, now: &Timestamp) -> usize {
        let keep: Vec<String> = [OperationKind::Sync, OperationKind::Build]
            .iter()
            .filter_map(|k| self.last(*k, OperationOutcome::Succeeded))
            .map(|r| r.id.clone())
            .collect();
        let before = self.records.len();
        self.records.retain(|r| now.seconds_since(&r.at) <= RETENTION_DAYS * 86400 || keep.contains(&r.id));
        before - self.records.len()
    }

    /// 日数を数える起点。最後に成功した sync、無ければ構築が済んだとき。
    pub fn protected_since(&self) -> Option<&OperationRecord> {
        self.last(OperationKind::Sync, OperationOutcome::Succeeded)
            .or_else(|| self.last(OperationKind::Build, OperationOutcome::Succeeded))
    }

    /// 72 時間を過ぎていれば、過ぎた時間（POL-0601-OVERDUE）。
    pub fn overdue_hours(&self, now: &Timestamp) -> Option<i64> {
        let elapsed = now.millis_since(&self.protected_since()?.at);
        (elapsed > OVERDUE_HOURS * 3_600_000).then_some(elapsed / 3_600_000)
    }
}
