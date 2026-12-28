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

impl WaitingView {
    fn of(r: &ConfirmationRequest) -> Self {
        Self {
            id: r.id.clone(),
            operation: r.operation.clone(),
            expires_at: r.expires_at(),
            remaining_tries: MAX_MISTAKES.saturating_sub(r.mistakes),
        }
    }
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

    /// 終わった依頼を片付ける。使えなくなったことを先に保存し、途中で失敗しても、もう一度使われないようにする（INV-0501）。
    fn end(&self, request: &ConfirmationRequest) -> Outcome<()> {
        // 記録が後になっても、終わった時刻で残す。
        let at = request.ended_at.unwrap_or_else(|| self.env.now());
        let mut ended = request.clone();
        ended.ended_at = Some(at);
        store::save(&self.path(), &ended)?;
        self.journal.append(OperationRecord {
            id: request.run_id.clone(),
            kind: OperationKind::Confirmation,
            outcome: match request.state {
                ConfirmationState::Used => OperationOutcome::Used,
                ConfirmationState::Expired => OperationOutcome::Expired,
                _ => OperationOutcome::Cancelled,
            },
            at,
            target: format!("{}：{}", request.operation.operation.label(), request.operation.display),
            reason: request.reason.clone(),
            next: String::new(),
            work_id: request.id.clone(),
            files: vec![],
        })?;
        self.journal.close(OWNER, &request.run_id)?;
        store::remove(&self.path())
    }

    /// いまの依頼。期限が切れたか、片付けの途中で終わっていたら、ここで片付ける。
    fn current(&self) -> Outcome<Option<ConfirmationRequest>> {
        let Some(mut request) = store::load::<ConfirmationRequest>(&self.path())? else { return Ok(None) };
        if !request.state.is_over() && !request.is_expired(&self.env.now()) {
            return Ok(Some(request));
        }
        if !request.state.is_over() {
            // 気づいたのが後でも、期限の切れた時刻で残す。時計が戻っていれば、いまの時刻にする。
            let (now, expired) = (self.env.now(), request.expires_at());
            request.ended_at = Some(if now.millis_since(&expired) > 0 { expired } else { now });
        }
        request.expire();
        self.end(&request)?;
        Ok(None)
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
        Ok(self.current()?.map(|r| WaitingView::of(&r)))
    }

    pub fn is_waiting(&self, id: &str) -> Outcome<bool> {
        Ok(self.waiting()?.is_some_and(|w| w.id == id))
    }

    /// 端末に出す内容。root だけが呼べることは、コマンドの側で確かめる。
    pub fn for_terminal(&self) -> Outcome<Option<(WaitingView, String)>> {
        let _lock = self.lock()?;
        Ok(self.current()?.map(|r| (WaitingView::of(&r), r.code_for_terminal().to_string())))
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
            self.end(&request)?;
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
        let request = self.current()?.filter(|r| r.id == id && r.is_confirmed());
        match request {
            Some(mut r) if r.operation.matches(operation, key) => {
                r.spend();
                self.end(&r)
            }
            Some(_) => Err(Problem::new("確認した操作と、実行しようとした操作が違います。", "操作の依頼からやり直してください。")),
            None => Err(Problem::new("確認コードでの確認が済んでいません。", "画面の案内に従って、確認コードを入力してください。")),
        }
    }

    /// 依頼を取り消す。無ければ何もしない。
    pub fn cancel(&self, id: &str, reason: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        match self.current()?.filter(|r| r.id == id) {
            Some(mut r) => {
                r.cancel(reason);
                self.end(&r)
            }
            None => Ok(()),
        }
    }

    /// 人が画面で取り消す。もう終わっていれば、取り消せたとは答えない。
    pub fn cancel_waiting(&self, id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut request = self.current()?.filter(|r| r.id == id).ok_or_else(|| {
            Problem::new(
                "この依頼は、もう取り消せません（使用済み・期限切れ・取り消し済みのどれか）。",
                "画面を開き直して、いまの状態を確認してください。",
            )
        })?;
        request.cancel("人が取り消しました。");
        self.end(&request)
    }

    /// 起動したときに、依頼のファイルが無いのに終わりが記録されていないものを、取り消しとして記録する。
    pub fn recover(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        // 読めなければ、途中で終わったとは決めず、誤りを返す。
        let alive = self.current()?.map(|r| r.run_id);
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
