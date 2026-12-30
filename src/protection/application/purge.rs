//! ごみ箱の自動削除をしてよいかの判定。

use super::hold::Hold;
use super::runner::{OWNER, Runner};
use crate::foundation::domain::problem::Outcome;
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::Env;
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::protection::domain::sync_run::SyncMode;
use crate::protection::infrastructure::snapraid;
use crate::sharing::application::trash::{Purged, Trash};

#[derive(Clone)]
pub struct TrashPurge {
    env: Env,
}

impl TrashPurge {
    pub fn new(env: Env) -> Self {
        Self { env }
    }

    /// 毎日の 1 回。条件を 1 つでも満たさなければ、記録だけをして、何も消さない（INV-0318）。
    pub fn run(&self) -> Outcome<Purged> {
        let result = self.try_run();
        // 毎日同じ所で失敗し続けても、画面で分かるようにする。
        if let Err(p) = &result {
            let journal = Journal::new(self.env.clone());
            let run = journal.begin(OWNER, OperationKind::TrashPurge, "", "")?;
            journal.finish(OWNER, &run, OperationOutcome::Failed, Ending::from(p))?;
        }
        result
    }

    fn try_run(&self) -> Outcome<Purged> {
        let trash = Trash::new(self.env.clone());
        // 消した後の sync が終わるまで実行権を持ち、ほかの sync・scrub・復元を始めさせない。
        let Some(lock) = snapraid::attempt(&self.env)? else { return trash.purge(None) };
        let basis = match self.basis() {
            Ok(basis) => basis,
            Err(p) => {
                trash.purge(None)?;
                return Err(p);
            }
        };
        let done = trash.purge(basis.as_ref())?;
        // 消したファイルは、次の sync まで、ほかの HDD を戻すのに使えないことがある。続けて sync をする。
        // 止める条件は夜の sync と同じ。失敗と停止は、sync の回が記録して通知する。
        if !done.deleted.is_empty() {
            Runner::new(self.env.clone()).sync_with(&lock, SyncMode::Nightly);
        }
        match done.trouble.clone() {
            Some(p) => Err(p),
            None => Ok(done),
        }
    }

    fn basis(&self) -> Outcome<Option<Timestamp>> {
        let (runner, hold) = (Runner::new(self.env.clone()), Hold::new(self.env.clone()));
        let released = hold.released_at()?;
        let Some(basis) = runner.last_run().and_then(|l| l.purge_basis(&self.env.now(), released.as_ref())) else {
            return Ok(None);
        };
        let held_before = hold.load()?.is_held();
        // sync の直前と同じ点検。
        let Some(state) = runner.check()? else { return Ok(Some(basis)) };
        if !held_before && hold.load()?.is_held() {
            let journal = Journal::new(self.env.clone());
            let run = journal.begin(OWNER, OperationKind::TrashPurge, "", "")?;
            let ending = Ending::because(state.reason()).next(state.next());
            journal.finish(OWNER, &run, OperationOutcome::Held, ending)?;
        }
        Ok(None)
    }
}
