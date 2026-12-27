//! 通知。画面とログには必ず出し、Discord には設定があれば送る。

use super::operation_record::OperationRecord;
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

/// 送り直すまでの秒数。最初の送信と、3 回までの送り直し（INV-0605）。
pub const RETRY_SECONDS: [i64; 3] = [10, 60, 300];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationState {
    Pending,
    Sent,
    Undelivered,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub record: OperationRecord,
    pub state: NotificationState,
    pub attempts: u32,
    pub due: Timestamp,
}

impl Notification {
    pub fn new(record: OperationRecord, now: Timestamp) -> Self {
        Self { record, state: NotificationState::Pending, attempts: 0, due: now }
    }

    pub fn is_due(&self, now: &Timestamp) -> bool {
        self.state == NotificationState::Pending && now.millis_since(&self.due) >= 0
    }

    pub fn deliver(&mut self) {
        self.attempts += 1;
        self.state = NotificationState::Sent;
    }

    /// 送信に失敗した。送り直しの回数が残っていれば待ち、無ければあきらめる。
    pub fn miss(&mut self, now: &Timestamp) {
        self.attempts += 1;
        match RETRY_SECONDS.get(self.attempts as usize - 1) {
            Some(wait) => self.due = now.plus_seconds(*wait),
            None => self.state = NotificationState::Undelivered,
        }
    }

    pub fn message(record: &OperationRecord) -> String {
        let mut text = format!("【kuramori】{}：{}\n日時：{}", record.kind.label(), record.outcome.label(), record.at.display());
        if !record.target.is_empty() {
            text += &format!("\n対象：{}", record.target);
        }
        if !record.reason.is_empty() {
            text += &format!("\n理由：{}", record.reason);
        }
        if !record.next.is_empty() {
            text += &format!("\n次にすること：{}", record.next);
        }
        text
    }
}
