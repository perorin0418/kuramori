//! 構成の変更に、sync と停止の操作を渡す。

use super::health::Health;
use super::hold::Hold;
use super::runner::Runner;
use super::trial::Trial;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::protection::domain::change_set::ChangeSet;
use crate::protection::domain::protection_setup::SetupState;
use crate::protection::domain::sync_hold::HoldReason;
use crate::protection::domain::sync_run::{RunState, SyncSkip};
use crate::protection::infrastructure::snapraid;
use crate::provisioning::application::change::{Change, Guard, SyncResult};
use std::collections::BTreeSet;
use std::sync::Arc;

pub struct ChangeGuard {
    env: Env,
}

/// protection の操作をつないだ構成の変更。
pub fn layout_change(env: Env) -> Change {
    Change::new(env.clone(), Arc::new(ChangeGuard { env }))
}

/// 電源が切れる前に進めていた構成の変更があれば、続ける。
pub fn resume_change(env: &Env) -> Outcome<()> {
    let change = layout_change(env.clone());
    match change.resumable()? {
        Some(id) => change.run(&id),
        None => Ok(()),
    }
}

impl Guard for ChangeGuard {
    fn sync_running(&self) -> Outcome<bool> {
        Ok(snapraid::attempt(&self.env)?.is_none())
    }

    fn held_for_recovery(&self) -> Outcome<bool> {
        let hold = Hold::new(self.env.clone()).load()?;
        Ok(hold.reasons.iter().any(|r| matches!(r, HoldReason::Recovering { .. } | HoldReason::Unrecoverable { .. })))
    }

    fn trial_running(&self) -> Outcome<bool> {
        Ok(Trial::new(self.env.clone()).current()?.state == SetupState::Testing)
    }

    fn reboot_waiting(&self) -> Outcome<bool> {
        Ok(Trial::new(self.env.clone()).current()?.state == SetupState::AwaitingReboot)
    }

    fn signs(&self) -> Outcome<Vec<String>> {
        // sync の直前と同じ点検をして、新しい兆候を停止の理由にする。
        Health::new(self.env.clone()).check()?;
        let hold = Hold::new(self.env.clone()).load()?;
        Ok(hold.reasons.iter().filter(|r| matches!(r, HoldReason::DiskSign { .. })).map(HoldReason::describe).collect())
    }

    fn hold(&self, change_id: &str) -> Outcome<()> {
        Hold::new(self.env.clone()).raise_changing(change_id)
    }

    fn release(&self, change_id: &str) -> Outcome<()> {
        Hold::new(self.env.clone()).release_changing(change_id)
    }

    fn sync(&self, flags: &[&str], shown: &BTreeSet<String>, pass_listed: bool) -> SyncResult {
        let runner = Runner::new(self.env.clone());
        let passed: Option<ChangeSet> = if pass_listed { runner.skipped_changes().map(|s| s.changes) } else { None };
        match runner.change_sync(flags, shown, passed.as_ref()) {
            RunState::Succeeded { .. } => SyncResult::Done,
            RunState::Skipped(SyncSkip::TooMany { removed, updated, .. }) => SyncResult::TooMany(format!(
                "最後の sync の後に、削除が {} 件、更新が {} 件あり、件数の上限を超えています。",
                removed.len(),
                updated.len()
            )),
            RunState::Skipped(_) => SyncResult::Failed(Problem::new("確認した一覧に無い変更があるので、sync しませんでした。", "一覧を確認してください。")),
            RunState::Held { reason, next } => SyncResult::Failed(Problem::new(reason, next)),
            RunState::Failed { why, .. } => SyncResult::Failed(why),
        }
    }
}
