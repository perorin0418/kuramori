//! ごみ箱の自動削除をしてよいかの判定。

use super::hold::Hold;
use super::runner::{OWNER, Runner};
use crate::foundation::domain::problem::Outcome;
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::Env;
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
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
        // 消し終わるまで実行権を持ち、sync・scrub・復元を始めさせない。
        let Some(_lock) = snapraid::attempt(&self.env)? else { return trash.purge(None) };
        match self.basis() {
            Ok(basis) => trash.purge(basis.as_ref()),
            Err(p) => {
                trash.purge(None)?;
                Err(p)
            }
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
