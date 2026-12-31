//! サービスの起動と、5 秒ごとの処理。各コンテキストの処理を、上流から順に呼ぶだけ。

use crate::confirmation::application::confirmation::Confirmation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::presentation::jobs::Jobs;
use crate::journal::application::journal::Journal;
use crate::journal::domain::history::DailyCheck;
use crate::protection::application::change_guard::resume_change;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::storage_pool::watch_is_due;
use crate::recovery::application::service::continue_trial;
use crate::sharing::application::sharing::Sharing;

/// コンテキストの間の通知の口をつなぐ。どのコマンドでも、最初に呼ぶ。
pub fn wire() {
    crate::provisioning::application::pool::listen(crate::sharing::application::sharing::pool_changed);
}

/// 前の起動で終わらなかったものを片付ける。1 つが失敗しても、残りを続ける。
pub fn recover(env: &Env) -> Vec<Problem> {
    let mut problems: Vec<Problem> = Confirmation::new(env.clone()).recover().err().into_iter().collect();
    // 試験の再起動の後は、OS がマウントした状態を見るので、プールを直すより先に呼ぶ。
    problems.extend(crate::protection::application::service::recover(env));
    problems.extend(crate::provisioning::application::service::recover(env));
    problems.extend(crate::protection::application::change_guard::layout_change(env.clone()).recover().err());
    problems.extend(crate::recovery::application::service::recover(env));
    problems.extend(Sharing::new(env.clone()).recover().err());
    // 止まっている間にプールが変わっていたら、接続を切断する。
    problems.extend(Sharing::new(env.clone()).check().err());
    problems
}

/// 再起動の前に始めた動作の試験と構成の変更を続ける。どちらも無ければ何もしない。
/// 同時に動かせる処理は 1 つなので、1 つの処理で順に続ける。
pub fn resume(env: &Env, jobs: &Jobs) -> Outcome<()> {
    let work = env.clone();
    jobs.start("中断した作業の続き", env.now(), move || {
        // 試験を続けられなくても、構成の変更は続ける。
        let trial = continue_trial(&work);
        let change = resume_change(&work);
        trial.and(change)
    })
}

/// ファイル共有を、いまのプールの状態に合わせ直す間隔。
const SHARE_CHECK_SECONDS: i64 = 300;

/// 繰り返しの処理。`last_watch` は、最後に点検した日時。
#[derive(Default)]
pub struct Ticker {
    last_watch: Option<Timestamp>,
    daily: DailyCheck,
    last_share: Option<Timestamp>,
}

impl Ticker {
    pub fn tick(&mut self, env: &Env) -> Vec<Problem> {
        let mut problems = vec![];
        let now = env.now();
        if watch_is_due(self.last_watch.as_ref(), &now) {
            self.last_watch = Some(now);
            problems.extend(Pool::new(env.clone()).inspect().err());
            problems.extend(crate::protection::application::change_guard::layout_change(env.clone()).inspect().err());
        }
        problems.extend(crate::protection::application::service::tick(env));
        problems.extend(crate::recovery::application::service::tick(env));
        if self.last_share.is_none_or(|at| now.seconds_since(&at) >= SHARE_CHECK_SECONDS) {
            self.last_share = Some(now);
            problems.extend(Sharing::new(env.clone()).check().err());
        }
        // サービスを起動した直後にも行う。
        if self.daily.is_due(&now) {
            let result = Journal::new(env.clone()).daily();
            self.daily.end(&now, result.is_ok());
            problems.extend(result.err());
        }
        problems.extend(Journal::new(env.clone()).deliver_due().err());
        problems
    }
}
