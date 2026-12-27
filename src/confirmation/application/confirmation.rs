//! 確認の依頼を受け、確認コードを照合し、1 回だけ使わせる。

use crate::confirmation::domain::confirmation_request::{ConfirmationCode, ConfirmationRequest, ConfirmationState, MAX_MISTAKES};
use crate::confirmation::domain::confirmed_operation::{ConfirmedOperation, GuardedOperation};
use crate::confirmation::domain::operation_record::OperationRecord;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_bytes, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use std::path::PathBuf;

const OWNER: &str = "confirmation";

#[derive(Clone)]
pub struct Confirmation {
    env: Env,
    journal: Journal,
}

/// 画面に出してよい、待っている依頼の内容。コードは含まない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingView {
    pub id: String,
    pub operation: ConfirmedOperation,
    pub expires_at: crate::foundation::domain::timestamp::Timestamp,
    pub remaining_tries: u32,
}

impl Confirmation {
    pub fn new(env: Env) -> Self {
        let journal = Journal::new(env.clone());
        Self { env, journal }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("confirmation.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("confirmation.lock"))
    }

    fn end(&self, request: &ConfirmationRequest, outcome: OperationOutcome, reason: &str) -> Outcome<()> {
        self.journal.append(OperationRecord {
            id: request.run_id.clone(),
            kind: OperationKind::Confirmation,
            outcome,
            at: self.env.now(),
            target: format!("{}：{}", request.operation.operation.label(), request.operation.display),
            reason: reason.to_string(),
            next: String::new(),
            work_id: request.id.clone(),
            files: vec![],
        })?;
        self.journal.close(OWNER, &request.run_id)?;
        store::remove(&self.path())
    }

    /// いまの依頼。期限が切れていれば、ここで終わらせる。
    fn current(&self) -> Outcome<Option<ConfirmationRequest>> {
        let Some(request) = store::load::<ConfirmationRequest>(&self.path())? else { return Ok(None) };
        if request.is_expired(&self.env.now()) {
            self.end(&request, OperationOutcome::Expired, "10 分の期限が切れました。")?;
            return Ok(None);
        }
        Ok(Some(request))
    }

    /// 新しい依頼を作る。待っている依頼があれば受け付けない（INV-0503）。
    pub fn request(&self, operation: ConfirmedOperation) -> Outcome<String> {
        let _lock = self.lock()?;
        if let Some(waiting) = self.current()? {
            return Err(Problem::new(
                format!("別の操作が確認を待っています：{}（{}）", waiting.operation.operation.label(), waiting.operation.display),
                "その操作を済ませるか、画面の「確認を取り消す」を押してから、もう一度依頼してください。",
            ));
        }
        let run = self.journal.begin(OWNER, OperationKind::Confirmation, operation.display.clone(), "")?;
        let request = ConfirmationRequest::new(random_hex(8), run.id, operation, new_code(), self.env.now());
        store::save(&self.path(), &request)?;
        Ok(request.id)
    }

    pub fn waiting(&self) -> Outcome<Option<WaitingView>> {
        let _lock = self.lock()?;
        Ok(self.current()?.map(|r| WaitingView {
            id: r.id.clone(),
            expires_at: r.expires_at(),
            remaining_tries: MAX_MISTAKES.saturating_sub(r.mistakes),
            operation: r.operation,
        }))
    }

    pub fn is_waiting(&self, id: &str) -> Outcome<bool> {
        Ok(self.waiting()?.is_some_and(|w| w.id == id))
    }

    /// 端末に出す内容。root だけが呼べることは、コマンドの側で確かめる。
    pub fn for_terminal(&self) -> Outcome<Option<(WaitingView, String)>> {
        let view = self.waiting()?;
        let code = store::load::<ConfirmationRequest>(&self.path())?.map(|r| r.code_for_terminal().to_string());
        Ok(view.zip(code))
    }

    /// 入力されたコードを照合する。`also` は、依頼した側の照合（シリアル）の結果。間違いは合わせて 5 回まで。
    pub fn confirm(&self, id: &str, code: &str, also: bool) -> Outcome<()> {
        let _lock = self.lock()?;
        let gone = || {
            Problem::new(
                "この確認コードは、もう使えません（期限切れ・使用済み・取り消しのどれか）。",
                "操作の依頼からやり直してください。",
            )
        };
        let mut request = self.current()?.filter(|r| r.id == id).ok_or_else(gone)?;
        if request.state != ConfirmationState::Waiting {
            return Err(gone());
        }
        if request.confirm(code, also) {
            return store::save(&self.path(), &request);
        }
        if request.state == ConfirmationState::Cancelled {
            self.end(&request, OperationOutcome::Cancelled, "5 回間違えたので取り消しました。")?;
            return Err(Problem::new("5 回間違えたので、依頼を取り消しました。", "操作の依頼からやり直してください。"));
        }
        store::save(&self.path(), &request)?;
        let left = MAX_MISTAKES - request.mistakes;
        let what = if also { "確認コードが違います。" } else { "確認コードかシリアルが違います。" };
        Err(Problem::new(what, format!("Pi の端末で sudo kuramori code を実行して、表示を確かめてください。あと {left} 回間違えると取り消されます。")))
    }

    /// 確認済みの操作を、1 回だけ使う。種類と照合用の値が違えば拒否する（INV-0504）。
    pub fn consume(&self, id: &str, operation: GuardedOperation, key: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let request = self.current()?.filter(|r| r.id == id && r.state == ConfirmationState::Confirmed);
        match request {
            Some(r) if r.operation.matches(operation, key) => self.end(&r, OperationOutcome::Used, ""),
            Some(_) => Err(Problem::new("確認した操作と、実行しようとした操作が違います。", "操作の依頼からやり直してください。")),
            None => Err(Problem::new("確認コードでの確認が済んでいません。", "画面の案内に従って、確認コードを入力してください。")),
        }
    }

    /// 依頼を取り消す。無ければ何もしない。
    pub fn cancel(&self, id: &str, reason: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        match self.current()?.filter(|r| r.id == id) {
            Some(r) => self.end(&r, OperationOutcome::Cancelled, reason),
            None => Ok(()),
        }
    }

    /// 起動したときに、依頼のファイルが無いのに終わりが記録されていないものを、取り消しとして記録する。
    pub fn recover(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let alive = self.current().ok().flatten().map(|r| r.run_id);
        for run in self.journal.open_runs(OWNER) {
            if alive.as_ref() != Some(&run.id) {
                self.journal.finish(OWNER, &run, OperationOutcome::Cancelled, Ending::because("途中で電源が切れたか、サービスが終わりました。"))?;
            }
        }
        Ok(())
    }
}

/// 8 桁の数字。偏りが出ないように、範囲の外の乱数は捨てる。
fn new_code() -> ConfirmationCode {
    loop {
        let b = random_bytes(4);
        let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        if n < 4_200_000_000 {
            return ConfirmationCode::new(format!("{:08}", n % 100_000_000));
        }
    }
}
