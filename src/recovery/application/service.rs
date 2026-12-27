//! 起動したときと、5 秒ごとの処理。

use super::replacement::Replacement;
use super::restore::Restore;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::protection::application::trial::Trial;

pub fn recover(env: &Env) -> Vec<Problem> {
    [Restore::new(env.clone()).recover(), Replacement::new(env.clone()).recover()].into_iter().filter_map(Result::err).collect()
}

pub fn tick(env: &Env) -> Vec<Problem> {
    [Restore::new(env.clone()).advance(), Replacement::new(env.clone()).advance()].into_iter().filter_map(Result::err).collect()
}

/// 動作の試験を、人の操作を待つところまで進める。復元の項目では、復元の依頼も行う。
pub fn continue_trial(env: &Env) -> Outcome<()> {
    Trial::new(env.clone()).run()?;
    Restore::new(env.clone()).request_for_trial()
}

/// 確認の済んだ復元を実行し、待っていた交換か試験を続ける。
pub fn run_restore(env: &Env) -> Outcome<()> {
    let restore = Restore::new(env.clone());
    let for_trial = restore.current()?.is_some_and(|r| r.for_trial);
    let result = restore.execute();
    Replacement::new(env.clone()).advance()?;
    if for_trial {
        continue_trial(env)?;
    }
    result
}
