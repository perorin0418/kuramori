//! HDD の交換を、決まった順で進める（INV-0409-ORDER）。

use super::restore::Restore;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::inventory::application::inventory::Inventory;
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
use crate::provisioning::domain::disk_initialization::{InitializationState, Purpose};
use crate::recovery::domain::disk_replacement::{CapacityRange, DiskReplacement, ReplacementState};
use crate::recovery::domain::recovery_run::{ParityRebuild, RecoveryState, Scope};
use crate::recovery::domain::shared::{DiskSlot, OperationRecord};
use std::path::PathBuf;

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

    /// 欠けている HDD。読み取り専用の理由に残っているものも数える。
    fn missing(&self) -> Outcome<Vec<DiskSlot>> {
        let reasons = self.pool.reasons()?;
        let states = self.pool.states()?;
        Ok(DiskSlot::ALL
            .into_iter()
            .filter(|s| reasons.is_missing(*s) || !states.iter().any(|(x, st)| x == s && st.is_ready()))
            .collect())
    }

    /// 交換を始められる HDD（欠けているか、故障の兆候がある）。
    pub fn eligible(&self) -> Outcome<Vec<DiskSlot>> {
        let missing = self.missing()?;
        let mut all = vec![];
        for slot in DiskSlot::ALL {
            if missing.contains(&slot) || self.health.has_sign(slot)? {
                all.push(slot);
            }
        }
        Ok(all)
    }

    /// 交換の対象のほかに欠けていれば、始めない（INV-0407）。
    fn refuse_two(&self, slot: DiskSlot) -> Outcome<()> {
        let others: Vec<String> = self.missing()?.into_iter().filter(|s| *s != slot).map(|s| s.to_string()).collect();
        if others.is_empty() {
            return Ok(());
        }
        Err(Problem::new(
            format!(
                "{slot} のほかに {} も欠けています。この構成で復元できるのは 1 台までなので、2 台以上が欠けたままでは復元できないことがあります。",
                others.join("、")
            ),
            "まず、欠けている HDD の接続と電源を確認してください。戻らなければ、残った HDD のファイルを、/srv/pool から別の場所へコピーしてください（読み取り専用で読めます。例：Pi の端末で cp -a /srv/pool/. <コピー先>/）。",
        ))
    }

    pub fn begin(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.lock()?;
        if self.current()?.is_some_and(|r| r.is_open()) {
            return Err(Problem::new("別の交換が終わっていません。", "その交換を最後まで進めるか、取りやめてください。"));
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
        let gone = self.missing()?.contains(&slot);
        if !gone && !self.health.has_sign(slot)? {
            return Err(Problem::new(format!("{slot} は正常なので、交換できません。"), "交換できるのは、欠けている HDD か、故障の兆候がある HDD だけです。"));
        }
        self.refuse_two(slot)?;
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
            by_sign: !gone,
            can_unplug: false,
            initialization_id: String::new(),
            registered: false,
            recovery_id: String::new(),
            file_bytes: 0,
            settled: false,
            reason: String::new(),
        };
        self.save(&r)?;
        self.hold.raise_recovering(&r.id)?;
        self.pool.begin_replacing(slot, &r.id)?;
        self.step(r)
    }

    /// 進められるところまで進める。5 秒ごとと、操作の後に呼ぶ。
    pub fn advance(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        match self.current()? {
            Some(r) if r.is_open() => self.step(r),
            _ => Ok(()),
        }
    }

    fn step(&self, mut r: DiskReplacement) -> Outcome<()> {
        match r.state {
            ReplacementState::Holding if !r.can_unplug => {
                // 動いている sync と scrub が無いことを、実行権を取って確かめる。
                let Some(_idle) = snapraid::attempt(&self.env)? else { return Ok(()) };
                if !r.slot.is_parity() && snapraid::has_content(&self.env) {
                    // 読み取れなければ、元の HDD と同じ容量を求める。
                    r.file_bytes =
                        snapraid::file_sizes(&self.env).ok().and_then(|s| s.get(r.slot.name()).copied()).unwrap_or(r.old.capacity.0);
                }
                self.pool.detach(r.slot)?;
                r.can_unplug = true;
                self.save(&r)
            }
            ReplacementState::Initializing => {
                let i = self.initialize.current()?.filter(|i| i.id == r.initialization_id);
                match i {
                    Some(i) if i.state == InitializationState::Mounted => {
                        r.registered = true;
                        r.reason.clear();
                        // 新しい HDD の兆候を数え始める起点を保存する。
                        self.health.check()?;
                        self.pool.attach(r.slot)?;
                        r.state = ReplacementState::Initialized;
                        self.save(&r)
                    }
                    Some(i) if i.is_open() => Ok(()),
                    other => {
                        r.state = ReplacementState::Holding;
                        r.reason = other.map(|i| i.reason).unwrap_or_default();
                        self.save(&r)
                    }
                }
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
        if disk.uuids.iter().any(|u| r.removed.contains(u)) {
            return Err(Problem::new("この交換で外した HDD なので、選べません。", "別の HDD を接続して、調べ直してください。"));
        }
        self.capacity(&r)?.check(disk.identity.capacity)?;
        // シリアルが重複する HDD は、1 台だけを接続して初期化するので、ほかの HDD は数えない。
        if !disk.serial_clash {
            self.refuse_two(r.slot)?;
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
            && let Err(p) = self.refuse_two(r.slot)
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
        Ok(if slot.is_parity() { Scope::Parity(ParityRebuild { uuid }) } else { Scope::Disk { slot, uuid } })
    }

    /// 復元（パリティなら再作成）を依頼する。
    pub fn request_restore(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut r = self.open()?;
        if r.state != ReplacementState::Initialized {
            return Err(Problem::new("交換用の HDD の初期化が済んでいないか、復元をもう依頼しています。", "画面を開き直して、次にすることを確認してください。"));
        }
        self.restore.check_mounts()?;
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
        let others: Vec<DiskSlot> = self.missing()?.into_iter().filter(|s| *s != r.slot).collect();
        if others.is_empty() {
            return Err(Problem::new("ほかの HDD はそろっているので、復元を始められます。", "「復元を依頼する」を押してください。"));
        }
        let mut lost = vec![format!("{} のすべてのファイル", r.slot)];
        lost.extend(others.iter().map(|s| format!("{s} のすべてのファイル（{} が無いと、{s} も復元できないため）", r.slot)));
        r.recovery_id = self.restore.give_up(self.scope(r.slot)?, &r.id, lost)?;
        r.state = ReplacementState::Restoring;
        self.save(&r)
    }

    /// 交換用の HDD も故障したので、さらに別の HDD に替える。
    pub fn replace_again(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut r = self.open()?;
        if !matches!(r.state, ReplacementState::Initialized | ReplacementState::Restoring) {
            return Err(Problem::new("交換用の HDD は、まだ登録されていません。", "別の HDD を選んでください。"));
        }
        self.restore.supersede(&r.id)?;
        if let Some(e) = self.pool.layout()?.entries.get(&r.slot) {
            r.removed.push(e.uuid.clone());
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
        if r.registered {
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
        self.health.acknowledge(observation_id)?;
        let back: Vec<DiskSlot> = self.pool.reasons()?.missing().into_iter().filter(|s| Some(*s) != replacing).collect();
        if back.is_empty() { Ok(()) } else { self.pool.confirm_return(&back) }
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
            if r.can_unplug && !r.registered {
                self.pool.detach(r.slot)?;
            }
        }
        self.step(r)
    }
}
