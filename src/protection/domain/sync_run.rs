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
        }
    }

    pub fn next(&self) -> String {
        match self {
            Self::Succeeded { .. } => String::new(),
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
