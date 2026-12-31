//! 構成の変更（データ用の追加・取り外し、パリティ用の追加・取り外し・変更）を、確認から記録まで進める。
//! sync と停止の操作は、下流の protection が `Guard` で渡す。

use super::build::Build;
use super::initialize::Initialize;
use super::pool::Pool;
use super::service::{OWNER, disks_root};
use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::inventory::application::inventory::Inventory;
use crate::journal::application::journal::{Ending, Journal, OpenRun};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::domain::disk_initialization::describe_found;
use crate::provisioning::domain::layout_change::{
    ChangeKind, ChangeState, LayoutChange, StartConditions, abort_flags, check_space, check_parity_present, check_start, check_target, force_flags,
    new_slot, renumber, warnings,
};
use crate::provisioning::domain::shared::{ConfirmedOperation, DiskCapacity, DiskSlot};
use crate::provisioning::domain::storage_build::check_parity;
use crate::provisioning::domain::storage_layout::{LayoutEntry, StorageLayout};
use crate::provisioning::infrastructure::{disks, evacuation, fstab, snapraid_conf};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 取り外すファイル（パスと大きさ）と、残りのデータ用の空き。
type Space = (Vec<(String, u64)>, Vec<u64>);

/// 構成の変更の中の sync の結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncResult {
    Done,
    /// 件数の上限を超えた。確認コードで、この一覧を 1 回だけ通せる。
    TooMany { what: String, list: String },
    Failed(Problem),
}

/// protection が提供する、sync と停止の操作。
pub trait Guard: Send + Sync {
    /// sync か scrub が動いている。
    fn sync_running(&self) -> Outcome<bool>;
    /// 復元中か、復元できないファイルのために sync を止めている。
    fn held_for_recovery(&self) -> Outcome<bool>;
    fn trial_running(&self) -> Outcome<bool>;
    fn reboot_waiting(&self) -> Outcome<bool>;
    /// sync を止めている故障の兆候。
    fn signs(&self) -> Outcome<Vec<String>>;
    /// パリティの再作成が済んでいない。
    fn parity_unfinished(&self) -> bool;
    fn hold(&self, change_id: &str) -> Outcome<()>;
    /// SnapRAID の実行権。sync か scrub が動いていれば None。
    fn acquire(&self) -> Outcome<Option<Lock>>;
    fn release(&self, change_id: &str) -> Outcome<()>;
    /// 実行権を持って呼ぶ。
    fn sync(&self, permit: &Lock, order: &SyncOrder) -> SyncResult;
    /// SnapRAID の記録に、いまの設定に無い HDD が残っていて、設定のままでは読めないか。何も書かずに調べる。
    fn records_unknown_disk(&self) -> bool;
}

/// 構成の変更の中の sync の指定。
pub struct SyncOrder<'a> {
    /// SnapRAID の強制のオプション。
    pub flags: &'a [&'a str],
    /// この停止の理由と欠けは、確認の画面で示したので止めない。
    pub shown: &'a BTreeSet<String>,
    /// 確認コードで 1 回だけ通す一覧。
    pub passed: Option<&'a str>,
    /// この段階の構成。HDD がそろっていなければ、sync しない。
    pub layout: &'a StorageLayout,
    /// 件数の上限から除く削除（割り当て名とパス）。一致を確認して移したファイルと、中止で消した記録のあるコピー。
    pub excluded: &'a BTreeSet<(String, String)>,
    /// sync が書き込みを始める直前に呼ぶ。
    pub writing: &'a dyn Fn() -> Outcome<()>,
    /// 中止して元の構成に戻す sync。パリティの再作成が済んでいなければ、この sync で作り直す。
    pub aborting: bool,
    /// このファイル（中止の印）ができたら、sync を途中で止める。中止の sync は止めない。
    pub stop: Option<&'a Path>,
}

/// 画面の「依頼」の内容。
#[derive(Clone, Debug)]
pub struct Request {
    pub kind: ChangeKind,
    /// 取り外し・変更の対象。追加では None。
    pub target: Option<DiskSlot>,
    /// 初期化する HDD。初期化する変更だけで指定する。
    pub disk_key: Option<String>,
}

/// 元の構成に戻した結果。
enum Restored {
    Done,
    Waiting,
    Ask(Question),
}

/// 確認し直しで示す内容。
struct Question {
    what: String,
    display: String,
    worse: BTreeSet<String>,
    list: Option<String>,
}

#[derive(Clone)]
pub struct Change {
    env: Env,
    journal: Journal,
    inventory: Inventory,
    confirmation: Confirmation,
    pool: Pool,
    build: Build,
    initialize: Initialize,
    guard: Arc<dyn Guard>,
}

impl Change {
    pub fn new(env: Env, guard: Arc<dyn Guard>) -> Self {
        Self {
            journal: Journal::new(env.clone()),
            inventory: Inventory::new(env.clone()),
            confirmation: Confirmation::new(env.clone()),
            pool: Pool::new(env.clone()),
            build: Build::new(env.clone()),
            initialize: Initialize::new(env.clone()),
            guard,
            env,
        }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("change.json")
    }

    fn abort_path(&self) -> PathBuf {
        self.env.paths.var("change-abort.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("change.lock"))
    }

    /// 実行は、同時に 1 つだけ。
    fn running_lock(&self) -> Outcome<Option<Lock>> {
        Lock::attempt(&self.env.paths.run("change-run.lock"))
    }

    pub fn is_running_now(&self) -> bool {
        matches!(self.running_lock(), Ok(None))
    }

    /// いちばん新しい構成の変更。確認の期限が切れていれば、取り消しにする。
    pub fn current(&self) -> Outcome<Option<LayoutChange>> {
        let Some(mut c) = store::load::<LayoutChange>(&self.path())? else { return Ok(None) };
        if c.state == ChangeState::Requested && !self.confirmation.is_waiting(&c.confirmation_id)? {
            let _lock = self.lock()?;
            c.cancel()?;
            c.reason = Some("確認が取り消されたか、期限が切れました。".into());
            self.save(&c)?;
            self.record(&c, OperationOutcome::Cancelled)?;
        }
        Ok(Some(c))
    }

    fn save(&self, c: &LayoutChange) -> Outcome<()> {
        store::save(&self.path(), c)
    }

    fn open(&self, id: &str) -> Outcome<LayoutChange> {
        self.current()?
            .filter(|c| c.id == id && !c.state.is_over())
            .ok_or_else(|| Problem::new("この構成の変更は、もう使えません。", "画面を開き直してください。"))
    }

    /// 1 回の変更につき 1 件の記録にする。
    fn record(&self, c: &LayoutChange, outcome: OperationOutcome) -> Outcome<()> {
        let run = OpenRun {
            id: c.run_id.clone(),
            kind: OperationKind::LayoutChange,
            target: self.target_text(c),
            work_id: c.id.clone(),
            started_at: self.env.now(),
            ended: None,
        };
        let reason = c.reason.clone().unwrap_or_default();
        let ending = match &c.unplug {
            Some(disk) => Ending::because(reason).next(format!("{disk} は抜いてよい状態です。")),
            None => Ending::because(reason),
        };
        self.journal.finish(OWNER, &run, outcome, ending)
    }

    pub fn target_text(&self, c: &LayoutChange) -> String {
        format!("{}：{}", c.kind.label(), c.target)
    }

    fn register(&self) -> Outcome<crate::provisioning::domain::shared::DiskRegister> {
        self.inventory.register()?.ok_or_else(|| Problem::new("対応表がありません。", "先に構築を進めてください。"))
    }

    fn conditions(&self) -> Outcome<StartConditions> {
        let missing = self.pool.missing()?;
        let replacing = self.pool.reasons()?.reasons.iter().any(|r| {
            matches!(r, crate::provisioning::domain::storage_pool::PoolReason::Replacing { .. })
        });
        Ok(StartConditions {
            other_change: store::load::<LayoutChange>(&self.path())?.is_some_and(|c| !c.state.is_over()),
            recovery_open: replacing,
            sync_running: self.guard.sync_running()?,
            held_for_recovery: self.guard.held_for_recovery()?,
            missing_data: missing.iter().copied().filter(DiskSlot::is_data).collect(),
            missing_parity: missing.into_iter().filter(DiskSlot::is_parity).collect(),
            trial_running: self.guard.trial_running()?,
            reboot_waiting: self.guard.reboot_waiting()?,
            parity_unfinished: self.guard.parity_unfinished(),
            open_files: self.open_files()?,
        })
    }

    /// プールか HDD の中のファイルを開いているプロセスがあるか、/proc で調べる。
    pub fn open_files(&self) -> Outcome<Vec<String>> {
        let roots = [self.env.paths.pool(), self.env.paths.at("/mnt/disks")];
        let mut found = BTreeSet::new();
        for process in std::fs::read_dir(self.env.paths.at("/proc")).into_iter().flatten().flatten() {
            for fd in std::fs::read_dir(process.path().join("fd")).into_iter().flatten().flatten() {
                if let Ok(target) = std::fs::read_link(fd.path())
                    && roots.iter().any(|r| target.starts_with(r) && target != *r)
                {
                    found.insert(target.display().to_string());
                }
            }
        }
        Ok(found.into_iter().take(5).collect())
    }

    /// 取り外すデータ用のファイルと大きさ、残りのデータ用のそれぞれに使える空き。
    fn space(&self, target: DiskSlot, data: &[DiskSlot]) -> Outcome<Space> {
        let files = evacuation::files(&self.env.paths.disk(&target.name()))?;
        let minfree = self.build.current()?.map(|b| b.minfree).unwrap_or_default();
        let mut free = vec![];
        for slot in data.iter().filter(|s| **s != target) {
            free.push(self.free(*slot)?.saturating_sub(minfree));
        }
        Ok((files, free))
    }

    fn free(&self, slot: DiskSlot) -> Outcome<u64> {
        Ok(self.pool.usage(slot)?.map(|(size, used)| size.saturating_sub(used)).unwrap_or_default())
    }

    /// 依頼する。条件を確かめ、確認の内容を作る。まだ何も書き込まない。
    pub fn request(&self, r: &Request) -> Outcome<LayoutChange> {
        let _lock = self.lock()?;
        if !self.build.current()?.is_some_and(|b| b.is_configured()) {
            return Err(Problem::new("NAS の構築が済んでいません。", "画面の「構築」を最後まで進めてください。"));
        }
        let register = self.register()?;
        let slots = register.slots();
        let conditions = self.conditions()?;
        check_start(&conditions)?;
        let target = match r.kind {
            ChangeKind::AddData | ChangeKind::AddParity => new_slot(r.kind, &slots)?,
            _ => r.target.ok_or_else(|| Problem::new("対象の HDD を選んでください。", "画面から選び直してください。"))?,
        };
        check_target(r.kind, target, &slots)?;
        let parity: Vec<DiskSlot> = register.parity_slots();
        let mut capacities: BTreeMap<DiskSlot, DiskCapacity> =
            register.disks.iter().map(|(s, d)| (*s, d.identity.capacity)).collect();
        let new_disk = if r.kind.initializes() {
            let survey = self.inventory.survey()?;
            let key = r.disk_key.clone().unwrap_or_default();
            let disk = survey
                .disks
                .iter()
                .find(|d| d.identity.key() == key)
                .ok_or_else(|| Problem::new("選んだ HDD が、初期化できる HDD の中に見つかりません（OS のディスクは選べません）。", "HDD の接続を確認し、調べ直してから選んでください。"))?;
            if let Some(why) = survey.refusal_in_place(disk) {
                return Err(Problem::new(why, "別の HDD を選ぶか、示された手順のとおりにしてから、調べ直してください。"));
            }
            capacities.insert(target, disk.identity.capacity);
            check_parity(&capacities)?;
            Some(disk.clone())
        } else {
            capacities.remove(&target);
            check_parity(&capacities)?;
            None
        };
        let mut moving = None;
        if r.kind == ChangeKind::RemoveData {
            for slot in register.data_slots() {
                if let Some(path) = evacuation::temporary_named(&self.env.paths.disk(&slot.name()))? {
                    return Err(Problem::new(
                        format!("移している間の一時の名前と同じ形のファイルがあります：{}", path.display()),
                        "そのファイルの名前を変えてから、もう一度始めてください。",
                    ));
                }
            }
            let (files, free) = self.space(target, &register.data_slots())?;
            check_space(&files, &free)?;
            moving = Some((files.iter().map(|(_, size)| *size).sum(), free.iter().sum()));
        }
        let parity_after = match r.kind {
            ChangeKind::AddParity => parity.len() + 1,
            ChangeKind::RemoveParity => parity.len() - 1,
            _ => parity.len(),
        };
        let signs = self.guard.signs()?;
        let shown: BTreeSet<String> = signs.iter().cloned().collect();
        let mut c = LayoutChange {
            id: random_hex(8),
            kind: r.kind,
            state: ChangeState::Requested,
            target,
            new_disk,
            registration: None,
            unplug: None,
            pass_listed: None,
            listed: None,
            worse: BTreeSet::new(),
            asked_display: String::new(),
            blocked: false,
            failed: false,
            synced: false,
            new_uuid: String::new(),
            confirmation_id: String::new(),
            run_id: String::new(),
            resume_to: None,
            restoring_from: None,
            reason: None,
            shown,
            rewriting: None,
            waiting: false,
            asked: false,
            moving,
        };
        let display = self.describe(&c, parity_after, &signs)?;
        c.run_id = self.journal.begin(OWNER, OperationKind::LayoutChange, self.target_text(&c), &c.id)?.id;
        let operation = ConfirmedOperation { operation: GuardedOperation::LayoutChange, key: key(&c), display };
        match self.confirmation.request(operation) {
            Ok(id) => c.confirmation_id = id,
            Err(p) => {
                c.state = ChangeState::Cancelled;
                c.reason = Some(p.cause.clone());
                self.record(&c, OperationOutcome::Cancelled)?;
                return Err(p);
            }
        }
        let _ = store::remove(&self.abort_path());
        self.save(&c)?;
        Ok(c)
    }

    /// 確認の画面と端末に出す文。対象の割り当て名・識別情報・消えるデータ・警告を示す。
    fn describe(&self, c: &LayoutChange, parity_after: usize, signs: &[String]) -> Outcome<String> {
        let register = self.register()?;
        let old = register.disks.get(&c.target).map(|d| d.identity.describe());
        let mut lines = vec![format!("{}：{}", c.kind.label(), c.target)];
        if let Some(disk) = &c.new_disk {
            lines.push(format!("初期化する HDD（{}）。中身：{}", disk.identity.describe(), describe_found(disk)));
        }
        if let Some(old) = old {
            lines.push(format!("外す HDD（{old}）"));
        }
        if let Some((from, to)) = (c.kind == ChangeKind::RemoveParity).then(|| renumber(c.target, &register.slots())).flatten() {
            lines.push(format!("{from} の HDD は {to} になります。"));
        }
        lines.extend(warnings(c.kind, parity_after, signs));
        Ok(lines.join("\n"))
    }

    /// 確認コードと、初期化する HDD のシリアルを照合する。通ったら、続けて `run` を呼ぶ。
    /// `disposed` は、データが入っている HDD について「退避済みか不要」を選んだこと。
    pub fn confirm(&self, id: &str, code: &str, serial: &str, disposed: bool) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut c = self.open(id)?;
        let mut also = true;
        if c.state == ChangeState::Requested {
            // 確認の画面を開いた後にパリティ用かデータ用が欠けていたら、始めない。
            let (parity, data): (Vec<DiskSlot>, Vec<DiskSlot>) = self.pool.missing()?.into_iter().partition(DiskSlot::is_parity);
            if let Err(p) = check_parity_present(&parity) {
                let why = p.cause.clone();
                return self.discard(c, &why, p);
            }
            if !data.is_empty() {
                let names = data.iter().map(DiskSlot::name).collect::<Vec<_>>().join("、");
                let why = format!("データ用の {names} が欠けています。");
                return self.discard(c, &why, Problem::new(why.clone(), "「交換」の画面で、戻ったことを確認するか、交換してください。"));
            }
            // 確認の画面を開いた後に差し替えられていたら、始めない。
            if let Some(disk) = &c.new_disk {
                let key = disk.identity.key();
                if !self.inventory.survey()?.disks.iter().any(|d| d.identity.key() == key) {
                    let why = "確認の画面を開いた後に、HDD の接続が変わりました。";
                    return self.discard(c, why, Problem::new(why, "HDD をもう一度調べて、確認からやり直してください。"));
                }
            }
        }
        if let Some(disk) = &c.new_disk {
            if !disk.is_blank() && !disposed {
                return Err(Problem::new("HDD にデータが入っています。", "中身を確認して、「退避済みか不要」を選んでから、確認コードを入れてください。"));
            }
            also = !disk.has_serial() || disk.identity.serial.trim().eq_ignore_ascii_case(serial.trim());
        }
        // 中止の中の sync が件数の上限を超えたときの確認。
        if c.state == ChangeState::Aborting && c.asked {
            self.confirmation.confirm(&c.confirmation_id, code, true)?;
            self.confirmation.consume(&c.confirmation_id, GuardedOperation::LayoutChange, &key(&c))?;
            c.asked = false;
            c.accept_shown();
            return self.save(&c);
        }
        if c.state == ChangeState::Reconfirming {
            self.confirmation.confirm(&c.confirmation_id, code, true)?;
            self.confirmation.consume(&c.confirmation_id, GuardedOperation::LayoutChange, &key(&c))?;
            c.resume_confirmed()?;
            c.accept_shown();
            return self.save(&c);
        }
        self.confirmation.confirm(&c.confirmation_id, code, also)?;
        c.confirm()?;
        self.save(&c)
    }

    /// 確認の時点で始められなくなった依頼を取り消し、理由を返す。
    fn discard(&self, mut c: LayoutChange, why: &str, p: Problem) -> Outcome<()> {
        c.cancel()?;
        c.reason = Some(why.into());
        self.confirmation.cancel(&c.confirmation_id, why)?;
        self.save(&c)?;
        self.record(&c, OperationOutcome::Cancelled)?;
        Err(p)
    }

    /// 始める前に取り消す。
    pub fn cancel(&self, id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut c = self.open(id)?;
        c.cancel()?;
        c.reason = Some("人が取り消しました。".into());
        self.confirmation.cancel(&c.confirmation_id, "人が取り消しました。")?;
        self.save(&c)?;
        self.record(&c, OperationOutcome::Cancelled)
    }

    /// 中止する。動いている間は印を置き、動いている sync を止めるか、次の区切りで元に戻す。止まっている間は、ここで元に戻す。
    pub fn abort(&self, id: &str) -> Outcome<()> {
        let c = self.accept_abort(id)?;
        match self.running_lock()? {
            // 実行権が取れなければ、中止の印を残し、点検で中止する。
            Some(_lock) => match self.guard.acquire()? {
                Some(permit) => self.roll_back(c, "人が中止しました。", &permit),
                None => Ok(()),
            },
            None => Ok(()),
        }
    }

    /// 中止できるかの確認と印の保存は、`finish_sync` と同じ排他の中で行う。受け付けた中止は、必ず効く。
    fn accept_abort(&self, id: &str) -> Outcome<LayoutChange> {
        // 確認の期限切れの扱いは排他を取るので、先に済ませる。
        self.open(id)?;
        let _lock = self.lock()?;
        let c = store::load::<LayoutChange>(&self.path())?
            .filter(|c| c.id == id && c.can_abort())
            .ok_or_else(|| Problem::new("新しい構成の sync が終わったので、中止できません。", "仕上げが終わるのを待ってください。"))?;
        store::save(&self.abort_path(), &c.id)?;
        Ok(c)
    }

    /// 新しい構成の sync が終わったことにする。sync の間に中止を受け付けていれば、しない。
    fn finish_sync(&self, c: &mut LayoutChange) -> Outcome<()> {
        let _lock = self.lock()?;
        if self.abort_requested() {
            return Err(Problem::new("人が中止しました。", ""));
        }
        c.rewriting = None;
        c.synced = true;
        self.save(c)
    }

    fn abort_requested(&self) -> bool {
        self.abort_path().exists()
    }

    /// 確認が済んだ変更を進める。途中で止まった変更は、続きから進める。
    pub fn run(&self, id: &str) -> Outcome<()> {
        let Some(_running) = self.running_lock()? else {
            return Err(Problem::new("構成の変更が動いています。", "終わるのを待ってください。"));
        };
        let mut c = self.open(id)?;
        match c.state {
            ChangeState::Requested => return Err(Problem::new("確認コードでの確認が済んでいません。", "確認コードを入れてください。")),
            // 待っている間に HDD が欠けたら、確認を待たずに中止する。
            ChangeState::Reconfirming if !self.abort_requested() && self.check_disks(&c).is_ok() => {
                if self.confirmation.is_waiting(&c.confirmation_id)? {
                    return Err(waiting_again());
                }
                // 確認コードの期限が切れていたら、同じ内容でコードを出し直す。
                let q = Question {
                    what: c.reason.clone().unwrap_or_default(),
                    display: c.asked_display.clone(),
                    worse: c.worse.clone(),
                    list: c.listed.clone(),
                };
                self.ask(&mut c, &q)?;
                return self.save(&c);
            }
            _ => {}
        }
        // 停止を保存してから実行権を取り、段階を実行する間だけ持つ（INV-0X82DCT0-CHANGE-SYNC）。
        self.guard.hold(&c.id)?;
        let Some(permit) = self.guard.acquire()? else {
            let busy = Problem::new("sync か scrub が動いています。", "終わってから、もう一度始めてください。");
            if c.state == ChangeState::Confirmed {
                c.cancel()?;
                c.reason = Some(busy.cause.clone());
                self.guard.release(&c.id)?;
                self.save(&c)?;
                self.record(&c, OperationOutcome::Cancelled)?;
            }
            return Err(busy);
        };
        if c.state == ChangeState::Aborting {
            let why = c.reason.clone().unwrap_or_default();
            return self.roll_back(c, &why, &permit);
        }
        // 中止を受け付けた時に実行権を取れなかった変更は、ここで中止する。
        if self.abort_requested() && c.can_abort() {
            return self.roll_back(c, "人が中止しました。", &permit);
        }
        if c.state == ChangeState::Reconfirming {
            return match self.check_disks(&c) {
                Ok(()) => Err(waiting_again()),
                Err(q) => self.roll_back(c, &format!("{}{}", q.cause, q.next), &permit),
            };
        }
        if c.state == ChangeState::Confirmed {
            self.confirmation.consume(&c.confirmation_id, GuardedOperation::LayoutChange, &key(&c))?;
        }
        c.blocked = false;
        match self.proceed(&mut c, &permit) {
            Ok(()) => Ok(()),
            // 確認し直しを待つ間は、元に戻さない。
            // コードを出せなかったときは、理由を返す。
            Err(p) if c.state == ChangeState::Reconfirming => {
                if self.confirmation.is_waiting(&c.confirmation_id)? { Ok(()) } else { Err(p) }
            }
            // 開いているファイルが閉じられるのを待つ。
            Err(p) if c.blocked && !self.abort_requested() => Err(p),
            // 新しい構成の sync の後は戻さず、続きから終える。
            Err(p) if !c.can_abort() => Err(p),
            // 移し終えた後に取り外す HDD が使えなくなったら、中止せずに、やり直しを待つ。
            Err(p) if self.target_lost(&c)? => {
                c.reason = Some(p.cause.clone());
                self.save(&c)?;
                Err(p)
            }
            Err(p) => {
                // ほかの HDD が欠けたことで失敗したときは、その HDD の交換を案内する理由にする。
                // 人の中止のときも呼んで、欠けを記録する。
                let why = match self.check_disks(&c) {
                    Err(q) => format!("{}{}", q.cause, q.next),
                    Ok(()) => p.cause.clone(),
                };
                // 人の中止で止めた sync の失敗は、異常として示さない。
                let aborted = self.abort_requested();
                self.roll_back(c, &why, &permit)?;
                if aborted { Ok(()) } else { Err(p) }
            }
        }
    }

    /// ファイルを移して一致を確認した後で、取り外すデータ用が欠けるか、故障の兆候がある。
    fn target_lost(&self, c: &LayoutChange) -> Outcome<bool> {
        if c.kind != ChangeKind::RemoveData || c.state != ChangeState::Syncing || self.check_disks(c).is_err() {
            return Ok(false);
        }
        let sign = format!("{}（", c.target);
        Ok(self.pool.missing()?.contains(&c.target) || self.guard.signs()?.iter().any(|s| s.starts_with(&sign)))
    }

    /// 1 分ごとの点検。止まっている変更に中止の条件があれば中止し、開いているファイルを待っていた追加は、続ける。
    pub fn inspect(&self) -> Outcome<()> {
        let Some(c) = self.current()? else { return Ok(()) };
        if !c.state.is_running() || self.is_running_now() {
            return Ok(());
        }
        if self.abort_requested() && c.can_abort() {
            return self.run(&c.id);
        }
        if c.state == ChangeState::Reconfirming {
            return if self.check_disks(&c).is_err() { self.run(&c.id) } else { Ok(()) };
        }
        // 中止の中で欠けた HDD を待っていた変更は、そろって復元が終わったら、元の構成の sync を実行する。
        if c.state == ChangeState::Aborting {
            if c.waiting && self.pool.missing()?.is_empty() && !self.guard.held_for_recovery()? {
                return self.run(&c.id);
            }
            return Ok(());
        }
        let joining = (c.blocked || (c.kind == ChangeKind::AddData && c.state == ChangeState::Integrating)) && self.open_files()?.is_empty();
        if joining || (c.can_abort() && self.check_disks(&c).is_err()) {
            return self.run(&c.id);
        }
        Ok(())
    }

    /// 対象のほかに欠けた HDD があれば、中止する。見つけた欠けは、戻っても画面で確認するまで残す。
    fn check_disks(&self, c: &LayoutChange) -> Outcome<()> {
        let missing = self.pool.missing()?;
        // ファイルを移し終える前は、取り外すデータ用が読めなければ中止する。移し終えた後は、中止せず完了する。
        let stage = if c.state == ChangeState::Reconfirming { c.resume_to } else { Some(c.state) };
        let unmoved = c.kind == ChangeKind::RemoveData
            && matches!(stage, Some(ChangeState::Confirmed | ChangeState::Preparing | ChangeState::Moving));
        let lost: Vec<DiskSlot> = missing.iter().copied().filter(|s| *s != c.target || unmoved || s.is_parity()).collect();
        self.pool.record_missing(&lost)?;
        if self.abort_requested() {
            return Err(Problem::new("人が中止しました。", ""));
        }
        if self.new_parity_gone(c)? {
            return Err(new_disk_gone(c.target));
        }
        let next = |names: &str| format!("中止の後に、{names} をつなぎ直して「交換」の画面で戻ったことを確認するか、交換してください。");
        if unmoved && missing.contains(&c.target) {
            let name = c.target.name();
            return Err(Problem::new(format!("取り外す {name} が欠けたので、中止します。"), next(&name)));
        }
        let data: Vec<DiskSlot> = missing.iter().copied().filter(|s| s.is_data() && *s != c.target).collect();
        let parity: Vec<DiskSlot> = missing.iter().copied().filter(DiskSlot::is_parity).collect();
        for (kind, lost) in [("データ用", data), ("パリティ用", parity)] {
            if !lost.is_empty() {
                let names = lost.iter().map(DiskSlot::name).collect::<Vec<_>>().join("、");
                return Err(Problem::new(format!("{kind}の {names} が欠けたので、中止します。"), next(&names)));
            }
        }
        Ok(())
    }

    /// パリティ用の変更で、初期化した新しい HDD を使えない。この間は欠けに数えないので、ここで調べる。
    fn new_parity_gone(&self, c: &LayoutChange) -> Outcome<bool> {
        let stage = if c.state == ChangeState::Reconfirming { c.resume_to } else { Some(c.state) };
        let initialized = !c.new_uuid.is_empty() && !c.synced && stage == Some(ChangeState::Syncing);
        if c.kind != ChangeKind::SwapParity || !initialized {
            return Ok(false);
        }
        let layout = self.next_layout(c)?;
        // 再起動の後はマウントされていないことがあるので、先にマウントする。
        if self.mount_new(c, &layout).is_err() {
            return Ok(true);
        }
        Ok(!self.is_ready(&layout, c.target)?)
    }

    /// 指定の割り当て名の HDD が、正しい UUID でマウントされていて読めるか。
    fn is_ready(&self, layout: &StorageLayout, target: DiskSlot) -> Outcome<bool> {
        let entries = layout.entries.iter().filter(|(s, _)| **s == target).map(|(s, e)| (*s, e.clone())).collect();
        let one = StorageLayout { entries, ..Default::default() };
        Ok(disks::states(&self.env, &one)?.iter().all(|(_, s)| s.is_ready()))
    }

    /// 変更の後の構成。
    fn next_layout(&self, c: &LayoutChange) -> Outcome<StorageLayout> {
        let register = self.register()?;
        let mut layout = self.pool.layout()?;
        let root = disks_root(&self.env);
        match c.kind {
            ChangeKind::AddData | ChangeKind::AddParity | ChangeKind::SwapParity => {
                layout.entries.insert(c.target, LayoutEntry { uuid: c.new_uuid.clone(), mount: format!("{root}/{}", c.target) });
            }
            ChangeKind::RemoveData => {
                layout.entries.remove(&c.target);
            }
            ChangeKind::RemoveParity => {
                layout.entries.remove(&c.target);
                if let Some((from, to)) = renumber(c.target, &register.slots())
                    && let Some(e) = layout.entries.remove(&from) {
                        layout.entries.insert(to, LayoutEntry { uuid: e.uuid, mount: format!("{root}/{to}") });
                    }
            }
        }
        Ok(layout)
    }

    fn step(&self, c: &mut LayoutChange) -> Outcome<()> {
        c.advance()?;
        self.save(c)
    }

    /// 件数の上限を超えたら、確認し直しを待つ。
    fn sync(&self, c: &mut LayoutChange, permit: &Lock, flags: &[&str], layout: &StorageLayout) -> Outcome<()> {
        self.sync_rewriting(c, permit, flags, layout, None)
    }

    /// `rewriting` は、この sync が別の段のパリティとして書き直すパリティ用。書き込みを始めたときだけ記録する。
    fn sync_rewriting(&self, c: &mut LayoutChange, permit: &Lock, flags: &[&str], layout: &StorageLayout, rewriting: Option<DiskSlot>) -> Outcome<()> {
        if let Some(q) = self.worse(c)? {
            return self.reconfirm(c, q);
        }
        let mut excluded = BTreeSet::new();
        if let Some(moves) = evacuation::manifest_of(&self.env, &c.id)? {
            excluded.extend(moves.entries.into_iter().map(|e| (c.target.name(), e.path)));
        }
        let marked = c.clone();
        let started = std::cell::Cell::new(false);
        let writing = || {
            if rewriting.is_none() {
                return Ok(());
            }
            self.save(&LayoutChange { rewriting, ..marked.clone() })?;
            started.set(true);
            Ok(())
        };
        let result = self.order(c, permit, flags, layout, &excluded, &writing);
        if started.get() {
            c.rewriting = rewriting;
        }
        match result {
            SyncResult::Done => {
                c.pass_listed = None;
                self.save(c)
            }
            SyncResult::Failed(p) => Err(p),
            SyncResult::TooMany { what, list } => {
                let display = format!("{}：件数の上限を超えた変更を、この 1 回だけ sync します。\n{what}\n一覧：{list}", self.target_text(c));
                self.reconfirm(c, Question { what, display, worse: BTreeSet::new(), list: Some(list) })
            }
        }
    }

    fn order(
        &self,
        c: &LayoutChange,
        permit: &Lock,
        flags: &[&str],
        layout: &StorageLayout,
        excluded: &BTreeSet<(String, String)>,
        writing: &dyn Fn() -> Outcome<()>,
    ) -> SyncResult {
        let aborting = c.state == ChangeState::Aborting;
        let mark = self.abort_path();
        let stop = (!aborting).then_some(mark.as_path());
        let order = SyncOrder { flags, shown: &c.shown, passed: c.pass_listed.as_deref(), layout, excluded, writing, aborting, stop };
        self.guard.sync(permit, &order)
    }

    /// 段階を停止して、確認し直しを待つ。
    fn reconfirm(&self, c: &mut LayoutChange, q: Question) -> Outcome<()> {
        c.suspend();
        c.reason = Some(q.what.clone());
        // ほかの操作が確認を待っていてコードを出せなくても、停止と表示の内容は残す（続きの要求で出し直す）。
        c.listed = q.list.clone();
        c.worse = q.worse.clone();
        c.asked_display = q.display.clone();
        self.save(c)?;
        self.ask(c, &q)?;
        self.save(c)?;
        Err(Problem::new(q.what, "確認コードを入れて、続けてください。"))
    }

    fn ask(&self, c: &mut LayoutChange, q: &Question) -> Outcome<()> {
        c.listed = q.list.clone();
        c.worse = q.worse.clone();
        c.asked_display = q.display.clone();
        let operation = ConfirmedOperation { operation: GuardedOperation::LayoutChange, key: key(c), display: q.display.clone() };
        c.confirmation_id = self.confirmation.request(operation)?;
        Ok(())
    }

    /// 故障の兆候が、確認の画面で示したものより増えていれば、確認し直す内容。
    fn worse(&self, c: &mut LayoutChange) -> Outcome<Option<Question>> {
        let register = self.register()?;
        let signs = self.guard.signs()?;
        // ファイルを移し終えた後に、取り外す HDD が悪くなっても、止めない。
        if c.kind == ChangeKind::RemoveData && c.state == ChangeState::Syncing {
            let target = format!("{}（", c.target);
            c.shown.extend(signs.iter().filter(|s| s.starts_with(&target)).cloned());
        }
        let new: BTreeSet<String> = signs.iter().filter(|x| !c.shown.contains(*x)).cloned().collect();
        if new.is_empty() {
            return Ok(None);
        }
        let lines = warnings(c.kind, register.parity_slots().len(), &signs);
        let display = format!("{}：状態が悪くなりました。続けるか、もう一度確認してください。\n{}", self.target_text(c), lines.join("\n"));
        let what = format!("状態が悪くなりました：{}", new.iter().cloned().collect::<Vec<_>>().join("、"));
        Ok(Some(Question { what, display, worse: new, list: None }))
    }

    fn proceed(&self, c: &mut LayoutChange, permit: &Lock) -> Outcome<()> {
        if c.state == ChangeState::Confirmed {
            self.step(c)?;
        }
        if c.state == ChangeState::Preparing {
            self.check_disks(c)?;
            if c.kind.changes_parity() {
                self.require_closed(c, "パリティの構成を変える")?;
                self.pool.begin_change(&c.id)?;
            }
            // 始める前の内容で、いったん sync する。
            let layout = self.pool.layout()?;
            self.sync(c, permit, &[], &layout)?;
            self.step(c)?;
        }
        if c.state == ChangeState::Initializing {
            self.check_disks(c)?;
            self.initialize_new(c)?;
            self.step(c)?;
        }
        if c.state == ChangeState::Moving {
            self.check_disks(c)?;
            self.require_closed(c, "ファイルを移す")?;
            self.pool.begin_change(&c.id)?;
            self.evacuate(c)?;
            // 移している間に抜けると、残りのファイルが無いように見える。移し終えたことにする前に、もう一度調べる。
            self.check_disks(c)?;
            self.step(c)?;
        }
        if c.state == ChangeState::Syncing && !c.synced {
            self.check_disks(c)?;
            let mut layout = self.next_layout(c)?;
            self.mount_new(c, &layout)?;
            if c.kind == ChangeKind::RemoveData {
                layout = self.pool.layout()?;
                layout.emptied = Some(c.target);
                layout.evacuating = true;
            }
            snapraid_conf::write(&self.env, &layout)?;
            let registered = self.register()?.slots();
            let moved = (c.kind == ChangeKind::RemoveParity).then(|| renumber(c.target, &registered)).flatten();
            self.sync_rewriting(c, permit, force_flags(c.kind, moved.is_some()), &layout, moved.map(|(from, _)| from))?;
            // sync が成功で終わっても、その間に新しい HDD が抜けていれば、成功とせずに中止する。
            if c.kind.initializes() && !self.is_ready(&layout, c.target)? {
                return Err(new_disk_gone(c.target));
            }
            self.finish_sync(c)?;
        }
        if c.state == ChangeState::Syncing && !c.kind.changes_parity() {
            self.step(c)?;
        }
        // 仕上げはプールを切り離してつなぎ直すので、開いているファイルが閉じられるのを待つ。
        self.require_closed(c, if c.kind == ChangeKind::AddData { "追加した HDD を組み込む" } else { "新しい構成にする" })?;
        if c.state == ChangeState::Integrating && c.kind == ChangeKind::RemoveData {
            evacuation::remove_originals(&self.env, &c.id)?;
        }
        self.complete(c)?;
        self.step(c)?;
        self.record(c, OperationOutcome::Succeeded)
    }

    /// 切り離すと接続が切れるので、開いているファイルが無くなるまで待つ。強制して切断するのは、中止だけ。
    fn require_closed(&self, c: &mut LayoutChange, what: &str) -> Outcome<()> {
        let open = self.open_files()?;
        if open.is_empty() {
            return Ok(());
        }
        let p = Problem::new(
            format!("開いているファイルがあるので、{what}のを待っています：{}", open.join("、")),
            "ファイルを閉じてください。1 分ごとに、もう一度試します。",
        );
        c.blocked = true;
        c.reason = Some(p.cause.clone());
        self.save(c)?;
        Err(p)
    }

    fn initialize_new(&self, c: &mut LayoutChange) -> Outcome<()> {
        let seen = c.new_disk.clone().ok_or_else(|| Problem::new("初期化する HDD がありません。", "依頼からやり直してください。"))?;
        let mut layout = self.pool.layout()?;
        if c.kind == ChangeKind::SwapParity {
            // 外す HDD を、同じマウント先から切り離す。
            if let Some(old) = layout.entries.remove(&c.target) {
                disks::unmount(&self.env, &old.mount)?;
            }
        }
        let (registration, _) = self.initialize.format_for_change(c.target, &seen, layout)?;
        c.new_uuid = registration.uuid.clone();
        c.registration = Some(registration);
        self.save(c)
    }

    /// 再起動の後は、新しい HDD がマウントされていないことがある。
    fn mount_new(&self, c: &LayoutChange, layout: &StorageLayout) -> Outcome<()> {
        if !c.kind.initializes() && c.kind != ChangeKind::RemoveParity {
            return Ok(());
        }
        let _lock = self.pool.lock()?;
        let build = self.build.current()?;
        fstab::write(&self.env, layout, build.map(|b| fstab::PoolRow { minfree: b.minfree, read_only: true }))?;
        for (slot, entry) in &layout.entries {
            let single = StorageLayout { entries: [(*slot, entry.clone())].into(), ..Default::default() };
            if disks::states(&self.env, &single)?.iter().all(|(_, s)| s.is_ready()) {
                continue;
            }
            if !slot.is_parity() && *slot != c.target {
                continue;
            }
            disks::unmount(&self.env, &entry.mount)?;
            disks::prepare_mountpoint(&self.env, std::path::Path::new(&entry.mount))?;
            if let Err(p) = disks::mount_disk(&self.env, entry) {
                // 対象でないパリティ用はここで失敗にしない。新しい構成の sync の前なら、sync の失敗の後に中止する。
                // sync の成功の後は中止しないので、マウントできない HDD は欠けとして、そのまま完了する（INV-0X82DCQJ）。
                if c.synced || (slot.is_parity() && *slot != c.target) {
                    continue;
                }
                return Err(p);
            }
        }
        Ok(())
    }

    fn evacuate(&self, c: &LayoutChange) -> Outcome<()> {
        let mut layout = self.pool.layout()?;
        layout.evacuating = true;
        snapraid_conf::write(&self.env, &layout)?;
        let minfree = self.build.current()?.map(|b| b.minfree).unwrap_or_default();
        let mut targets = vec![];
        for slot in self.register()?.data_slots() {
            if slot != c.target {
                targets.push(evacuation::Target {
                    mount: self.env.paths.disk(&slot.name()),
                    free: self.free(slot)?.saturating_sub(minfree),
                });
            }
        }
        let from = self.env.paths.disk(&c.target.name());
        evacuation::copy(&self.env, &c.id, &from, targets, &|| self.abort_requested())
    }

    /// 対応表・fstab・snapraid.conf を新しい構成にして、外す HDD をアンマウントする。
    fn complete(&self, c: &mut LayoutChange) -> Outcome<()> {
        let register = self.register()?;
        let gone = match c.kind {
            ChangeKind::RemoveData | ChangeKind::RemoveParity | ChangeKind::SwapParity => {
                register.disks.get(&c.target).filter(|d| d.uuid != c.new_uuid).map(|d| d.identity.describe())
            }
            _ => None,
        };
        let insert = c.registration.clone().map(|r| (c.target, r));
        let remove = matches!(c.kind, ChangeKind::RemoveData | ChangeKind::RemoveParity).then_some(c.target);
        let rename = (c.kind == ChangeKind::RemoveParity).then(|| renumber(c.target, &register.slots())).flatten();
        // 電源が切れた後に、もう一度呼ばれても、書き換えは 1 回にする。
        let applied = match c.kind {
            ChangeKind::RemoveData | ChangeKind::RemoveParity => register.removed.iter().any(|r| r.replacement_id == c.id),
            _ => register.disks.get(&c.target).is_some_and(|d| d.uuid == c.new_uuid),
        };
        if !applied {
            // 付け替える HDD は、古いマウント先から切り離してから、新しい名前でマウントする。
            for slot in [remove, rename.map(|(from, _)| from)].into_iter().flatten() {
                disks::unmount(&self.env, &format!("{}/{slot}", disks_root(&self.env)))?;
            }
            self.inventory.apply_change(remove, rename, insert, &c.id)?;
        }
        if c.unplug.is_none() {
            c.unplug = gone;
            self.save(c)?;
        }
        let layout = self.pool.layout()?;
        self.mount_new(c, &layout)?;
        snapraid_conf::write(&self.env, &layout)?;
        self.pool.end_change(&c.id)?;
        self.pool.apply()?;
        self.guard.release(&c.id)
    }

    /// 元の構成に戻して、元の構成で sync する。
    fn roll_back(&self, mut c: LayoutChange, why: &str, permit: &Lock) -> Outcome<()> {
        let started = c.state != ChangeState::Confirmed;
        if c.state != ChangeState::Aborting {
            // 確認し直しの待ちが残っていると、中止の中の確認を出せない。
            if self.confirmation.is_waiting(&c.confirmation_id)? {
                self.confirmation.cancel(&c.confirmation_id, "中止しました。")?;
            }
            c.abort(why)?;
            self.save(&c)?;
        }
        // 追加しようとした HDD は構成に入れないので、抜いてよい。
        if c.kind.initializes() {
            c.unplug = c.new_disk.as_ref().map(|d| d.identity.describe());
        }
        c.waiting = false;
        c.failed = false;
        c.blocked = false;
        let restored = self.restore(&mut c, started, permit);
        match restored {
            Ok(Restored::Done) => {}
            // 欠けた HDD の交換が終わるまで、中止中のままにする。
            Ok(Restored::Waiting) => {
                c.waiting = true;
                return self.save(&c);
            }
            Ok(Restored::Ask(q)) => {
                self.ask(&mut c, &q)?;
                c.asked = true;
                c.reason = Some(q.what);
                return self.save(&c);
            }
            Err(p) => {
                c.failed = true;
                self.save(&c)?;
                let run = self.journal.begin(OWNER, OperationKind::LayoutChange, self.target_text(&c), &c.id)?;
                let ending = Ending::because(format!("中止の後始末が済んでいません。{}", p.cause)).next(p.next.clone());
                self.journal.finish(OWNER, &run, OperationOutcome::Failed, ending)?;
                return Err(p);
            }
        }
        // 中止を待つ間に、欠けた HDD の交換先にした HDD は、抜いてよいと示さない。
        let register = self.register()?;
        // 別の端子に差し直すと接続位置と by-id が変わるので、型番・シリアル・容量で比べる。
        let same = |new: &crate::inventory::domain::disk_survey::SurveyedDisk| {
            let key = (&new.identity.model, &new.identity.serial, new.identity.capacity);
            register.disks.values().any(|d| (&d.identity.model, &d.identity.serial, d.identity.capacity) == key)
        };
        if c.new_disk.as_ref().is_some_and(same) {
            c.unplug = None;
        }
        let _ = store::remove(&self.abort_path());
        evacuation::forget_removed(&self.env, &c.id)?;
        c.finish_abort();
        self.guard.release(&c.id)?;
        self.save(&c)?;
        self.record(&c, OperationOutcome::Cancelled)
    }

    fn restore(&self, c: &mut LayoutChange, started: bool, permit: &Lock) -> Outcome<Restored> {
        if !started {
            return Ok(Restored::Done);
        }
        // 中止の間は書き込みを止める。強制して切断する。
        self.pool.begin_change(&c.id)?;
        let mounted = crate::foundation::infrastructure::mounts::list(&self.env)?;
        let at = |p: &std::path::Path| {
            crate::foundation::infrastructure::mounts::at(&mounted, &crate::foundation::infrastructure::env::text(p)).is_some()
        };
        evacuation::remove_copies(&self.env, &at)?;
        let layout = self.pool.layout()?;
        // 初期化の途中で失敗すると UUID が記録に残らないので、元の構成の HDD でなければ切り離す。
        if c.kind.initializes() {
            let mount = format!("{}/{}", disks_root(&self.env), c.target);
            let now = crate::foundation::infrastructure::mounts::list(&self.env)?;
            let original = layout.entries.get(&c.target).map(|e| e.uuid.as_str());
            if crate::foundation::infrastructure::mounts::at(&now, &mount).is_some_and(|m| Some(m.uuid.as_str()) != original) {
                disks::unmount(&self.env, &mount)?;
            }
        }
        {
            let _lock = self.pool.lock()?;
            let build = self.build.current()?;
            fstab::write(&self.env, &layout, build.map(|b| fstab::PoolRow { minfree: b.minfree, read_only: true }))?;
            // 外していた元の HDD を戻す。番号を付け替えた後は、マウント先に別の HDD があるので、先に切り離す。
            for (slot, entry) in &layout.entries {
                let single = StorageLayout { entries: [(*slot, entry.clone())].into(), ..Default::default() };
                if (!slot.is_parity() && *slot != c.target) || disks::states(&self.env, &single)?.iter().all(|(_, s)| s.is_ready()) {
                    continue;
                }
                disks::unmount(&self.env, &entry.mount)?;
                disks::prepare_mountpoint(&self.env, std::path::Path::new(&entry.mount))?;
                let _ = disks::mount_disk(&self.env, entry);
            }
            // ここから後は、戻せなかった HDD を欠けにする。
            c.restoring_from = None;
            self.save(c)?;
        }
        snapraid_conf::write(&self.env, &layout)?;
        let missing = self.pool.missing()?;
        // つなぎ直しただけで sync しないように、欠けは、画面で確認するまで残す。
        self.pool.record_missing(&missing)?;
        // 欠けた HDD があるか復元中なら sync できない。交換の復元で、直近の sync の内容に戻した後に sync する。
        if !missing.is_empty() || self.guard.held_for_recovery()? {
            if c.kind == ChangeKind::AddData && !c.new_uuid.is_empty() {
                self.keep_added(c, &layout)?;
            }
            return Ok(Restored::Waiting);
        }
        if let Some(q) = self.worse(c)? {
            return Ok(Restored::Ask(q));
        }
        let excluded = evacuation::removed_copies(&self.env, &c.id)?;
        // 追加するデータ用が記録に残っていると、SnapRAID は元の構成を読めない。失敗する sync を履歴に残さないように、
        // 何も書かない diff で確かめて、残っていれば記録から外す。
        let recorded = c.kind == ChangeKind::AddData
            && !c.new_uuid.is_empty()
            && self.guard.records_unknown_disk();
        let asked = match recorded {
            true => match self.drop_added(c, permit, &layout, &excluded)? {
                None => self.restore_sync(c, permit, abort_flags(c.kind), &layout, &excluded)?,
                asked => asked,
            },
            false => self.restore_sync(c, permit, abort_flags(c.kind), &layout, &excluded)?,
        };
        if let Some(q) = asked {
            return Ok(Restored::Ask(q));
        }
        self.pool.end_change(&c.id)?;
        self.pool.apply()?;
        Ok(Restored::Done)
    }

    /// 中止が終わるまで、追加しようとしたデータ用を SnapRAID の設定に残す。記録にこのデータ用が残っていると、
    /// 設定に無ければ欠けた HDD を復元できないので。そのデータ用にあるのは番兵ファイルだけで、内容は割り当て名で決まるので、
    /// microSD に作った写しを指す。HDD は切り離したままになり、欠けた HDD の交換先にも使える。
    fn keep_added(&self, c: &LayoutChange, original: &StorageLayout) -> Outcome<()> {
        let folder = snapraid_conf::kept_folder(&self.env);
        std::fs::create_dir_all(&folder).map_err(|e| store::broken(&folder, &e.to_string()))?;
        disks::write_keep_file_in(&folder, c.target)?;
        let mut layout = original.clone();
        let mount = format!("{}/{}", disks_root(&self.env), c.target);
        layout.entries.insert(c.target, LayoutEntry { uuid: c.new_uuid.clone(), mount });
        layout.emptied = Some(c.target);
        layout.kept = true;
        snapraid_conf::write(&self.env, &layout)
    }

    /// 追加しようとしたデータ用を空のフォルダに向けて 1 回 sync し、SnapRAID の記録から外す。
    fn drop_added(
        &self,
        c: &mut LayoutChange,
        permit: &Lock,
        original: &StorageLayout,
        excluded: &BTreeSet<(String, String)>,
    ) -> Outcome<Option<Question>> {
        let mut layout = original.clone();
        let mount = format!("{}/{}", disks_root(&self.env), c.target);
        layout.entries.insert(c.target, LayoutEntry { uuid: c.new_uuid.clone(), mount });
        layout.emptied = Some(c.target);
        snapraid_conf::write(&self.env, &layout)?;
        let asked = self.restore_sync(c, permit, &["--force-empty"], &layout, excluded)?;
        if asked.is_none() {
            snapraid_conf::write(&self.env, original)?;
        }
        Ok(asked)
    }

    /// 中止の中の sync。確認し直しが要るなら、その内容を返す。
    fn restore_sync(
        &self,
        c: &mut LayoutChange,
        permit: &Lock,
        flags: &[&str],
        layout: &StorageLayout,
        excluded: &BTreeSet<(String, String)>,
    ) -> Outcome<Option<Question>> {
        match self.order(c, permit, flags, layout, excluded, &|| Ok(())) {
            SyncResult::Done => {
                c.pass_listed = None;
                Ok(None)
            }
            SyncResult::TooMany { what, list } => {
                let display = format!("{}：中止して元の構成で、件数の上限を超えた変更を、この 1 回だけ sync します。\n{what}\n一覧：{list}", self.target_text(c));
                Ok(Some(Question { what, display, worse: BTreeSet::new(), list: Some(list) }))
            }
            // sync の直前に新しい故障の兆候が出ていれば、確認し直す。
            SyncResult::Failed(p) => self.worse(c)?.map(Some).ok_or(p),
        }
    }

    /// 中止で消せずに残したコピー。
    pub fn leftover_copies(&self) -> Outcome<Vec<String>> {
        let found = evacuation::leftovers(&self.env)?;
        Ok(found.iter().flat_map(|m| m.entries.iter().map(|e| e.to.join(&e.path).display().to_string())).collect())
    }

    /// 中止中の変更が、別のレベルのパリティを書き込み始めて、まだ sync に成功していない割り当て名。
    pub fn rewritten_parity(&self) -> Outcome<Option<DiskSlot>> {
        Ok(self.current()?.filter(|c| c.state == ChangeState::Aborting).and_then(|c| c.rewriting))
    }

    /// 起動したとき。HDD の初期化の途中だった変更は、中止にする。ほかは、画面か自動の再開で続ける。
    pub fn recover(&self) -> Outcome<()> {
        self.cleanup_leftovers()?;
        let Some(mut c) = self.current()? else { return Ok(()) };
        if c.state.is_over() {
            return Ok(());
        }
        c.after_restart()?;
        self.save(&c)
    }

    /// いま続きを進められる変更の ID。
    pub fn resumable(&self) -> Outcome<Option<String>> {
        Ok(self
            .current()?
            .filter(|c| c.state.is_running() && c.state != ChangeState::Reconfirming && !self.is_running_now())
            .map(|c| c.id))
    }

    /// 中止の後に、欠けていて消せなかった書きかけを、戻った HDD から消す。
    pub fn cleanup_leftovers(&self) -> Outcome<()> {
        let open = store::load::<LayoutChange>(&self.path())?.is_some_and(|c| !c.state.is_over());
        if open || (evacuation::manifest(&self.env)?.is_none() && evacuation::leftovers(&self.env)?.is_empty()) {
            return Ok(());
        }
        let mounted = crate::foundation::infrastructure::mounts::list(&self.env)?;
        evacuation::remove_copies(&self.env, &|p| {
            crate::foundation::infrastructure::mounts::at(&mounted, &crate::foundation::infrastructure::env::text(p)).is_some()
        })
    }
}

/// 確認の照合用の値。
fn key(c: &LayoutChange) -> String {
    serde_json::to_string(&(c.kind, c.target, c.new_disk.as_ref().map(|d| &d.identity), &c.id, &c.listed)).expect("JSON にできる型")
}

fn new_disk_gone(target: DiskSlot) -> Problem {
    Problem::new(
        format!("{} にする新しい HDD が使えないので、中止します。", target.name()),
        "新しい HDD の接続を確かめてから、もう一度依頼してください。",
    )
}

fn waiting_again() -> Problem {
    Problem::new("確認し直しを待っています。", "画面の確認コードを入れてください。")
}
