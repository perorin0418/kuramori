//! 欠けている HDD の台数が、パリティで復元できる範囲かを調べる（INV-0407）。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::inventory::application::inventory::Inventory;
use crate::protection::application::change_guard::layout_change;
use crate::provisioning::application::pool::Pool;
use crate::recovery::domain::shared::DiskSlot;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// 台数の条件を当てはめない割り当て名（復元をあきらめた後の交換）。
fn path(env: &Env) -> PathBuf {
    env.paths.var("replacement-waived.json")
}

fn waived(env: &Env) -> Outcome<BTreeSet<DiskSlot>> {
    Ok(store::load(&path(env))?.unwrap_or_default())
}

pub fn waive(env: &Env, slots: impl IntoIterator<Item = DiskSlot>) -> Outcome<()> {
    let mut all = waived(env)?;
    all.extend(slots);
    store::save(&path(env), &all)
}

/// 交換が終わったら、その割り当て名を外し、あきらめた後に残った欠けを加える。
pub fn settle(env: &Env, done: DiskSlot, left: Vec<DiskSlot>) -> Outcome<()> {
    let mut all = waived(env)?;
    all.remove(&done);
    all.extend(left.into_iter().filter(|s| *s != done));
    if all.is_empty() { store::remove(&path(env)) } else { store::save(&path(env), &all) }
}

/// `target` の交換で台数が足りないとき、`target` のほかに復元に使えない割り当て名を返す。
pub fn count(env: &Env, target: DiskSlot) -> Outcome<Option<Vec<DiskSlot>>> {
    let missing = Pool::new(env.clone()).missing()?;
    // データ用がそろっていれば、パリティはそこから計算し直せる。
    if target.is_parity() && !missing.iter().any(DiskSlot::is_data) {
        return Ok(None);
    }
    let mut others: BTreeSet<DiskSlot> = missing.into_iter().filter(|s| *s != target).collect();
    // 別のレベルのパリティを書き込み始めたまま中止した HDD は、復元に使えない。
    others.extend(layout_change(env.clone()).rewritten_parity()?.filter(|s| *s != target));
    let parity = Inventory::new(env.clone()).register()?.unwrap_or_default().parity_slots().len();
    Ok((others.len() + 1 > parity).then(|| others.into_iter().collect()))
}

/// 交換を始める・初期化する・復元するときの条件。あきらめた後の交換には当てはめない。
pub fn exceeded(env: &Env, target: DiskSlot) -> Outcome<Option<Vec<DiskSlot>>> {
    if waived(env)?.contains(&target) {
        return Ok(None);
    }
    count(env, target)
}
