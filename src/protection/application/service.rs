//! 起動したときと、5 秒ごとの処理。

use super::pass::Pass;
use super::runner::Runner;
use super::trial::Trial;
use crate::foundation::domain::problem::Problem;
use crate::foundation::infrastructure::env::Env;

/// プールの点検より先に呼ぶ。
pub fn recover(env: &Env) -> Vec<Problem> {
    [Trial::new(env.clone()).recover(), Runner::new(env.clone()).recover()].into_iter().filter_map(Result::err).collect()
}

pub fn tick(env: &Env) -> Vec<Problem> {
    Pass::new(env.clone()).advance().err().into_iter().collect()
}
