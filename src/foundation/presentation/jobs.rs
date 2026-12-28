//! 時間のかかる処理を、画面とは別のスレッドで動かす。

use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub label: String,
    pub started_at: Timestamp,
}

#[derive(Default)]
struct State {
    running: Option<Job>,
    failed: Option<(String, Problem)>,
}

/// 同時に動かすのは 1 つだけ。
#[derive(Clone, Default)]
pub struct Jobs {
    state: Arc<(Mutex<State>, Condvar)>,
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn running(&self) -> Option<Job> {
        self.lock().running.clone()
    }

    /// 最後に失敗した処理。次の処理を始めるか、閉じるまで残す。
    pub fn failed(&self) -> Option<(String, Problem)> {
        self.lock().failed.clone()
    }

    pub fn dismiss(&self) {
        self.lock().failed = None;
    }

    pub fn refuse_if_busy(&self) -> Outcome<()> {
        Self::refuse(&self.lock())
    }

    fn refuse(state: &State) -> Outcome<()> {
        match &state.running {
            Some(j) => Err(Problem::new(format!("「{}」が動いています。", j.label), "終わってから、もう一度操作してください。")),
            None => Ok(()),
        }
    }

    pub fn start(&self, label: &str, now: Timestamp, work: impl FnOnce() -> Outcome<()> + Send + 'static) -> Outcome<()> {
        {
            let mut s = self.lock();
            Self::refuse(&s)?;
            s.running = Some(Job { label: label.into(), started_at: now });
            s.failed = None;
        }
        let jobs = self.clone();
        let name = label.to_string();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
                Err(Problem::new("処理が異常終了しました。", "Pi の端末で journalctl -u kuramori を実行して、内容を確認してください。"))
            });
            let mut s = jobs.lock();
            s.running = None;
            s.failed = result.err().map(|p| (name, p));
            jobs.state.1.notify_all();
        });
        Ok(())
    }

    /// 動いている処理が終わるまで待つ。
    pub fn wait(&self) {
        let mut s = self.lock();
        while s.running.is_some() {
            s = self.state.1.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}
