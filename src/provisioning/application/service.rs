//! provisioning の中で共有する値と、起動したときの処理。

use super::build::Build;
use super::initialize::Initialize;
use super::pool::Pool;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};

/// 終わりを記録していない実行を保存するフォルダの名前。
pub const OWNER: &str = "provisioning";

/// HDD のマウント先の親。
pub fn disks_root(env: &Env) -> String {
    text(&env.paths.at("/mnt/disks"))
}

/// 起動したとき。前の起動で終わらなかったものを片付ける。1 つが失敗しても、残りを続ける。
pub fn recover(env: &Env) -> Vec<Problem> {
    let steps: [&dyn Fn() -> Outcome<()>; 3] = [
        &|| close_runs(env),
        &|| Initialize::new(env.clone()).recover(),
        &|| Build::new(env.clone()).recover(),
    ];
    steps.iter().filter_map(|s| s().err()).collect()
}

fn close_runs(env: &Env) -> Outcome<()> {
    let journal = Journal::new(env.clone());
    for run in journal.open_runs(OWNER) {
        match run.kind {
            OperationKind::Software => {
                let why = Ending::because("途中で電源が切れたか、サービスが終わりました。").next("ソフトの確認からやり直してください。");
                journal.finish(OWNER, &run, OperationOutcome::Failed, why)?;
            }
            OperationKind::Pool => {
                let pool = Pool::new(env.clone()).reasons()?;
                let (outcome, why) = if pool.reasons.is_empty() {
                    (OperationOutcome::Released, "読み取り専用にする理由が無くなりました。".to_string())
                } else {
                    (OperationOutcome::Restricted, pool.describe())
                };
                journal.finish(OWNER, &run, outcome, Ending::because(why).next("画面の「交換」を確認してください。"))?;
            }
            _ => {}
        }
    }
    Ok(())
}
