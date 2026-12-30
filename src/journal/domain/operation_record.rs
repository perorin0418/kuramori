//! 操作の終わり方の記録。確認コードと Webhook の URL は入れない（INV-0603）。

use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Software,
    Build,
    Initialization,
    Pool,
    Trial,
    Sync,
    Scrub,
    Restore,
    ParityRebuild,
    Replacement,
    Confirmation,
    Overdue,
    Share,
    TrashPurge,
    LayoutChange,
}

impl OperationKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Software => "ソフトの導入",
            Self::Build => "構築",
            Self::Initialization => "HDD の初期化",
            Self::Pool => "プールの切り替え",
            Self::Trial => "動作の試験",
            Self::Sync => "sync",
            Self::Scrub => "scrub",
            Self::Restore => "復元",
            Self::ParityRebuild => "パリティの再作成",
            Self::Replacement => "HDD の交換",
            Self::Confirmation => "操作の確認",
            Self::Overdue => "日数の超過",
            Self::Share => "ファイル共有",
            Self::TrashPurge => "ごみ箱の自動削除",
            Self::LayoutChange => "構成の変更",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationOutcome {
    Succeeded,
    /// 点検で満たさないものがあり、実行しなかった。
    Skipped,
    /// 停止の理由があり、実行しなかった。
    Held,
    Failed,
    Interrupted,
    /// 復元できないファイルが残った。
    Incomplete,
    /// 復元できないファイルを受け入れた。
    Accepted,
    Cancelled,
    Expired,
    Used,
    /// プールを読み取り専用にした。
    Restricted,
    /// プールを書き込みできる状態に戻した。
    Released,
    Warned,
}

impl OperationOutcome {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Succeeded => "成功",
            Self::Skipped => "見送り",
            Self::Held => "停止",
            Self::Failed => "失敗",
            Self::Interrupted => "中断",
            Self::Incomplete => "復元できないファイルあり",
            Self::Accepted => "受け入れ済み",
            Self::Cancelled => "取り消し",
            Self::Expired => "期限切れ",
            Self::Used => "使用済み",
            Self::Restricted => "読み取り専用にした",
            Self::Released => "書き込みできる状態に戻した",
            Self::Warned => "警告",
        }
    }

    /// 通知するものか。見送り・停止・失敗・中断・復元できないファイル・HDD の欠け・日数の超過（REQ-0012-02）。
    pub fn needs_notice(&self) -> bool {
        matches!(
            self,
            Self::Skipped | Self::Held | Self::Failed | Self::Interrupted | Self::Incomplete | Self::Restricted | Self::Warned
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    /// 実行ごとの ID。
    pub id: String,
    pub kind: OperationKind,
    pub outcome: OperationOutcome,
    pub at: Timestamp,
    pub target: String,
    pub reason: String,
    /// 次にすること。
    #[serde(default)]
    pub next: String,
    /// もとになった構築・初期化・復元・交換の ID。
    #[serde(default)]
    pub work_id: String,
    #[serde(default)]
    pub files: Vec<String>,
}
