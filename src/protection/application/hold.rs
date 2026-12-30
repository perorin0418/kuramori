//! sync の停止の保存と解除。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store::{self, Lock};
use crate::protection::domain::shared::{ConfirmedOperation, DiskSlot, Sign, SignKind};
use crate::protection::domain::sync_hold::{HoldReason, ReleasedBy, SyncHold};
use std::path::PathBuf;

const RELEASED_AT: &str = "hold-released.json";

#[derive(Clone)]
pub struct Hold {
    env: Env,
}

impl Hold {
    pub fn new(env: Env) -> Self {
        Self { env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("hold.json")
    }

    /// 停止の理由を最後に解除した日時。読めなければ Err。
    pub fn released_at(&self) -> Outcome<Option<Timestamp>> {
        store::load(&self.env.paths.var(RELEASED_AT))
    }

    /// 壊れていれば Err。停止が無いものとして扱わない。
    pub fn load(&self) -> Outcome<SyncHold> {
        Ok(store::load(&self.path())?.unwrap_or_default())
    }

    fn change<T>(&self, how: impl FnOnce(&mut SyncHold) -> Outcome<T>) -> Outcome<T> {
        let _lock = Lock::wait(&self.env.paths.run("hold.lock"))?;
        let mut hold = self.load()?;
        let before = hold.clone();
        let result = how(&mut hold)?;
        // 理由が 1 つでも解除されたら、その日時を残す。ごみ箱の自動削除は、この後の sync を待つ。
        if before.reasons.iter().any(|r| !hold.reasons.contains(r)) {
            store::save(&self.env.paths.var(RELEASED_AT), &self.env.now())?;
        }
        if hold != before {
            store::save(&self.path(), &hold)?;
        }
        Ok(result)
    }

    pub fn raise_changing(&self, change_id: &str) -> Outcome<()> {
        self.change(|h| {
            h.raise_changing(change_id);
            Ok(())
        })
    }

    pub fn release_changing(&self, change_id: &str) -> Outcome<()> {
        self.change(|h| {
            h.release_changing(change_id);
            Ok(())
        })
    }

    pub fn raise_recovering(&self, work_id: &str) -> Outcome<()> {
        self.change(|h| {
            h.raise_recovering(work_id);
            Ok(())
        })
    }

    pub fn raise_signs(&self, found: &[(String, DiskSlot, String, Vec<Sign>)]) -> Outcome<()> {
        self.change(|h| {
            found.iter().for_each(|(uuid, slot, disk, signs)| h.raise_signs(uuid, *slot, disk, signs));
            Ok(())
        })
    }

    /// `which` に当たる種類の兆候だけを、停止の理由から取り除く。
    pub fn release_signs(&self, which: impl Fn(SignKind) -> bool) -> Outcome<()> {
        self.change(|h| {
            h.release_signs(which);
            Ok(())
        })
    }

    pub fn replace_with_unrecoverable(&self, work_id: &str) -> Outcome<()> {
        self.change(|h| h.replace(work_id, true))
    }

    pub fn replace_with_recovering(&self, work_id: &str) -> Outcome<()> {
        self.change(|h| h.replace(work_id, false))
    }

    /// recovery が、検証の一致か取りやめを渡した。確認コードでの解除は `accept` で行う。
    pub fn release(&self, work_id: &str, verified: bool) -> Outcome<()> {
        let by = if verified { ReleasedBy::Verified } else { ReleasedBy::Withdrawn };
        self.change(|h| {
            h.release(work_id, by);
            Ok(())
        })
    }

    pub fn released_by(&self, work_id: &str) -> Outcome<Option<ReleasedBy>> {
        Ok(self.load()?.released_by(work_id))
    }

    fn require_unrecoverable(&self, work_id: &str) -> Outcome<()> {
        match self.load()?.of_work(work_id) {
            Some(HoldReason::Unrecoverable { .. }) => Ok(()),
            _ => Err(Problem::new(
                "受け入れを待っている、復元できないファイルはありません。",
                "画面を開き直して、いまの状態を確認してください。",
            )),
        }
    }

    /// 復元できないファイルの受け入れを依頼する。`key` は、一覧を表す値。
    pub fn request_accept(&self, work_id: &str, key: &str, display: &str) -> Outcome<String> {
        self.require_unrecoverable(work_id)?;
        Confirmation::new(self.env.clone()).request(ConfirmedOperation {
            operation: GuardedOperation::AcceptLoss,
            key: format!("{work_id}:{key}"),
            display: display.into(),
        })
    }

    /// 確認コードを照合する。通っても、停止はまだ解除しない。
    pub fn confirm_accept(&self, work_id: &str, confirmation_id: &str, code: &str) -> Outcome<()> {
        self.require_unrecoverable(work_id)?;
        Confirmation::new(self.env.clone()).confirm(confirmation_id, code, true)
    }

    /// 確認済みの受け入れを使って、停止を解除する。
    pub fn accept(&self, work_id: &str, confirmation_id: &str, key: &str) -> Outcome<()> {
        self.require_unrecoverable(work_id)?;
        Confirmation::new(self.env.clone()).consume(confirmation_id, GuardedOperation::AcceptLoss, &format!("{work_id}:{key}"))?;
        self.change(|h| {
            h.release(work_id, ReleasedBy::Code);
            Ok(())
        })
    }
}
