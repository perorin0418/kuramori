//! 端末のコマンド。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::presentation::terminal;
use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::protection::application::runner::Runner;
use crate::protection::domain::sync_run::{RunState, SyncMode};

const USAGE: &str = "使い方：
  sudo kuramori code     画面で依頼した操作の、確認コードを表示する
  sudo kuramori sync     パリティを更新する（毎日 3:00 に自動で動く）
  sudo kuramori scrub    データが壊れていないかを点検する（毎週日曜 12:00 に自動で動く）
  kuramori serve         画面を提供する（systemd が起動する）
  kuramori --version     バージョンを表示する";

/// 終了コードを返す。成功だけを 0 にする。
pub fn run(env: &Env, args: &[String], uid: u32) -> i32 {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["code"] => show(terminal::render(&Confirmation::new(env.clone()), uid)),
        ["sync" | "scrub"] if uid != 0 => {
            eprintln!("root で実行してください。sudo kuramori {}", args[0]);
            1
        }
        ["sync"] => ended("sync", &Runner::new(env.clone()).sync(SyncMode::Nightly).state),
        ["scrub"] => ended("scrub", &Runner::new(env.clone()).scrub(false).state),
        ["--version" | "-V"] => show(Ok(format!("kuramori {}", env!("CARGO_PKG_VERSION")))),
        ["--help" | "-h" | "help"] => show(Ok(USAGE.into())),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

fn show(text: Outcome<String>) -> i32 {
    match text {
        Ok(t) => {
            println!("{t}");
            0
        }
        Err(p) => {
            eprintln!("{p}");
            1
        }
    }
}

/// 終わり方の内容は、履歴に残すときに出力している。
fn ended(name: &str, state: &RunState) -> i32 {
    if state.is_success() {
        return 0;
    }
    eprintln!("{name} は{}で終わりました。", state.outcome().label());
    1
}
