//! 件数の上限を超えた sync を、1 回だけ通す（INV-0305）。

use super::runner::{Runner, SkippedChanges};
use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store::{self, Lock};
use crate::protection::domain::change_set::{ChangeKind, ChangeSet};
use crate::protection::domain::shared::ConfirmedOperation;
use crate::protection::domain::sync_run::{SyncMode, SyncRun};
use crate::protection::infrastructure::snapraid;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassRequest {
    pub list: SkippedChanges,
    /// 動いているものが終わるまでは空。
    pub confirmation_id: String,
}

impl PassRequest {
    fn key(&self) -> String {
        format!("{}:{}", self.list.id, self.list.changes.digest())
    }
}

/// 確認が済み、実行権も取れた sync。
pub struct ReadyPass {
    lock: Lock,
    changes: ChangeSet,
    runner: Runner,
}

impl ReadyPass {
    pub fn run(self) -> SyncRun {
        self.runner.sync_with(&self.lock, SyncMode::Passed(self.changes))
    }
}

#[derive(Clone)]
pub struct Pass {
    env: Env,
    confirmation: Confirmation,
    runner: Runner,
}

impl Pass {
    pub fn new(env: Env) -> Self {
        Self { confirmation: Confirmation::new(env.clone()), runner: Runner::new(env.clone()), env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("pass.json")
    }

    /// いまの依頼。確認の期限が切れていれば None。
    pub fn current(&self) -> Outcome<Option<PassRequest>> {
        let Some(r) = store::load::<PassRequest>(&self.path())? else { return Ok(None) };
        if r.confirmation_id.is_empty() || self.confirmation.is_waiting(&r.confirmation_id)? {
            return Ok(Some(r));
        }
        store::remove(&self.path())?;
        Ok(None)
    }

    /// 人が見た一覧（`list_id`）を通すことを依頼する。
    pub fn request(&self, list_id: &str) -> Outcome<()> {
        if self.current()?.is_some() {
            return Err(Problem::new("1 回だけ通す依頼が、もうあります。", "その依頼を済ませるか、取り消してください。"));
        }
        let list = self.runner.skipped_changes().filter(|s| s.id == list_id).ok_or_else(|| {
            Problem::new("画面に出した一覧が、新しくなっています。", "画面を開き直して、新しい一覧を確認してください。")
        })?;
        store::save(&self.path(), &PassRequest { list, confirmation_id: String::new() })?;
        self.advance()
    }

    /// 動いているものが無ければ、確認コードを作る。5 秒ごとに呼ぶ。
    pub fn advance(&self) -> Outcome<()> {
        let Some(mut r) = self.current()?.filter(|r| r.confirmation_id.is_empty()) else { return Ok(()) };
        if snapraid::attempt(&self.env)?.is_none() {
            return Ok(());
        }
        let removed = r.list.changes.paths(ChangeKind::Removed).len();
        let updated = r.list.changes.paths(ChangeKind::Updated).len();
        let operation = ConfirmedOperation {
            operation: GuardedOperation::PassSync,
            key: r.key(),
            display: format!("削除 {removed} 件・書き換え {updated} 件（通すと、消したファイルは復元できなくなります）"),
        };
        match self.confirmation.request(operation) {
            Ok(id) => {
                r.confirmation_id = id;
                store::save(&self.path(), &r)
            }
            Err(p) => {
                store::remove(&self.path())?;
                Err(p)
            }
        }
    }

    /// 確認コードを照合し、すぐに実行できるものを返す。
    pub fn confirm(&self, code: &str) -> Outcome<ReadyPass> {
        let r = self.current()?.filter(|r| !r.confirmation_id.is_empty()).ok_or_else(|| {
            Problem::new("確認を待っている依頼がありません。", "「1 回だけ通す」の依頼からやり直してください。")
        })?;
        self.confirmation.confirm(&r.confirmation_id, code, true)?;
        let Some(lock) = snapraid::attempt(&self.env)? else {
            self.confirmation.cancel(&r.confirmation_id, "sync か scrub が始まっていたので、取り消しました。")?;
            store::remove(&self.path())?;
            return Err(Problem::new(
                "確認コードを待つ間に、sync か scrub が始まっていました。依頼は取り消しました。",
                "終わってから、「1 回だけ通す」を依頼し直してください。",
            ));
        };
        self.confirmation.consume(&r.confirmation_id, GuardedOperation::PassSync, &r.key())?;
        store::remove(&self.path())?;
        Ok(ReadyPass { lock, changes: r.list.changes, runner: self.runner.clone() })
    }

    pub fn cancel(&self) -> Outcome<()> {
        if let Some(r) = self.current()? {
            self.confirmation.cancel(&r.confirmation_id, "人が取り消しました。")?;
        }
        store::remove(&self.path())
    }
}
