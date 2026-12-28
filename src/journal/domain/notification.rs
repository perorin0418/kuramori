//! 通知。画面とログには必ず出し、Discord には設定があれば送る。

use super::operation_record::OperationRecord;
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

/// 送り直すまでの秒数。最初の送信と、3 回までの送り直し（INV-0605）。
pub const RETRY_SECONDS: [i64; 3] = [10, 60, 300];

/// 1 件の本文の文字数。Discord の上限（2000 文字）より短くする。
pub const MESSAGE_CHARS: usize = 1800;
const CUT: &str = "…（続きは、画面の履歴にあります）";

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
        self.state = NotificationState::Sent;
    }

    /// 送信を 1 回試みる。成功と分かるまでは、失敗したものとして、次に送り直す時刻を決める。
    pub fn miss(&mut self, now: &Timestamp) {
        self.attempts += 1;
        self.wait_from(now);
    }

    /// 失敗が分かった時刻から、次に送り直すまでの間を数え直す。送信には時間がかかることがある。
    pub fn wait_from(&mut self, now: &Timestamp) {
        match RETRY_SECONDS.get(self.attempts as usize - 1) {
            Some(wait) => self.due = now.plus_seconds(*wait),
            None => self.state = NotificationState::Undelivered,
        }
    }

    /// 送る本文。長すぎるときは理由だけを短くし、「次にすること」は必ず残す。
    pub fn message(record: &OperationRecord) -> String {
        let mut text = format!("【kuramori】{}：{}\n日時：{}", record.kind.label(), record.outcome.label(), record.at.display());
        if !record.target.is_empty() {
            text += &format!("\n対象：{}", record.target);
        }
        let next = if record.next.is_empty() { String::new() } else { format!("\n次にすること：{}", record.next) };
        if !record.reason.is_empty() {
            let reason = format!("\n理由：{}", record.reason);
            let room = MESSAGE_CHARS.saturating_sub(text.chars().count() + next.chars().count());
            if reason.chars().count() <= room {
                text += &reason;
            } else {
                text.extend(reason.chars().take(room.saturating_sub(CUT.chars().count())));
                text += CUT;
            }
        }
        text + &next
    }
}
