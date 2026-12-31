//! HDD の交換を、決まった順で進める（INV-0409-ORDER）。

use super::restore::Restore;
use super::tolerance;
use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::protection::application::change_guard::layout_change;
use crate::provisioning::domain::layout_change::ChangeState;
use crate::recovery::domain::shared::ConfirmedOperation;
use serde::{Deserialize, Serialize};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_survey::{DiskSurvey, SurveyedDisk};
use crate::journal::application::journal::Journal;
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::protection::application::health::Health;
use crate::protection::application::hold::Hold;
use crate::protection::application::trial::Trial;
use crate::protection::domain::protection_setup::SetupState;
use crate::protection::infrastructure::snapraid;
use crate::provisioning::application::build::Build;
use crate::provisioning::application::initialize::Initialize;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::disk_initialization::{DiskInitialization, InitializationState, Purpose};
use crate::recovery::domain::disk_replacement::{CapacityRange, DiskReplacement, ReplacementState};
use crate::recovery::domain::recovery_run::{ParityRebuild, RecoveryRun, RecoveryState, Scope};
use crate::recovery::domain::shared::{DiskSlot, OperationRecord};
use std::path::PathBuf;

/// 確認を待っている、あきらめて交換を始める依頼。
#[derive(Serialize, Deserialize)]
struct AbortGiveUp {
    slot: DiskSlot,
    confirmation_id: String,
}

fn give_up_key(slot: DiskSlot) -> String {
    format!("abort-give-up:{slot}")
}

#[derive(Clone)]
pub struct Replacement {
    env: Env,
    journal: Journal,
    inventory: Inventory,
    initialize: Initialize,
    pool: Pool,
    hold: Hold,
    health: Health,
    restore: Restore,
    confirmation: Confirmation,
}

impl Replacement {
    pub fn new(env: Env) -> Self {
        Self {
            journal: Journal::new(env.clone()),
            inventory: Inventory::new(env.clone()),
            initialize: Initialize::new(env.clone()),
            pool: Pool::new(env.clone()),
            hold: Hold::new(env.clone()),
            health: Health::new(env.clone()),
            restore: Restore::new(env.clone()),
            confirmation: Confirmation::new(env.clone()),
            env,
        }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("replacement.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("replacement.lock"))
    }

    fn save(&self, r: &DiskReplacement) -> Outcome<()> {
        store::save(&self.path(), r)
    }

    pub fn current(&self) -> Outcome<Option<DiskReplacement>> {
        store::load(&self.path())
    }

    fn open(&self) -> Outcome<DiskReplacement> {
        self.current()?
            .filter(DiskReplacement::is_open)
            .ok_or_else(|| Problem::new("進んでいる交換はありません。", "画面の「交換」から始めてください。"))
    }

    /// 交換を始められる HDD（欠けているか、故障の兆候がある）。
    pub fn eligible(&self) -> Outcome<Vec<DiskSlot>> {
        let missing = self.pool.missing()?;
        let mut all = vec![];
        for slot in self.pool.slots() {
            if missing.contains(&slot) || self.health.has_sign(slot)? {
                all.push(slot);
            }
        }
        Ok(all)
    }

    /// 欠けがパリティの台数を超えれば、始めない（INV-0407）。
    fn refuse_too_many(&self, slot: DiskSlot) -> Outcome<()> {
        let Some(others) = tolerance::exceeded(&self.env, slot)? else { return Ok(()) };
        let parity = self.inventory.register()?.unwrap_or_default().parity_slots().len();
        let others: Vec<String> = others.iter().map(DiskSlot::name).collect();
        Err(Problem::new(
            format!(
                "{slot} のほかに {} も欠けています。この構成で復元できるのは {parity} 台までなので、{} 台以上が欠けたままでは復元できないことがあります。",
                others.join("、"),
                parity + 1
            ),
            "まず、欠けている HDD の接続と電源を確認してください。戻らなければ、残った HDD のファイルを、/srv/pool から別の場所へコピーしてください（読み取り専用で読めます。例：Pi の端末で cp -a /srv/pool/. <コピー先>/）。",
        ))
    }

    /// 中止中の変更が HDD の故障で sync できない。
    fn abort_blocked(&self) -> Outcome<bool> {
        // 欠けた HDD を待っているか、後始末が失敗して止まっている中止に限る。
        let aborting = layout_change(self.env.clone())
            .current()?
            .is_some_and(|c| c.state == ChangeState::Aborting && !c.asked && (c.waiting || c.failed));
        Ok(aborting && !self.eligible()?.is_empty())
    }

    /// 構成の変更が終わっていない間は、始めない（INV-0411）。
    fn refuse_during_change(&self) -> Outcome<()> {
        let open = layout_change(self.env.clone()).current()?.is_some_and(|c| !c.state.is_over());
        if open && !self.abort_blocked()? {
            return Err(Problem::new(
                "構成の変更中なので、HDD の交換は始められません。",
                "構成の変更が終わるのを待ってから、もう一度始めてください。",
            ));
        }
        Ok(())
    }

    pub fn begin(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        self.check_begin(slot)?;
        self.refuse_too_many(slot)?;
        self.start(slot, vec![])
    }

    /// 始められる状態かを、台数の条件を除いて確かめる。
    fn check_begin(&self, slot: DiskSlot) -> Outcome<()> {
        match self.current()? {
            Some(r) if r.is_open() => {
                return Err(Problem::new("別の交換が終わっていません。", "その交換を最後まで進めるか、取りやめてください。"));
            }
            // 前の停止を解除できていなければ、上書きする前に済ませる（INV-0416）。
            Some(r) => self.settle(r)?,
            None => {}
        }
        if let Some(run) = self.restore.current()?.filter(|r| r.is_open()) {
            return Err(Problem::new(format!("復元が終わっていません：{}。", run.title()), "その復元を再開するか、受け入れてください。"));
        }
        if !Build::new(self.env.clone()).current()?.is_some_and(|b| b.is_configured()) {
            return Err(Problem::new("NAS の構築が済んでいません。", "構築の途中の HDD は、「構築」の画面で替えられます。"));
        }
        if Trial::new(self.env.clone()).current()?.state == SetupState::Testing {
            return Err(Problem::new("動作の試験が動いています。", "試験が終わってから始めてください。"));
        }
        self.refuse_during_change()?;
        if !self.pool.missing()?.contains(&slot) && !self.health.has_sign(slot)? {
            return Err(Problem::new(format!("{slot} は正常なので、交換できません。"), "交換できるのは、欠けている HDD か、故障の兆候がある HDD だけです。"));
        }
        Ok(())
    }

    fn start(&self, slot: DiskSlot, given_up_files: Vec<String>) -> Outcome<()> {
        let register = self.inventory.register()?.unwrap_or_default();
        let old = register
            .disks
            .get(&slot)
            .ok_or_else(|| Problem::new(format!("{slot} が対応表にありません。"), "画面の「構築」を確認してください。"))?;
        let r = DiskReplacement {
            id: random_hex(8),
            run_id: random_hex(8),
            slot,
            state: ReplacementState::Holding,
            old: old.identity.clone(),
            removed: vec![old.uuid.clone()],
            removed_disks: vec![old.identity.clone()],
            by_sign: !self.pool.missing()?.contains(&slot),
            can_unplug: false,
            initialization_id: String::new(),
            registered: false,
            recovery_id: String::new(),
            file_bytes: 0,
            settled: false,
            reason: String::new(),
            given_up: !given_up_files.is_empty(),
            given_up_files,
        };
        self.save(&r)?;
        self.hold.raise_recovering(&r.id)?;
        self.pool.begin_replacing(slot, &r.id)?;
        self.step(r)
    }

    fn give_up_path(&self) -> PathBuf {
        self.env.paths.var("abort-giveup.json")
    }

    /// 中止中の変更で台数の条件のために交換を始められないとき、あきらめて始められる欠けた割り当て名か（INV-0407）。
    pub fn can_abort_give_up(&self, slot: DiskSlot) -> Outcome<bool> {
        Ok(self.abort_blocked()? && self.pool.missing()?.contains(&slot) && tolerance::exceeded(&self.env, slot)?.is_some())
    }

    /// 確認を待っている、あきらめて始める依頼の割り当て名。
    pub fn abort_give_up_waiting(&self) -> Outcome<Option<DiskSlot>> {
        let Some(w) = store::load::<AbortGiveUp>(&self.give_up_path())? else { return Ok(None) };
        Ok(self.confirmation.is_waiting(&w.confirmation_id)?.then_some(w.slot))
    }

    /// 復元をあきらめて交換を始めるための確認コードを出す。受け入れの確認コードとは別のもの。
    pub fn request_abort_give_up(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        self.check_begin(slot)?;
        if !self.can_abort_give_up(slot)? {
            return Err(Problem::new(
                format!("{slot} は、復元をあきらめずに交換を始められます。"),
                "画面の「交換」で、そのまま始めてください。",
            ));
        }
        let display = format!("{slot} の復元をあきらめて、交換を始めます。{slot} のすべてのファイルは復元できません。");
        let operation = ConfirmedOperation { operation: GuardedOperation::Restore, key: give_up_key(slot), display };
        let confirmation_id = self.confirmation.request(operation)?;
        store::save(&self.give_up_path(), &AbortGiveUp { slot, confirmation_id })
    }

    pub fn confirm_abort_give_up(&self, code: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let w: AbortGiveUp = store::load(&self.give_up_path())?
            .ok_or_else(|| Problem::new("確認を待っている依頼がありません。", "画面の「交換」から、もう一度依頼してください。"))?;
        self.confirmation.confirm(&w.confirmation_id, code, true)?;
        self.check_begin(w.slot)?;
        // 依頼の後に HDD が戻ると、あきらめなくても交換できることがある。
        if !self.can_abort_give_up(w.slot)? {
            self.confirmation.cancel(&w.confirmation_id, "状況が変わりました。")?;
            store::remove(&self.give_up_path())?;
            return Err(Problem::new(format!("状況が変わったので、{} の復元はあきらめません。", w.slot), "画面の「交換」で、いまの状態を確認してください。"));
        }
        self.confirmation.consume(&w.confirmation_id, GuardedOperation::Restore, &give_up_key(w.slot))?;
        store::remove(&self.give_up_path())?;
        let mut lost = vec![format!("{} のすべてのファイル", w.slot)];
        lost.extend(self.restore.lost_with(w.slot)?);
        self.start(w.slot, lost)
    }

    /// 進められるところまで進める。5 秒ごとと、操作の後に呼ぶ。
    pub fn advance(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        tolerance::prune(&self.env)?;
        match self.current()? {
            Some(r) if r.is_open() => self.step(r),
            Some(r) => self.settle(r),
            None => Ok(()),
        }
    }

    /// 初期化か復元の依頼を保存した後、交換を保存する前に終わっていたら、その依頼を続きとして引き継ぐ。
    fn adopt(&self, r: &mut DiskReplacement) -> Outcome<()> {
        match r.state {
            ReplacementState::Holding if r.can_unplug => {
                let mine = |i: &DiskInitialization| i.is_open() && i.purpose == Purpose::Replacement(r.id.clone());
                let Some(i) = self.initialize.current()?.filter(mine) else { return Ok(()) };
                r.initialization_id = i.id;
                r.state = ReplacementState::Initializing;
            }
            ReplacementState::Initialized | ReplacementState::Restoring => {
                let mine = |x: &RecoveryRun| x.is_open() && x.work_id == r.id && x.id != r.recovery_id;
                let Some(run) = self.restore.current()?.filter(mine) else { return Ok(()) };
                r.recovery_id = run.id;
                r.state = ReplacementState::Restoring;
            }
            _ => return Ok(()),
        }
        self.save(r)
    }

    fn step(&self, mut r: DiskReplacement) -> Outcome<()> {
        self.adopt(&mut r)?;
        match r.state {
            ReplacementState::Holding if !r.can_unplug => {
                // 動いている sync と scrub が無いことを、実行権を取って確かめる。
                let Some(_idle) = snapraid::attempt(&self.env)? else { return Ok(()) };
                // 始めたときに保存できていなくても、停止と読み取り専用の無いまま、取り外しを案内しない（INV-0409）。
                self.hold.raise_recovering(&r.id)?;
                self.pool.begin_replacing(r.slot, &r.id)?;
                if !r.slot.is_parity() && snapraid::has_content(&self.env) {
                    // 読み取れなければ、元の HDD と同じ容量を求める。
                    r.file_bytes =
                        snapraid::file_sizes(&self.env).ok().and_then(|s| s.get(&r.slot.name()).copied()).unwrap_or(r.old.capacity.0);
                }
                self.pool.detach(r.slot)?;
                r.can_unplug = true;
                self.save(&r)
            }
            ReplacementState::Initializing => {
                let i = self.initialize.current()?.filter(|i| i.id == r.initialization_id);
                match i {
                    Some(i) if i.state == InitializationState::Mounted => {
                        // 先に保存する。この後で失敗しても、取りやめられないようにする（INV-0410）。
                        r.registered = true;
                        r.reason.clear();
                        self.save(&r)?;
                        // 新しい HDD の兆候を数え始める起点を保存する。
                        self.health.check()?;
                        self.pool.attach(r.slot)?;
                        r.state = ReplacementState::Initialized;
                        self.save(&r)?;
                        self.step(r)
                    }
                    Some(i) if i.is_open() => Ok(()),
                    other => {
                        r.state = ReplacementState::Holding;
                        r.reason = other.map(|i| i.reason).unwrap_or_default();
                        self.save(&r)
                    }
                }
            }
            // 復元をあきらめて始めた交換は、初期化が済んだら、復元できないものを示して受け入れを待つ。
            ReplacementState::Initialized if !r.given_up_files.is_empty() => {
                r.recovery_id = self.restore.give_up(self.scope(r.slot)?, &r.id, r.given_up_files.clone())?;
                r.state = ReplacementState::Restoring;
                self.save(&r)
            }
            ReplacementState::Restoring => {
                let Some(run) = self.restore.current()?.filter(|x| x.id == r.recovery_id) else { return Ok(()) };
                match run.state {
                    RecoveryState::Cancelled => {
                        r.state = ReplacementState::Initialized;
                        r.reason = run.reason;
                        self.save(&r)
                    }
                    RecoveryState::Verified | RecoveryState::Accepted if run.settled => {
                        r.state = ReplacementState::Completed;
                        r.reason = run.reason;
                        self.save(&r)?;
                        self.settle(r)
                    }
                    RecoveryState::Superseded => self.start_over(r),
                    _ => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    /// 結果を保存した後の依頼と記録。起動したときに、済んでいなければもう一度行う。
    fn settle(&self, mut r: DiskReplacement) -> Outcome<()> {
        if r.settled {
            return Ok(());
        }
        let outcome = if r.state == ReplacementState::Withdrawn {
            self.pool.withdraw_replacing(r.slot, &r.id)?;
            self.hold.release(&r.id, false)?;
            OperationOutcome::Cancelled
        } else {
            OperationOutcome::Succeeded
        };
        // あきらめた後は、残りの欠けている HDD の交換に、台数の条件を当てはめない（INV-0407）。
        let accepted = r.state == ReplacementState::Completed
            && self.restore.current()?.is_some_and(|x| x.id == r.recovery_id && x.state == RecoveryState::Accepted);
        tolerance::settle(&self.env, r.slot, accepted)?;
        self.journal.append(OperationRecord {
            id: r.run_id.clone(),
            kind: OperationKind::Replacement,
            outcome,
            at: self.env.now(),
            target: format!("{}：外した HDD は {}", r.slot, r.old.describe()),
            reason: r.reason.clone(),
            next: String::new(),
            work_id: r.id.clone(),
            files: vec![],
        })?;
        r.settled = true;
        self.save(&r)
    }

    /// 交換用の HDD に要る容量。
    pub fn capacity(&self, r: &DiskReplacement) -> Outcome<CapacityRange> {
        let register = self.inventory.register()?.unwrap_or_default();
        let mut capacities: std::collections::BTreeMap<_, _> = register.disks.iter().map(|(s, d)| (*s, d.identity.capacity)).collect();
        capacities.insert(r.slot, r.old.capacity);
        Ok(CapacityRange::of(r.slot, &capacities, r.file_bytes))
    }

    /// この交換で外した HDD か（INV-0415）。
    pub fn has_removed(&self, r: &DiskReplacement, survey: &DiskSurvey, disk: &SurveyedDisk) -> Outcome<bool> {
        let serial = &disk.identity.serial;
        let register = self.inventory.register()?.unwrap_or_default();
        let shared = survey.disks.iter().filter(|d| d.identity.serial == *serial).count() > 1
            || register.disks.iter().any(|(s, d)| *s != r.slot && d.identity.serial == *serial);
        Ok(r.has_removed(&disk.uuids, &disk.identity, shared))
    }

    /// 交換用の HDD を選び、初期化を依頼する。
    pub fn choose(&self, disk_key: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut r = self.open()?;
        if r.state != ReplacementState::Holding || !r.can_unplug {
            return Err(Problem::new("まだ、交換用の HDD を選べる段階ではありません。", "画面を開き直して、次にすることを確認してください。"));
        }
        let survey = self.inventory.survey()?;
        let disk = survey
            .disks
            .iter()
            .find(|d| d.identity.key() == disk_key)
            .ok_or_else(|| Problem::new("選んだ HDD が見つかりません。", "HDD の接続を確認し、調べ直してから選んでください。"))?;
        if self.has_removed(&r, &survey, disk)? {
            return Err(Problem::new("この交換で外した HDD なので、選べません。", "別の HDD を接続して、調べ直してください。"));
        }
        self.capacity(&r)?.check(disk.identity.capacity)?;
        // シリアルが重複する HDD は、1 台だけを接続して初期化するので、ほかの HDD は数えない。
        if !disk.serial_clash {
            self.refuse_too_many(r.slot)?;
        }
        let i = self.initialize.request(r.slot, disk_key, Purpose::Replacement(r.id.clone()))?;
        r.initialization_id = i.id;
        r.state = ReplacementState::Initializing;
        self.save(&r)
    }

    /// 確認の済んだ初期化を実行する。
    pub fn run_initialization(&self) -> Outcome<()> {
        let r = self.open()?;
        let i = self.initialize.current()?.filter(|i| i.id == r.initialization_id);
        if i.is_some_and(|i| !i.seen.serial_clash)
            && let Err(p) = self.refuse_too_many(r.slot)
        {
            // 確認の後に別の HDD が欠けた。書き込まずに取り消す。
            self.initialize.abandon(&r.initialization_id, &p)?;
            self.advance()?;
            return Err(p);
        }
        let result = self.initialize.run(&r.initialization_id);
        self.advance()?;
        result
    }

    fn scope(&self, slot: DiskSlot) -> Outcome<Scope> {
        let uuid = self.pool.layout()?.entries.get(&slot).map(|e| e.uuid.clone()).unwrap_or_default();
        Ok(if slot.is_parity() { Scope::Parity(ParityRebuild { uuid, slot }) } else { Scope::Disk { slot, uuid } })
    }

    /// 復元（パリティなら再作成）を依頼する。
    pub fn request_restore(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut r = self.open()?;
        if r.state != ReplacementState::Initialized {
            return Err(Problem::new("交換用の HDD の初期化が済んでいないか、復元をもう依頼しています。", "画面を開き直して、次にすることを確認してください。"));
        }
        self.restore.check_mounts_for(Some(r.slot))?;
        // 1 台だけを接続して初期化したときに書けなかった、対応表のコピーを書き直す。
        self.inventory.update_ports(&self.inventory.survey()?)?;
        r.recovery_id = self.restore.request_for_replacement(self.scope(r.slot)?, &r.id)?;
        r.state = ReplacementState::Restoring;
        self.save(&r)
    }

    /// 別の HDD が欠けて復元を始められないので、あきらめる。続けて、確認コードで受け入れる。
    pub fn give_up(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut r = self.open()?;
        if !matches!(r.state, ReplacementState::Initialized | ReplacementState::Restoring) {
            return Err(Problem::new("まだ復元の段階ではありません。", "画面を開き直してください。"));
        }
        if tolerance::exceeded(&self.env, r.slot)?.is_none() {
            return Err(Problem::new("ほかの HDD はそろっているので、復元を始められます。", "「復元を依頼する」を押してください。"));
        }
        let mut lost = vec![format!("{} のすべてのファイル", r.slot)];
        lost.extend(self.restore.lost_with(r.slot)?);
        r.recovery_id = self.restore.give_up(self.scope(r.slot)?, &r.id, lost)?;
        r.state = ReplacementState::Restoring;
        r.given_up = true;
        self.save(&r)
    }

    /// 交換用の HDD も故障したので、さらに別の HDD に替える。
    pub fn replace_again(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let r = self.open()?;
        if !matches!(r.state, ReplacementState::Initialized | ReplacementState::Restoring) {
            return Err(Problem::new("交換用の HDD は、まだ登録されていません。", "別の HDD を選んでください。"));
        }
        self.restore.supersede(&r.id)?;
        self.start_over(r)
    }

    /// いま登録されている交換用の HDD を外し、別の HDD を選ぶ段階に戻す。
    fn start_over(&self, mut r: DiskReplacement) -> Outcome<()> {
        if let Some(d) = self.inventory.register()?.unwrap_or_default().disks.get(&r.slot) {
            r.removed.push(d.uuid.clone());
            r.removed_disks.push(d.identity.clone());
        }
        r.state = ReplacementState::Holding;
        r.can_unplug = false;
        r.recovery_id.clear();
        r.initialization_id.clear();
        r.reason = "交換用の HDD を、もう一度替えます。".into();
        self.save(&r)?;
        self.step(r)
    }

    /// 交換用の HDD を登録する前だけ、取りやめられる（INV-0410）。
    pub fn withdraw(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut r = self.open()?;
        // 登録した直後に終わって、まだ保存していないこともある。
        let register = self.inventory.register()?.unwrap_or_default();
        if r.registered || register.disks.get(&r.slot).is_some_and(|d| !r.removed.contains(&d.uuid)) {
            return Err(Problem::new("交換用の HDD をもう登録したので、取りやめられません。", "復元を最後まで進めてください。"));
        }
        if let Some(i) = self.initialize.current()?.filter(|i| i.id == r.initialization_id && i.is_open()) {
            // 動いていれば、ここで拒否される。
            self.initialize.cancel(&i.id)?;
        }
        r.state = ReplacementState::Withdrawn;
        r.reason = "人が取りやめました。".into();
        self.save(&r)?;
        self.settle(r)
    }

    /// 1 台だけを接続したことで生じた欠けと USB の切断を、1 回で確認する。
    pub fn confirm_returned(&self, observation_id: &str) -> Outcome<()> {
        let replacing = self.current()?.filter(DiskReplacement::is_open).map(|r| r.slot);
        self.health.check_shown(observation_id)?;
        let back: Vec<DiskSlot> = self.pool.reasons()?.missing().into_iter().filter(|s| Some(*s) != replacing).collect();
        if !back.is_empty() {
            self.pool.confirm_return(&back)?;
        }
        self.health.acknowledge_disconnects(observation_id)
    }

    /// 起動したとき。停止と読み取り専用を付け直し、済んだ段階の次から続ける。
    pub fn recover(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let Some(r) = self.current()? else { return Ok(()) };
        if !r.is_open() {
            return self.settle(r);
        }
        if self.hold.released_by(&r.id)?.is_none() {
            self.hold.raise_recovering(&r.id)?;
            self.pool.begin_replacing(r.slot, &r.id)?;
            // もう一度替えている間も、外すように案内した HDD をマウントしたままにしない。
            if r.can_unplug && matches!(r.state, ReplacementState::Holding | ReplacementState::Initializing) {
                self.pool.detach(r.slot)?;
            }
        }
        self.step(r)
    }
}
