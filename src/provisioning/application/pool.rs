//! プールの点検と、読み取り専用への切り替え。

use super::service::{OWNER, disks_root};
use crate::provisioning::domain::layout_change::{ChangeKind, ChangeState, LayoutChange, renumber};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::foundation::infrastructure::mounts;
use crate::inventory::application::inventory::Inventory;
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::domain::storage_build::{DEFAULT_MINFREE, StorageBuild};
use crate::provisioning::domain::storage_layout::{DiskState, LayoutEntry, StorageLayout};
use crate::provisioning::domain::storage_pool::{PoolAccess, PoolReason, PoolState, StoragePool};
use crate::provisioning::infrastructure::{disks, fstab};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone)]
pub struct Pool {
    env: Env,
    journal: Journal,
    inventory: Inventory,
}

/// プールのマウントが変わったことを受け取る口。起動の処理でつなぐ。
pub type Listener = fn(&Env, &PoolAccess) -> Outcome<()>;

static LISTENER: OnceLock<Listener> = OnceLock::new();

/// 通知の口をつなぐ。プロセスの中で 1 回だけ効く。
pub fn listen(listener: Listener) {
    let _ = LISTENER.set(listener);
}

/// アプリがまとめた HDD。mergerfs の表示からは分からないので、起動の間だけ残す。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Mounted {
    branches: Vec<String>,
    #[serde(default)]
    minfree: u64,
}

/// プールを組み立てるのに使う設定。
struct Plan {
    id: String,
    owner: String,
    minfree: u64,
    layout: StorageLayout,
}

impl Pool {
    pub fn new(env: Env) -> Self {
        Self { journal: Journal::new(env.clone()), inventory: Inventory::new(env.clone()), env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("pool.json")
    }

    /// fstab とマウントを変える処理は、これを取ってから行う。
    pub(super) fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("pool.lock"))
    }

    pub fn reasons(&self) -> Outcome<StoragePool> {
        Ok(store::load(&self.path())?.unwrap_or_default())
    }

    pub fn layout(&self) -> Outcome<StorageLayout> {
        let register = self.inventory.register()?.unwrap_or_default();
        Ok(StorageLayout::from_register(&register, &disks_root(&self.env)))
    }

    pub fn states(&self) -> Outcome<Vec<(DiskSlot, DiskState)>> {
        self.watched(&self.layout()?)
    }

    /// 欠けを調べるときの状態。構成の変更が同じマウント先の HDD を差し替えている間は、差し替えた後の HDD も正しい。
    fn watched(&self, layout: &StorageLayout) -> Outcome<Vec<(DiskSlot, DiskState)>> {
        let mut states = disks::states(&self.env, layout)?;
        let Some((slot, uuid)) = self.swapped()? else { return Ok(states) };
        let Some(found) = states.iter_mut().find(|(s, st)| *s == slot && !st.is_ready()) else { return Ok(states) };
        match (uuid, layout.entries.get(&slot)) {
            // 初期化の間は、外す HDD を切り離している。
            (None, _) => found.1 = DiskState::Ready,
            (Some(uuid), Some(entry)) => {
                let single = StorageLayout { entries: [(slot, LayoutEntry { uuid, mount: entry.mount.clone() })].into(), ..Default::default() };
                if disks::states(&self.env, &single)?.iter().all(|(_, st)| st.is_ready()) {
                    found.1 = DiskState::Ready;
                }
            }
            (Some(_), None) => {}
        }
        Ok(states)
    }

    /// 構成の変更が HDD を差し替えているパリティ用と、差し替えた後の UUID。初期化を始めてから中止できる間は None
    /// （新しい HDD が抜けたら、欠けではなく段階の失敗として中止する）。
    fn swapped(&self) -> Outcome<Option<(DiskSlot, Option<String>)>> {
        let change: Option<LayoutChange> = store::load(&self.env.paths.var("change.json"))?;
        let Some(c) = change.filter(|c| !c.state.is_over()) else { return Ok(None) };
        // 中止中は、元の HDD を戻し終えるまで、中止する直前の段階で判断する。
        let state = if c.state == ChangeState::Aborting { c.restoring_from } else { Some(c.state) };
        let Some(state) = state else { return Ok(None) };
        Ok(match c.kind {
            ChangeKind::SwapParity if state == ChangeState::Initializing || (!c.new_uuid.is_empty() && !c.synced) => Some((c.target, None)),
            ChangeKind::SwapParity if !c.new_uuid.is_empty() => Some((c.target, Some(c.new_uuid))),
            // 番号を付け替える取り外しは、新しい構成の sync から、後ろの番号の HDD を対象のマウント先に置く。
            ChangeKind::RemoveParity if !matches!(state, ChangeState::Confirmed | ChangeState::Preparing) => {
                let register = self.inventory.register()?.unwrap_or_default();
                renumber(c.target, &register.slots())
                    .and_then(|(from, to)| register.disks.get(&from).map(|d| (to, Some(d.uuid.clone()))))
            }
            _ => None,
        })
    }

    /// 終わっていない構成の変更がある。
    pub fn is_changing_layout(&self) -> Outcome<bool> {
        let change: Option<LayoutChange> = crate::foundation::infrastructure::store::load(&self.env.paths.var("change.json"))?;
        Ok(change.is_some_and(|c| !c.state.is_over()))
    }

    /// `layout` の HDD のうち、使えないもの。空にした扱いの HDD は除く。
    pub fn not_ready(&self, layout: &StorageLayout) -> Outcome<Vec<(DiskSlot, String)>> {
        Ok(disks::states(&self.env, layout)?
            .into_iter()
            .filter(|(slot, state)| !state.is_ready() && layout.emptied != Some(*slot))
            .map(|(slot, state)| (slot, state.describe().to_string()))
            .collect())
    }

    /// 登録してある割り当て名（対応表がまだ無ければ、最初の構築の 5 台）。
    pub fn slots(&self) -> Vec<DiskSlot> {
        self.inventory.slots()
    }

    pub fn data_slots(&self) -> Vec<DiskSlot> {
        self.inventory.data_slots()
    }

    /// 欠けている HDD。読み取り専用の理由に残っているものも数える。
    pub fn missing(&self) -> Outcome<Vec<DiskSlot>> {
        let (reasons, states) = (self.reasons()?, self.states()?);
        let ready = |slot: &DiskSlot| states.iter().any(|(s, st)| s == slot && st.is_ready());
        Ok(self.slots().into_iter().filter(|s| reasons.is_missing(*s) || !ready(s)).collect())
    }

    pub fn state(&self) -> Outcome<PoolState> {
        Ok(match mounts::at(&mounts::list(&self.env)?, &text(&self.env.paths.pool())) {
            None => PoolState::Unmounted,
            Some(m) if m.is_read_only() => PoolState::ReadOnly,
            Some(_) => PoolState::ReadWrite,
        })
    }

    /// いまの利用状態。
    pub fn access(&self) -> Outcome<PoolAccess> {
        let build = self.build()?;
        // プールは fstab のとおりにマウントするので、その行の値を先に使う。
        let mounted = fstab::saved(&self.env)?.map(|(_, row)| row.minfree);
        Ok(PoolAccess {
            minfree: mounted.or(build.as_ref().map(|b| b.minfree)).unwrap_or(DEFAULT_MINFREE),
            built: build.as_ref().is_some_and(StorageBuild::is_configured),
            state: self.state()?,
            owner: build.map(|b| b.owner).unwrap_or_default(),
        })
    }

    /// マウントを変えた後に、いまの状態を渡す。受け取る側の失敗で、切り替えは取り消さない。
    pub(super) fn notify(&self) {
        let Some(listener) = LISTENER.get() else { return };
        if let Err(p) = self.access().and_then(|access| listener(&self.env, &access)) {
            self.env.warn(format!("プールの状態の変化を、ファイル共有に反映できませんでした：{p}"));
        }
    }

    fn build(&self) -> Outcome<Option<StorageBuild>> {
        store::load(&self.env.paths.var("build.json"))
    }

    /// 構築の記録と対応表から作る。プールがまだ無ければ None。
    fn plan(&self) -> Outcome<Option<Plan>> {
        let Some(build) = self.build()?.filter(StorageBuild::has_pool) else { return Ok(None) };
        let layout = self.layout()?;
        if !self.inventory.register()?.is_some_and(|r| r.is_complete()) {
            return Err(Problem::new("対応表に、データ用とパリティ用がそろっていません。", "データ用の HDD にある対応表のコピーから、/var/lib/kuramori/register.json を戻してください。"));
        }
        Ok(Some(Plan { id: build.id, owner: build.owner, minfree: build.minfree, layout }))
    }

    fn suspended_path(&self) -> PathBuf {
        self.env.paths.var("watch-suspended.json")
    }

    /// HDD の大きさと、使っている量（バイト）。マウントされていなければ None。
    pub fn usage(&self, slot: DiskSlot) -> Outcome<Option<(u64, u64)>> {
        let ready = self.states()?.iter().any(|(s, st)| *s == slot && st.is_ready());
        Ok(if ready { disks::usage(&self.env, &text(&self.env.paths.disk(&slot.name()))) } else { None })
    }

    /// 動作の試験が HDD をアンマウントしている間、点検を止める。
    pub fn suspend_watch(&self) -> Outcome<()> {
        store::save(&self.suspended_path(), &true)
    }

    pub fn resume_watch(&self) -> Outcome<()> {
        store::remove(&self.suspended_path())
    }

    pub fn is_watch_suspended(&self) -> bool {
        self.suspended_path().exists()
    }

    /// 5 台を点検し、欠けがあれば読み取り専用にする（POL-0201-WATCH）。欠けている割り当て名を返す。
    pub fn inspect(&self) -> Outcome<Vec<DiskSlot>> {
        let _lock = self.lock()?;
        let (plan, unreadable) = match self.plan() {
            Ok(Some(plan)) => (plan, None),
            Ok(None) => return Ok(vec![]),
            // 読めない間も、欠けたら読み取り専用にできるように、fstab に書いた構成で点検する。
            Err(p) => match fstab::saved(&self.env)? {
                Some((layout, row)) => (Plan { id: String::new(), owner: String::new(), minfree: row.minfree, layout }, Some(p)),
                None => return Err(p),
            },
        };
        if self.is_watch_suspended() {
            return unreadable.map_or(Ok(vec![]), Err);
        }
        let mut pool = match self.reasons() {
            Ok(pool) => pool,
            Err(p) => {
                // 理由を読めない間は、書き込みできる状態にしない。
                self.switch(&plan, None)?;
                return Err(p);
            }
        };
        let states = self.watched(&plan.layout)?;
        let found: Vec<(DiskSlot, DiskState)> =
            states.into_iter().filter(|(s, st)| !st.is_ready() && !pool.is_detached(*s)).collect();
        let new: Vec<(DiskSlot, String)> = found
            .iter()
            .filter(|(s, _)| !pool.is_missing(*s))
            .map(|(s, st)| (*s, format!("{s} が欠けています（{}）", st.describe())))
            .collect();
        if !new.is_empty() {
            self.restrict(&plan, &mut pool, &new)?;
        }
        self.try_remount(&plan.layout, &found)?;
        // 読めない間は、読み取り専用にすることだけを行い、書き込みできる状態には変えない。
        if unreadable.is_none() || !pool.reasons.is_empty() {
            self.switch(&plan, Some(&pool))?;
        }
        if let Some(p) = unreadable {
            return Err(p);
        }
        Ok(found.into_iter().map(|(s, _)| s).collect())
    }

    /// 構成の変更が見つけた欠けを、読み取り専用の理由に残す。点検より前に HDD が戻っても、人の確認を待つ。
    pub fn record_missing(&self, slots: &[DiskSlot]) -> Outcome<()> {
        let _lock = self.lock()?;
        let Some(plan) = self.plan()? else { return Ok(()) };
        let mut pool = self.reasons()?;
        let new: Vec<(DiskSlot, String)> = slots
            .iter()
            .filter(|s| plan.layout.entries.contains_key(s) && !pool.is_missing(**s))
            .map(|s| (*s, format!("{s} が欠けています")))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        self.restrict(&plan, &mut pool, &new)
    }

    /// 欠けを理由に加えて、読み取り専用にし、記録する。
    fn restrict(&self, plan: &Plan, pool: &mut StoragePool, new: &[(DiskSlot, String)]) -> Outcome<()> {
        let target = new.iter().map(|(s, _)| s.name()).collect::<Vec<_>>().join("、");
        let reason = new.iter().map(|(_, why)| why.clone()).collect::<Vec<_>>().join("。");
        // microSD に書けないときも、書き込みを止めるところまでは必ず進める（INV-0215）。
        let run = self.journal.begin(OWNER, OperationKind::Pool, &target, &plan.id);
        for (slot, _) in new {
            pool.add_missing(*slot);
        }
        let saved = store::save(&self.path(), &*pool);
        let switched = self.switch(plan, Some(pool));
        self.journal.finish(OWNER, &run?, OperationOutcome::Restricted, missing_ending(&reason))?;
        saved.and(switched)
    }

    /// 接続し直された HDD を、もう一度マウントしてみる。理由は、人が確認するまで残す。
    fn try_remount(&self, layout: &StorageLayout, found: &[(DiskSlot, DiskState)]) -> Outcome<()> {
        for (slot, state) in found {
            let entry = &layout.entries[slot];
            if !self.env.paths.at("/dev/disk/by-uuid").join(&entry.uuid).exists() {
                continue;
            }
            if *state != DiskState::NotMounted {
                let unmounted = disks::unmount_pool(&self.env, true);
                self.notify();
                unmounted?;
                disks::unmount(&self.env, &entry.mount)?;
            }
            let _ = disks::mount_disk(&self.env, entry);
        }
        Ok(())
    }

    /// 理由と HDD の状態に合わせて、プールをマウントし直す。理由を読めなければ（None）、読み取り専用にする。
    fn switch(&self, plan: &Plan, pool: Option<&StoragePool>) -> Outcome<()> {
        let layout = &plan.layout;
        let states = disks::states(&self.env, layout)?;
        let usable = |slot: &DiskSlot| {
            states.iter().any(|(s, st)| s == slot && st.is_ready()) && !pool.is_some_and(|p| p.is_detached(*slot))
        };
        let complete = layout.entries.keys().all(usable);
        let writable = complete && pool.is_some_and(|p| p.reasons.is_empty());
        // 先に fstab を変える。切り替えの途中で電源が切れても、書き込みできる状態で起動しない（INV-0218）。
        let keep_read_only = pool.is_none_or(|p| !p.reasons.is_empty());
        let before = fstab::saved(&self.env)?.map(|(_, row)| row.minfree);
        let written = fstab::write(&self.env, layout, Some(fstab::PoolRow { minfree: plan.minfree, read_only: keep_read_only }));

        let data: Vec<DiskSlot> = layout.entries.keys().copied().filter(DiskSlot::is_data).collect();
        let branches: Vec<String> = data
            .iter()
            .filter(|s| usable(s))
            .filter_map(|s| layout.entries.get(s))
            .map(|e| e.mount.clone())
            .collect();
        let wanted = match (writable, branches.is_empty()) {
            (true, _) => PoolState::ReadWrite,
            (false, true) => PoolState::Unmounted,
            (false, false) => PoolState::ReadOnly,
        };
        let now = self.state()?;
        let record = self.env.paths.run("pool-mounted.json");
        let same = match store::load::<Mounted>(&record).ok().flatten() {
            // minfree を残していなかったころの記録では、0 になる。
            Some(m) => m.branches == branches && (m.minfree == plan.minfree || m.minfree == 0),
            // OS が fstab からマウントしたときは、データ用の 4 台がすべてあり、残す空きは、その行の値になる。
            None => branches.len() == data.len() && before == Some(plan.minfree),
        };
        if now == wanted && (now == PoolState::Unmounted || same) {
            return written;
        }
        // fstab を書けなくても、書き込みを止めるところまでは進める。
        if wanted == PoolState::ReadWrite {
            written.clone()?;
        }
        let remounted = self.remount(plan, wanted, branches);
        // 途中で失敗しても、いまの状態を渡す。
        self.notify();
        remounted?;
        written
    }

    fn remount(&self, plan: &Plan, wanted: PoolState, branches: Vec<String>) -> Outcome<()> {
        let record = self.env.paths.run("pool-mounted.json");
        disks::unmount_pool(&self.env, wanted != PoolState::ReadWrite)?;
        store::remove(&record)?;
        match wanted {
            PoolState::Unmounted => return Ok(()),
            PoolState::ReadWrite => {
                disks::mount_pool(&self.env)?;
                disks::set_owner(&self.env, &plan.layout, &plan.owner)?;
            }
            PoolState::ReadOnly => disks::mount_pool_degraded(&self.env, &branches, plan.minfree)?,
        }
        store::save(&record, &Mounted { branches, minfree: plan.minfree })
    }

    /// 理由を変えて、プールを合わせる。書き込みできる状態に戻ったら記録する。
    fn change(&self, target: &str, how: impl FnOnce(&mut StoragePool)) -> Outcome<()> {
        let mut pool = self.reasons()?;
        let before = pool.clone();
        how(&mut pool);
        let Some(plan) = self.plan()? else {
            return if pool == before { Ok(()) } else { store::save(&self.path(), &pool) };
        };
        if pool == before {
            return self.switch(&plan, Some(&pool));
        }
        let was = before.reasons.is_empty();
        let is = pool.reasons.is_empty();
        let run = match (was, is) {
            (true, false) | (false, true) => Some(self.journal.begin(OWNER, OperationKind::Pool, target, &plan.id)?),
            _ => None,
        };
        store::save(&self.path(), &pool)?;
        let switched = self.switch(&plan, Some(&pool));
        if let Some(run) = run {
            let (outcome, ending) = if is {
                (OperationOutcome::Released, Ending::because("読み取り専用にする理由が無くなりました。"))
            } else {
                let next = if pool.reasons.iter().any(|r| matches!(r, PoolReason::Replacing { .. })) {
                    "画面の「交換」で続けてください。"
                } else {
                    "画面の「構成」で続けてください。"
                };
                (OperationOutcome::Restricted, Ending::because(pool.describe()).next(next))
            };
            self.journal.finish(OWNER, &run, outcome, ending)?;
        }
        switched
    }

    /// 戻った HDD を人が確認した。その割り当て名の理由だけを取り除く（INV-0216）。
    pub fn confirm_return(&self, slots: &[DiskSlot]) -> Outcome<()> {
        let _lock = self.lock()?;
        let pool = self.reasons()?;
        let states = self.states()?;
        let found: Vec<(DiskSlot, DiskState)> =
            states.into_iter().filter(|(s, st)| slots.contains(s) && !st.is_ready()).collect();
        self.try_remount(&self.layout()?, &found)?;
        let states = self.states()?;
        for slot in slots {
            if !pool.is_missing(*slot) {
                return Err(Problem::new(format!("{slot} は欠けていません。"), "画面を開き直して、いまの状態を確認してください。"));
            }
            if let Some((_, st)) = states.iter().find(|(s, st)| s == slot && !st.is_ready()) {
                return Err(Problem::new(
                    format!("{slot} は、まだ戻っていません（{}）。", st.describe()),
                    "HDD の接続と電源を確認してください。戻らなければ、画面の「交換」で別の HDD に替えてください。",
                ));
            }
        }
        let target = slots.iter().map(DiskSlot::name).collect::<Vec<_>>().join("、");
        self.change(&target, |p| slots.iter().for_each(|s| p.remove_missing(*s)))
    }

    pub fn begin_replacing(&self, slot: DiskSlot, work_id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.change(&slot.name(), |p| {
            if !p.reasons.iter().any(|r| matches!(r, PoolReason::Replacing { work_id: w, .. } if w == work_id)) {
                p.begin_replacing(slot, work_id);
            }
        })
    }

    /// 取り外せるように、その HDD をプールとマウントから除く。
    pub fn detach(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        self.change(&slot.name(), |p| p.set_detached(slot, true))?;
        match self.layout()?.entries.get(&slot) {
            Some(e) => disks::unmount(&self.env, &e.mount),
            None => Ok(()),
        }
    }

    /// 交換を取りやめた。外していた HDD をマウントし直し、交換中の理由だけを取り除く。
    pub fn withdraw_replacing(&self, slot: DiskSlot, work_id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let layout = self.layout()?;
        let mounted = mounts::list(&self.env)?;
        let back = match layout.entries.get(&slot) {
            Some(e) => mounts::at(&mounted, &e.mount).is_some() || disks::mount_disk(&self.env, e).is_ok(),
            None => false,
        };
        self.change(&slot.name(), |p| {
            if !back {
                p.add_missing(slot);
            }
            p.end_replacing(work_id);
        })
    }

    /// 交換用の HDD の登録が済んだ。復元のために、その HDD をマウントに戻す。
    pub fn attach(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        // 登録した直後に起動し直すと、取り外しの案内のために切り離されている。欠けと数える前にマウントする。
        if let Some(e) = self.layout()?.entries.get(&slot)
            && mounts::at(&mounts::list(&self.env)?, &e.mount).is_none()
        {
            let _ = disks::mount_disk(&self.env, e);
        }
        self.change(&slot.name(), |p| p.set_detached(slot, false))
    }

    /// 交換の中の復元が終わった。管理用のファイルを確かめてから、2 つの理由を取り除く。
    pub fn finish_replacing(&self, slot: DiskSlot, work_id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.change(&slot.name(), |p| {
            p.remove_missing(slot);
            p.end_replacing(work_id);
        })
    }

    pub fn ensure_keep_file(&self, slot: DiskSlot) -> Outcome<()> {
        disks::write_keep_file(&self.env, slot)
    }

    /// 構築が済む前に、別の HDD の初期化が完了した。
    pub fn replaced_before_built(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        self.change(&slot.name(), |p| p.remove_missing(slot))
    }

    /// 構成の変更の間、プールを読み取り専用にする。
    pub fn begin_change(&self, change_id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.change("構成の変更", |p| p.begin_change(change_id))
    }

    pub fn end_change(&self, change_id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.change("構成の変更", |p| p.end_change(change_id))
    }

    /// プールをいまの理由に合わせる。
    pub fn apply(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let Some(plan) = self.plan()? else { return Ok(()) };
        let pool = self.reasons();
        self.switch(&plan, pool.as_ref().ok())?;
        pool.map(|_| ())
    }

    /// 1 台をアンマウントする（動作の試験）。プールも切り離す。
    pub fn unmount_for_trial(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        self.suspend_watch()?;
        let unmounted = disks::unmount_pool(&self.env, true);
        self.notify();
        unmounted?;
        disks::unmount(&self.env, &self.layout()?.entries[&slot].mount)
    }

    fn mount_all(&self) -> Outcome<()> {
        let mounted = mounts::list(&self.env)?;
        for e in self.layout()?.entries.values() {
            if mounts::at(&mounted, &e.mount).is_none() {
                let _ = disks::mount_disk(&self.env, e);
            }
        }
        Ok(())
    }

    /// 試験でアンマウントした HDD を戻す。戻らなければ、点検が欠けとして扱う。
    pub fn remount_after_trial(&self) -> Outcome<()> {
        let back = {
            let _lock = self.lock()?;
            let back = self.mount_all();
            // 戻せなくても、点検は必ず再開する。
            self.resume_watch()?;
            back
        };
        let inspected = self.inspect().map(|_| ());
        back.and(inspected)
    }

    pub fn owner(&self) -> Outcome<String> {
        Ok(self.build()?.map(|b| b.owner).unwrap_or_default())
    }
}

fn missing_ending(reason: &str) -> Ending {
    Ending::because(format!("{reason}。/srv/pool を読み取り専用にしました。"))
        .next("HDD の接続を確認し、画面の「交換」で、戻ったことの確認か交換を選んでください。")
}
