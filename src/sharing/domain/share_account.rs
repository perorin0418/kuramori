//! 共有に接続する、ただ 1 組のユーザー名とパスワード。

use crate::foundation::domain::problem::{Outcome, Problem};

/// 家の全員が使うユーザー名（固定）。
pub const USER: &str = "kuramori";

pub const RULE: &str = "8〜64 文字の半角の英数字と記号（空白と全角は使えません）";

#[derive(Clone, Copy, Debug)]
pub struct ShareAccount;

impl ShareAccount {
    pub fn check_password(password: &str) -> Outcome<()> {
        if (8..=64).contains(&password.len()) && password.bytes().all(|b| b.is_ascii_graphic()) {
            return Ok(());
        }
        Err(Problem::new("パスワードがルールに合っていません。", format!("{RULE}にしてください。")))
    }
}
