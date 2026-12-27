//! 起動したときと、5 秒ごとの処理。

use super::replacement::Replacement;
use super::restore::Restore;
use crate::foundation::domain::problem::Problem;
use crate::foundation::infrastructure::env::Env;

pub fn recover(env: &Env) -> Vec<Problem> {
    [Restore::new(env.clone()).recover(), Replacement::new(env.clone()).recover()].into_iter().filter_map(Result::err).collect()
}

pub fn tick(env: &Env) -> Vec<Problem> {
    [Restore::new(env.clone()).advance(), Replacement::new(env.clone()).advance()].into_iter().filter_map(Result::err).collect()
}
