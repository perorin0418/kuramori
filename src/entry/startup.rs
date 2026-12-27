//! サービスの起動と、5 秒ごとの処理。各コンテキストの処理を、上流から順に呼ぶだけ。

use crate::confirmation::application::confirmation::Confirmation;
use crate::foundation::domain::problem::Problem;
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::Env;
use crate::journal::application::journal::Journal;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::storage_pool::watch_is_due;

/// 前の起動で終わらなかったものを片付ける。1 つが失敗しても、残りを続ける。
pub fn recover(env: &Env) -> Vec<Problem> {
    let mut problems: Vec<Problem> = Confirmation::new(env.clone()).recover().err().into_iter().collect();
    // 試験の再起動の後は、OS がマウントした状態を見るので、プールを直すより先に呼ぶ。
    problems.extend(crate::protection::application::service::recover(env));
    problems.extend(crate::provisioning::application::service::recover(env));
    problems.extend(crate::recovery::application::service::recover(env));
    problems
}

/// 繰り返しの処理。`last_watch` は、最後に点検した日時。
#[derive(Default)]
pub struct Ticker {
    last_watch: Option<Timestamp>,
    last_daily: Option<String>,
}

impl Ticker {
    pub fn tick(&mut self, env: &Env) -> Vec<Problem> {
        let mut problems = vec![];
        let now = env.now();
        if watch_is_due(self.last_watch.as_ref(), &now) {
            self.last_watch = Some(now);
            problems.extend(Pool::new(env.clone()).inspect().err());
        }
        problems.extend(crate::protection::application::service::tick(env));
        problems.extend(crate::recovery::application::service::tick(env));
        // 1 日 1 回。サービスを起動した直後にも行う。
        let today = env.now().display().split(' ').next().unwrap_or_default().to_string();
        if self.last_daily.as_ref() != Some(&today) {
            problems.extend(Journal::new(env.clone()).daily().err());
            self.last_daily = Some(today);
        }
        problems.extend(Journal::new(env.clone()).deliver_due().err());
        problems
    }
}
