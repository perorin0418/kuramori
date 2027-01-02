//! 構成の変更に、sync と停止の操作を渡す。

use super::health::Health;
use super::hold::Hold;
use super::parity_state;
use super::runner::Runner;
use super::trial::Trial;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store::Lock;
use crate::protection::domain::protection_setup::SetupState;
use crate::protection::domain::sync_hold::HoldReason;
use crate::protection::domain::sync_run::{RunState, SyncSkip};
use crate::protection::infrastructure::snapraid;
use crate::provisioning::application::change::{Change, Guard, SyncOrder, SyncResult};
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

    fn parity_unfinished(&self) -> bool {
        parity_state::is_unfinished(&self.env)
    }

    fn hold(&self, change_id: &str) -> Outcome<()> {
        Hold::new(self.env.clone()).raise_changing(change_id)
    }

    fn acquire(&self) -> Outcome<Option<Lock>> {
        snapraid::attempt(&self.env)
    }

    fn release(&self, change_id: &str) -> Outcome<()> {
        Hold::new(self.env.clone()).release_changing(change_id)
    }

    fn records_unknown_disk(&self) -> bool {
        snapraid::diff(&self.env).is_err_and(|p| p.cause.contains("not present in the configuration file"))
    }

    fn sync(&self, permit: &Lock, order: &SyncOrder) -> SyncResult {
        let runner = Runner::new(self.env.clone());
        match runner.change_sync(permit, order) {
            RunState::Succeeded { .. } => SyncResult::Done,
            RunState::Skipped(SyncSkip::TooMany { removed, updated, .. }) => match runner.skipped_changes() {
                Some(list) => SyncResult::TooMany {
                    what: format!("最後の sync の後に、削除が {} 件、更新が {} 件あり、件数の上限を超えています。", removed.len(), updated.len()),
                    list: list.token(),
                },
                None => SyncResult::Failed(Problem::new("件数の上限を超えた一覧を記録できませんでした。", "もう一度実行してください。")),
            },
            RunState::Skipped(skip @ SyncSkip::Missing(_)) => {
                let state = RunState::Skipped(skip);
                SyncResult::Failed(Problem::new(state.reason(), state.next()))
            }
            RunState::Skipped(_) => SyncResult::Failed(Problem::new("確認した一覧に無い変更があるので、sync しませんでした。", "一覧を確認してください。")),
            RunState::Held { reason, next } => SyncResult::Failed(Problem::new(reason, next)),
            RunState::Failed { why, .. } => SyncResult::Failed(why),
            RunState::Cancelled => SyncResult::Failed(Problem::new("人が中止しました。", "")),
        }
    }
}
