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
    /// 終わった理由。
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub ended_at: Option<Timestamp>,
}

impl ConfirmationState {
    /// もう使えないか。この後は、記録して消すだけになる。
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Used | Self::Expired | Self::Cancelled)
    }
}

impl ConfirmationRequest {
    pub fn new(id: String, run_id: String, operation: ConfirmedOperation, code: ConfirmationCode, now: Timestamp) -> Self {
        Self { id, run_id, operation, code, created_at: now, mistakes: 0, state: ConfirmationState::Waiting, reason: String::new(), ended_at: None }
    }

    pub fn is_confirmed(&self) -> bool {
        self.state == ConfirmationState::Confirmed
    }

    /// 確認済みの依頼を使う。1 回だけ使える（INV-0501）。
    pub fn spend(&mut self) {
        self.close(ConfirmationState::Used, "");
    }

    pub fn expire(&mut self) {
        self.close(ConfirmationState::Expired, "10 分の期限が切れました。");
    }

    pub fn cancel(&mut self, reason: &str) {
        self.close(ConfirmationState::Cancelled, reason);
    }

    fn close(&mut self, state: ConfirmationState, reason: &str) {
        if !self.state.is_over() {
            self.state = state;
            self.reason = reason.into();
        }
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
            self.cancel("5 回間違えたので取り消しました。");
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
