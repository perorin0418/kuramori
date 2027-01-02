//! sync の 1 回の実行と、終わり方。

use super::change_limit::ChangeLimit;
use super::shared::DiskSlot;
use crate::foundation::domain::problem::Problem;
use crate::journal::domain::operation_record::OperationOutcome;

/// 履歴に残すファイルの一覧の上限。
const MAX_FILES: usize = 1000;

/// 点検で満たさないものがあり、実行しなかった理由（sync の見送り）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncSkip {
    Missing(Vec<(DiskSlot, String)>),
    TooMany { removed: Vec<String>, updated: Vec<String>, limit: ChangeLimit },
    /// 1 回だけ通す一覧に無い変更。
    NotConfirmed(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunState {
    Succeeded { unchanged: bool },
    Skipped(SyncSkip),
    Held { reason: String, next: String },
    Failed { why: Problem, files: Vec<String> },
    /// 構成の変更の人の中止で、途中で止めた。
    Cancelled,
}

impl From<Problem> for RunState {
    fn from(why: Problem) -> Self {
        Self::Failed { why, files: vec![] }
    }
}

impl RunState {
    pub fn outcome(&self) -> OperationOutcome {
        match self {
            Self::Succeeded { .. } => OperationOutcome::Succeeded,
            Self::Skipped(_) => OperationOutcome::Skipped,
            Self::Held { .. } => OperationOutcome::Held,
            Self::Failed { .. } => OperationOutcome::Failed,
            Self::Cancelled => OperationOutcome::Cancelled,
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self, Self::Succeeded { .. })
    }

    pub fn reason(&self) -> String {
        match self {
            Self::Succeeded { unchanged: true } => "前の sync から変更はありません。".into(),
            Self::Succeeded { .. } => String::new(),
            Self::Skipped(SyncSkip::Missing(disks)) => {
                let each: Vec<String> = disks.iter().map(|(s, why)| format!("{s}（{why}）")).collect();
                format!("HDD がそろっていません：{}。", each.join("、"))
            }
            Self::Skipped(SyncSkip::TooMany { removed, updated, limit }) => {
                format!("削除 {} 件・書き換え {} 件が、件数の上限（{}）を超えました。", removed.len(), updated.len(), limit.describe())
            }
            Self::Skipped(SyncSkip::NotConfirmed(files)) => format!("確認した一覧に無い変更が {} 件あります。", files.len()),
            Self::Held { reason, .. } => format!("{reason}。"),
            Self::Failed { why, .. } => why.cause.clone(),
            Self::Cancelled => "人が中止したので、止めました。".into(),
        }
    }

    pub fn next(&self) -> String {
        match self {
            Self::Succeeded { .. } | Self::Cancelled => String::new(),
            Self::Skipped(SyncSkip::Missing(_)) => "HDD の接続と電源を確認し、画面の「交換」を開いてください。".into(),
            Self::Skipped(SyncSkip::TooMany { .. }) => {
                "画面の「状態」で一覧を確認してください。間違って消したものがあれば「復元」、意図した変更なら「1 回だけ通す」を選んでください。".into()
            }
            Self::Skipped(SyncSkip::NotConfirmed(_)) => "一覧を確認して、「1 回だけ通す」を依頼し直してください。".into(),
            Self::Held { next, .. } => next.clone(),
            Self::Failed { why, .. } => why.next.clone(),
        }
    }

    pub fn files(&self) -> Vec<String> {
        let all: Vec<String> = match self {
            Self::Skipped(SyncSkip::TooMany { removed, updated, .. }) => removed.iter().chain(updated).cloned().collect(),
            Self::Skipped(SyncSkip::NotConfirmed(files)) | Self::Failed { files, .. } => files.clone(),
            _ => vec![],
        };
        all.into_iter().take(MAX_FILES).collect()
    }
}

/// sync の範囲。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncMode {
    /// 毎晩の sync。
    Nightly,
    /// 人が確認した一覧の変更だけを、1 回だけ通す。
    Passed(super::change_set::ChangeSet),
    /// 動作の試験。このフォルダの中だけの変更なら、件数の上限を使わない（INV-0302）。
    Trial(Vec<String>),
    /// 上限の試験。この 1 回だけ、上限を 0 件にする。
    TrialLimit,
}

impl SyncMode {
    pub fn is_trial(&self) -> bool {
        matches!(self, Self::Trial(_) | Self::TrialLimit)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRun {
    pub mode: SyncMode,
    pub state: RunState,
}

/// 直近の sync の回。始める前に未完了で残し、終わったら上書きする（INV-0319）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LastRun {
    pub started_at: crate::foundation::domain::timestamp::Timestamp,
    pub succeeded: bool,
}

/// ごみ箱を消してよい、直近の sync の回の古さの上限。
pub const PURGE_AFTER_SYNC_SECONDS: i64 = 48 * 3600;

impl LastRun {
    /// ごみ箱を消してよいなら、「これより前に移したファイルだけ」を表す日時を返す（INV-0318）。
    pub fn purge_basis(
        &self,
        now: &crate::foundation::domain::timestamp::Timestamp,
        released_at: Option<&crate::foundation::domain::timestamp::Timestamp>,
    ) -> Option<crate::foundation::domain::timestamp::Timestamp> {
        let recent = now.seconds_since(&self.started_at) <= PURGE_AFTER_SYNC_SECONDS;
        let after_release = released_at.is_none_or(|at| self.started_at.millis_since(at) > 0);
        (self.succeeded && recent && after_release).then_some(self.started_at)
    }
}
