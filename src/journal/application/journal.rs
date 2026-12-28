//! 履歴の追加と、画面・ログ・Discord への通知。

use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::journal::domain::history::History;
use crate::journal::domain::notification::{Notification, NotificationState};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome, OperationRecord};
use crate::journal::infrastructure::webhook;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 画面に残しておく、送信済みの通知の数。
const KEEP_NOTICES: usize = 50;

#[derive(Clone)]
pub struct Journal {
    env: Env,
}

/// 始めた実行。終わりを記録するまで、ファイルに残す。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRun {
    pub id: String,
    pub kind: OperationKind,
    pub target: String,
    pub work_id: String,
    pub started_at: Timestamp,
    /// 終わったが、まだ履歴に残せていないときの終わり方。後で残すときも、これを使う（INV-0308）。
    #[serde(default)]
    pub ended: Option<Ended>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    pub outcome: OperationOutcome,
    pub at: Timestamp,
    pub ending: Ending,
}

/// 実行の終わり方。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ending {
    pub reason: String,
    pub next: String,
    pub files: Vec<String>,
}

impl Ending {
    pub fn because(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), ..Self::default() }
    }
    pub fn next(mut self, next: impl Into<String>) -> Self {
        self.next = next.into();
        self
    }
    pub fn files(mut self, files: Vec<String>) -> Self {
        self.files = files;
        self
    }
}

impl From<&Problem> for Ending {
    fn from(p: &Problem) -> Self {
        Ending::because(p.cause.clone()).next(p.next.clone())
    }
}

impl Journal {
    pub fn new(env: Env) -> Self {
        Self { env }
    }

    fn history_path(&self) -> PathBuf {
        self.env.paths.var("history.jsonl")
    }

    fn notices_path(&self) -> PathBuf {
        self.env.paths.var("notifications.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("journal.lock"))
    }

    /// 履歴。ファイルを読めなければ Err にし、空とはみなさない。壊れた行は、そのまま残す。
    pub fn history(&self) -> Outcome<History> {
        let text = store::read_text(&self.history_path())?.unwrap_or_default();
        let mut history = History::default();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str(line) {
                Ok(record) => history.records.push(record),
                Err(_) => history.damaged.push(line.to_string()),
            }
        }
        Ok(history)
    }

    fn write_history(&self, history: &History) -> Outcome<()> {
        let records = history.records.iter().map(|r| serde_json::to_string(r).expect("JSON にできる型"));
        let text: String = history.damaged.iter().cloned().chain(records).map(|line| line + "\n").collect();
        store::write_atomic(&self.history_path(), text.as_bytes(), 0o600)
    }

    pub fn notifications(&self) -> Outcome<Vec<Notification>> {
        Ok(store::load(&self.notices_path())?.unwrap_or_default())
    }

    /// 1 件を履歴に加え、通知するものなら画面・ログ・Discord の通知にする。
    pub fn append(&self, record: OperationRecord) -> Outcome<()> {
        let _lock = self.lock()?;
        let history = self.history();
        // 履歴に残せなくても理由が分かるように、先にログへ出す。
        if !history.as_ref().is_ok_and(|h| h.has(&record.id)) {
            self.log(&record);
        }
        let mut history = history?;
        let notice = record.outcome.needs_notice() || (record.kind == OperationKind::Overdue);
        // 通知を先に保存する。間で電源が切れても、同じ ID の渡し直しで、履歴も通知も 1 件ずつになる。
        if notice {
            let mut notices = self.notifications()?;
            if !notices.iter().any(|n| n.record.id == record.id) && !history.has(&record.id) {
                notices.push(Notification::new(record.clone(), self.env.now()));
                let extra = notices.len().saturating_sub(KEEP_NOTICES);
                let mut dropped = 0;
                notices.retain(|n| {
                    let drop = dropped < extra && n.state != NotificationState::Pending;
                    dropped += usize::from(drop);
                    !drop
                });
                store::save(&self.notices_path(), &notices)?;
            }
        }
        if history.append(record) { self.write_history(&history) } else { Ok(()) }
    }

    fn runs(&self, owner: &str) -> PathBuf {
        self.env.paths.var("runs").join(owner)
    }

    /// 始める前に、実行ごとの ID を保存する。
    pub fn begin(&self, owner: &str, kind: OperationKind, target: impl Into<String>, work_id: &str) -> Outcome<OpenRun> {
        let run =
            OpenRun { id: random_hex(8), kind, target: target.into(), work_id: work_id.to_string(), started_at: self.env.now(), ended: None };
        store::save(&self.runs(owner).join(format!("{}.json", run.id)), &run)?;
        Ok(run)
    }

    /// 終わり方を記録する。前に終わり方だけを保存できていたら、渡された終わり方ではなく、そちらを記録する。
    pub fn finish(&self, owner: &str, run: &OpenRun, outcome: OperationOutcome, ending: Ending) -> Outcome<()> {
        let path = self.runs(owner).join(format!("{}.json", run.id));
        let known = store::load::<OpenRun>(&path).ok().flatten().and_then(|r| r.ended);
        let Ended { outcome, at, ending } = match known {
            Some(ended) => ended,
            None => {
                let ended = Ended { outcome, at: self.env.now(), ending };
                if let Err(p) = store::save(&path, &OpenRun { ended: Some(ended.clone()), ..run.clone() }) {
                    self.env.warn(format!("終わり方を保存できませんでした：{p}"));
                }
                ended
            }
        };
        self.append(OperationRecord {
            id: run.id.clone(),
            kind: run.kind,
            outcome,
            at,
            target: run.target.clone(),
            reason: ending.reason,
            next: ending.next,
            work_id: run.work_id.clone(),
            files: ending.files,
        })?;
        self.close(owner, &run.id)
    }

    /// 終わり方だけを保存できていた実行を、いま記録する。
    pub fn finish_ended(&self, owner: &str, run: &OpenRun) -> Outcome<()> {
        match &run.ended {
            Some(e) => self.finish(owner, run, e.outcome, e.ending.clone()),
            None => Ok(()),
        }
    }

    /// 終わりを記録した実行を、終わっていないものの一覧から外す。
    pub fn close(&self, owner: &str, run_id: &str) -> Outcome<()> {
        store::remove(&self.runs(owner).join(format!("{run_id}.json")))
    }

    /// 終わりを記録していない実行。
    pub fn open_runs(&self, owner: &str) -> Vec<OpenRun> {
        let mut runs: Vec<OpenRun> = std::fs::read_dir(self.runs(owner))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| store::load(&e.path()).ok().flatten())
            .collect();
        runs.sort_by_key(|r| r.started_at);
        runs
    }

    pub fn has_webhook(&self) -> Outcome<bool> {
        Ok(webhook::url(&self.env)?.is_some())
    }

    pub fn set_webhook(&self, url: &str) -> Outcome<()> {
        webhook::set(&self.env, url)
    }

    pub fn clear_webhook(&self) -> Outcome<()> {
        webhook::clear(&self.env)
    }

    pub fn test_webhook(&self) -> Outcome<()> {
        let url = webhook::url(&self.env)?
            .ok_or_else(|| Problem::new("Webhook が設定されていません。", "先に URL を設定してください。"))?;
        let text = format!("【kuramori】試し送信です。この通知が見えていれば、設定は正しく動いています。\n日時：{}", self.env.now().display());
        webhook::send(&self.env, &url, &text).map_err(|e| Problem::new(format!("試し送信に失敗しました。{e}。"), "URL が正しいかと、Pi がインターネットに接続しているかを確認してください。"))
    }

    /// 送る時刻になった通知を Discord へ送る。設定が無ければ、画面とログだけで済んだものとする。
    pub fn deliver_due(&self) -> Outcome<()> {
        // 送信中に、ほかの処理の記録を待たせないように、送信のロックは別にする。
        let Some(_sending) = Lock::attempt(&self.env.paths.run("deliver.lock"))? else { return Ok(()) };
        let now = self.env.now();
        let due: Vec<Notification> = self.notifications()?.into_iter().filter(|n| n.is_due(&now)).collect();
        if due.is_empty() {
            return Ok(());
        }
        let url = webhook::url(&self.env);
        for notice in due {
            // 送る前に回数を保存する。結果を保存できないときに、同じ通知を送り続けないため（INV-0605）。
            if !matches!(url, Ok(None)) {
                self.change_notice(&notice.record.id, |n| n.miss(&self.env.now()))?;
            }
            // URL を読めないときは、設定が無いとみなさず、送れなかったものとする。
            let sent = match &url {
                Ok(None) => Ok(()),
                Ok(Some(u)) => webhook::send(&self.env, u, &Notification::message(&notice.record)),
                Err(p) => Err(p.to_string()),
            };
            match sent {
                Ok(()) => self.change_notice(&notice.record.id, Notification::deliver)?,
                Err(e) => {
                    self.change_notice(&notice.record.id, |n| n.wait_from(&self.env.now()))?;
                    let after = self.notifications()?.into_iter().find(|n| n.record.id == notice.record.id);
                    if let Some(n) = after.filter(|n| n.state == NotificationState::Undelivered) {
                        self.env.warn(format!("Discord に送信できませんでした（{} 回）: {e}", n.attempts));
                    }
                }
            }
        }
        Ok(())
    }

    fn change_notice(&self, id: &str, how: impl FnOnce(&mut Notification)) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut all = self.notifications()?;
        if let Some(n) = all.iter_mut().find(|n| n.record.id == id) {
            how(n);
            store::save(&self.notices_path(), &all)?;
        }
        Ok(())
    }

    /// 1 日 1 回の確認。古い記録を消し、最後の成功から 72 時間を過ぎていれば警告する。
    pub fn daily(&self) -> Outcome<()> {
        {
            let _lock = self.lock()?;
            let mut history = self.history()?;
            if history.prune(&self.env.now()) > 0 {
                self.write_history(&history)?;
            }
        }
        let now = self.env.now();
        let history = self.history()?;
        if let Some(hours) = history.overdue_hours(&now) {
            self.append(OperationRecord {
                id: format!("overdue-{}", now.date()),
                kind: OperationKind::Overdue,
                outcome: OperationOutcome::Warned,
                at: now,
                target: String::new(),
                reason: format!("最後に sync が成功してから {hours} 時間が過ぎました。その後に加えたファイルは守られていません。"),
                next: "画面を開き、sync が止まっている理由を確認してください。".into(),
                work_id: String::new(),
                files: vec![],
            })?;
        }
        Ok(())
    }

    pub fn overdue_hours(&self) -> Outcome<Option<i64>> {
        Ok(self.history()?.overdue_hours(&self.env.now()))
    }

    /// systemd の journal に残す。
    fn log(&self, r: &OperationRecord) {
        self.env.exec.say(&log_line(r), r.outcome.needs_notice());
    }
}

fn log_line(r: &OperationRecord) -> String {
    let mut line = format!("{}：{}", r.kind.label(), r.outcome.label());
    for (name, text) in [("対象", &r.target), ("理由", &r.reason), ("次にすること", &r.next)] {
        if !text.is_empty() {
            line += &format!(" {name}＝{}", text.replace('\n', " / "));
        }
    }
    line
}
