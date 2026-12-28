//! パリティが計算の途中かどうか。
//!
//! 中身の無いパリティでも、変更したファイルが無ければ snapraid sync は「Everything OK」で終わる。
//! 作り直しが済むまで、守れていないものとして扱う。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::protection::domain::parity::Parity;
use crate::protection::infrastructure::snapraid::{self, Report};
use std::path::PathBuf;

fn path(env: &Env) -> PathBuf {
    env.paths.var("parity-unfinished.json")
}

pub fn mark_unfinished(env: &Env) -> Outcome<()> {
    store::save(&path(env), &true)
}

pub fn mark_finished(env: &Env) -> Outcome<()> {
    store::remove(&path(env))
}

/// 調べられなければ、済んでいないものとする。
pub fn is_unfinished(env: &Env) -> bool {
    path(env).try_exists().unwrap_or(true)
}

/// パリティを作り直す。最後の sync から変わった部分は計算できないので、結果は sync の後の検証で決める。
pub fn rebuild(env: &Env) -> Outcome<Report> {
    snapraid::run(env, &snapraid::args(&["-d", Parity::NAME, "fix"]))
}

pub fn check(env: &Env) -> Outcome<Report> {
    snapraid::run(env, &snapraid::args(&["-d", Parity::NAME, "check"]))
}
