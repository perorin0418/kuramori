//! 欠けている HDD の台数が、パリティで復元できる範囲かを調べる（INV-0407）。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::inventory::application::inventory::Inventory;
use crate::protection::application::change_guard::layout_change;
use crate::provisioning::application::pool::Pool;
use crate::recovery::domain::disk_replacement::DiskReplacement;
use crate::recovery::domain::shared::DiskSlot;
use crate::recovery::domain::tolerance::{self, Waiver};
use std::path::PathBuf;

fn path(env: &Env) -> PathBuf {
    env.paths.var("replacement-waived.json")
}

fn waiver(env: &Env) -> Outcome<Waiver> {
    Ok(store::load(&path(env))?.unwrap_or_default())
}

fn save(env: &Env, waiver: &Waiver) -> Outcome<()> {
    if waiver.is_empty() { store::remove(&path(env)) } else { store::save(&path(env), waiver) }
}

/// 戻った HDD は、免除から外す。
pub fn prune(env: &Env) -> Outcome<()> {
    let mut all = waiver(env)?;
    if all.is_empty() {
        return Ok(());
    }
    all.keep(&Pool::new(env.clone()).missing()?);
    save(env, &all)
}

/// 交換が終わった。`accepted` は、復元できないものを受け入れて終わったこと。
pub fn settle(env: &Env, done: DiskSlot, accepted: bool) -> Outcome<()> {
    let mut all = waiver(env)?;
    let missing = if accepted { Pool::new(env.clone()).missing()? } else { vec![] };
    all.after_replacement(done, &missing);
    save(env, &all)
}

/// `target` の交換で台数が足りないとき、`target` のほかに復元に使えない割り当て名を返す。
pub fn count(env: &Env, target: DiskSlot) -> Outcome<Option<Vec<DiskSlot>>> {
    let missing = Pool::new(env.clone()).missing()?;
    let rewritten = layout_change(env.clone()).rewritten_parity()?;
    let parity = Inventory::new(env.clone()).register()?.unwrap_or_default().parity_slots().len();
    Ok(tolerance::exceeded(target, &missing, rewritten, parity))
}

/// 交換を始める・初期化する・復元するときの条件。あきらめた後の交換には当てはめない。
pub fn exceeded(env: &Env, target: DiskSlot) -> Outcome<Option<Vec<DiskSlot>>> {
    prune(env)?;
    // 確認コードであきらめて始めた交換の対象。
    let given_up = store::load::<DiskReplacement>(&env.paths.var("replacement.json"))?
        .is_some_and(|r| r.slot == target && r.gave_up_at_start());
    if given_up || waiver(env)?.applies(target) {
        return Ok(None);
    }
    count(env, target)
}
