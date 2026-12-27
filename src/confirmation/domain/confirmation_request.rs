//! 確認の依頼。1 回限りの確認コードを持つ。

use super::confirmed_operation::ConfirmedOperation;
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

pub const EXPIRY_SECONDS: i64 = 600;
pub const MAX_MISTAKES: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationState {
    Waiting,
    Confirmed,
    Used,
    Expired,
    Cancelled,
}

/// 8 桁の数字。ログに出ないように、Debug では伏せる。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationCode(String);

impl ConfirmationCode {
    pub fn new(digits: String) -> Self {
        Self(digits)
    }
}

impl std::fmt::Debug for ConfirmationCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConfirmationCode(********)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationRequest {
    pub id: String,
    pub run_id: String,
    pub operation: ConfirmedOperation,
    code: ConfirmationCode,
    pub created_at: Timestamp,
    pub mistakes: u32,
    pub state: ConfirmationState,
}

impl ConfirmationRequest {
    pub fn new(id: String, run_id: String, operation: ConfirmedOperation, code: ConfirmationCode, now: Timestamp) -> Self {
        Self { id, run_id, operation, code, created_at: now, mistakes: 0, state: ConfirmationState::Waiting }
    }

    /// 端末に出すためだけに使う（INV-0502）。
    pub fn code_for_terminal(&self) -> &str {
        &self.code.0
    }

    pub fn expires_at(&self) -> Timestamp {
        self.created_at.plus_seconds(EXPIRY_SECONDS)
    }

    /// 作ってから 10 分が過ぎたか。時刻が作った時より前に戻っていたら、期限を数えられないので、過ぎたものとする。
    pub fn is_expired(&self, now: &Timestamp) -> bool {
        let elapsed = now.millis_since(&self.created_at);
        !(0..EXPIRY_SECONDS * 1000).contains(&elapsed)
    }

    /// 入力を照合する。`also` は、依頼した側の照合（HDD のシリアル）の結果。
    pub fn confirm(&mut self, input: &str, also: bool) -> bool {
        if self.state == ConfirmationState::Waiting && normalize(input) == self.code.0 && also {
            self.state = ConfirmationState::Confirmed;
            return true;
        }
        self.mistakes += 1;
        if self.mistakes >= MAX_MISTAKES {
            self.state = ConfirmationState::Cancelled;
        }
        false
    }
}

/// 空白とハイフンを除き、全角の数字を半角にする。
pub fn normalize(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '－' | 'ー' | '‐' | '−'))
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            other => other,
        })
        .collect()
}
