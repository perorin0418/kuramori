//! 件数の上限。これを超える削除か書き換えがあれば、sync を見送る。

use crate::foundation::domain::problem::{Outcome, Problem};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeLimit {
    pub max_removed: u64,
    pub max_updated: u64,
}

impl Default for ChangeLimit {
    fn default() -> Self {
        Self { max_removed: 100, max_updated: 500 }
    }
}

impl ChangeLimit {
    /// 画面で入力した文字を読む。0 以上の整数だけを受け付ける（INV-0312）。
    pub fn parse(removed: &str, updated: &str) -> Outcome<Self> {
        let number = |text: &str| {
            let text = text.trim();
            // TOML の整数に収まる大きさまでとする。
            (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.parse::<u64>().ok().filter(|n| *n <= i64::MAX as u64))
                .flatten()
                .ok_or_else(|| Problem::new("件数の上限が正しくありません。", "0 以上の整数を、半角の数字で入れてください。"))
        };
        Ok(Self { max_removed: number(removed)?, max_updated: number(updated)? })
    }

    /// ちょうどの件数は通す（INV-0304）。
    pub fn allows(&self, removed: u64, updated: u64) -> bool {
        removed <= self.max_removed && updated <= self.max_updated
    }

    /// どちらか 1 つでも大きくなるか。
    pub fn is_raised_from(&self, now: &ChangeLimit) -> bool {
        self.max_removed > now.max_removed || self.max_updated > now.max_updated
    }

    /// 確認の照合用の値。
    pub fn key(&self) -> String {
        format!("max_removed={},max_updated={}", self.max_removed, self.max_updated)
    }

    pub fn describe(&self) -> String {
        format!("削除 {} 件・書き換え {} 件", self.max_removed, self.max_updated)
    }
}
