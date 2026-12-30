//! 確認コードで確認する操作。確認する内容は依頼する側が作り、ここでは中身を解釈しない。

use serde::{Deserialize, Serialize};

/// 確認コードを求める 8 つの操作（POL-0501-SCOPE）。ここに無い操作には求めない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardedOperation {
    Initialize,
    Restore,
    RebuildParity,
    PassSync,
    RaiseLimit,
    AcceptLoss,
    SharePassword,
    LayoutChange,
}

impl GuardedOperation {
    pub const ALL: [GuardedOperation; 8] = [
        Self::Initialize,
        Self::Restore,
        Self::RebuildParity,
        Self::PassSync,
        Self::RaiseLimit,
        Self::AcceptLoss,
        Self::SharePassword,
        Self::LayoutChange,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Initialize => "HDD の初期化（中のデータはすべて消えます）",
            Self::Restore => "復元",
            Self::RebuildParity => "パリティの再作成",
            Self::PassSync => "件数の上限を超えた sync を 1 回だけ通す",
            Self::RaiseLimit => "件数の上限の引き上げ",
            Self::AcceptLoss => "復元できないファイルが残ったままの sync の再開",
            Self::SharePassword => "共有フォルダのパスワードの設定",
            Self::LayoutChange => "HDD の構成の変更",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedOperation {
    pub operation: GuardedOperation,
    /// 照合用の値。使うときに、完全に一致しなければ拒否する。
    pub key: String,
    /// 端末と画面に出す文。
    pub display: String,
}

impl ConfirmedOperation {
    pub fn matches(&self, operation: GuardedOperation, key: &str) -> bool {
        self.operation == operation && self.key == key
    }
}
