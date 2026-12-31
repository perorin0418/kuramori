//! 復元の依頼・確認・実行・やり直し・受け入れ。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::journal::application::journal::Journal;
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::protection::application::hold::Hold;
use crate::protection::application::parity_state;
use crate::protection::application::trial::Trial;
use crate::protection::application::change_guard::layout_change;
use crate::protection::domain::change_set::ChangeKind;
use crate::protection::domain::sync_hold::{HoldReason, ReleasedBy};
use crate::protection::infrastructure::snapraid;
use crate::provisioning::application::pool::Pool;
use crate::recovery::application::tolerance;
use crate::recovery::domain::disk_replacement::DiskReplacement;
use crate::recovery::domain::recovery_run::{RecoveryRun, RecoveryState, Scope, Target, TargetState};
use crate::recovery::domain::shared::{ConfirmedOperation, DiskSlot, OperationRecord};
use crate::recovery::infrastructure::rescue;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn unfinished_parity(slot: DiskSlot) -> String {
    format!("{slot} のパリティ（再作成が済んでいません）")
}

/// 復元できる見込みのファイルの一覧。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidates {
    pub id: String,
    pub at: Timestamp,
    pub synced_run: String,
    pub synced_at: Option<Timestamp>,
    pub files: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct Restore {
    env: Env,
    journal: Journal,
    confirmation: Confirmation,
    hold: Hold,
    pool: Pool,
    trial: Trial,
}

impl Restore {
    pub fn new(env: Env) -> Self {
        Self {
            journal: Journal::new(env.clone()),
            confirmation: Confirmation::new(env.clone()),
            hold: Hold::new(env.clone()),
            pool: Pool::new(env.clone()),
            trial: Trial::new(env.clone()),
            env,
        }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("recovery.json")
    }

    fn candidates_path(&self) -> PathBuf {
        self.env.paths.var("candidates.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("recovery.lock"))
    }

    fn save(&self, run: &RecoveryRun) -> Outcome<()> {
        store::save(&self.path(), run)
    }

    fn load(&self) -> Outcome<Option<RecoveryRun>> {
        store::load(&self.path())
    }

    /// いちばん新しい復元。期限の切れた確認は、ここで反映する。
    pub fn current(&self) -> Outcome<Option<RecoveryRun>> {
        let _lock = self.lock()?;
        self.refresh()?;
        self.load()
    }

    fn open(&self) -> Outcome<Option<RecoveryRun>> {
        Ok(self.load()?.filter(RecoveryRun::is_open))
    }

    fn last_sync(&self) -> Outcome<(String, Option<Timestamp>)> {
        let history = self.journal.history()?;
        let last = history.last(OperationKind::Sync, OperationOutcome::Succeeded);
        Ok(last.map(|r| (r.id.clone(), Some(r.at))).unwrap_or_default())
    }

    /// すべての HDD が正しい UUID でマウントされていて、読めるか（INV-0417）。
    pub fn check_mounts(&self) -> Outcome<()> {
        self.check_mounts_for(None)
    }

    /// `target` の交換の中の復元では、パリティの台数で復元できる範囲の欠けは、あってよい（INV-0407）。
    pub fn check_mounts_for(&self, target: Option<DiskSlot>) -> Outcome<()> {
        let tolerated: Vec<DiskSlot> = match target {
            Some(t) if tolerance::exceeded(&self.env, t)?.is_none() => {
                self.pool.missing()?.into_iter().filter(|s| *s != t).collect()
            }
            _ => vec![],
        };
        let bad = self.not_ready(&tolerated)?;
        if bad.is_empty() {
            return Ok(());
        }
        Err(Problem::new(
            format!("HDD がそろっていないので、復元を始められません：{}。", bad.join("、")),
            "HDD の接続と電源を確認してください。戻らなければ、画面の「交換」で別の HDD に替えてください。",
        ))
    }

    fn not_ready(&self, tolerated: &[DiskSlot]) -> Outcome<Vec<String>> {
        let states = self.pool.states()?;
        Ok(self
            .pool
            .slots()
            .iter()
            .filter(|slot| !tolerated.contains(slot))
            .filter_map(|slot| match states.iter().find(|(s, _)| s == slot) {
                Some((_, st)) if st.is_ready() => None,
                Some((_, st)) => Some(format!("{slot}（{}）", st.describe())),
                None => Some(format!("{slot}（対応表に無い）")),
            })
            .collect())
    }

    /// 書き込みと検証の間に HDD が外れていたら、結果を使わずに中断にする（INV-0404）。
    /// root はマウントしていないフォルダも読めるので、SnapRAID は「全部が無い」として検証を終えることがある。
    fn require_still_mounted(&self, target: Option<DiskSlot>) -> Outcome<()> {
        let tolerated = match target {
            Some(t) if tolerance::exceeded(&self.env, t)?.is_none() => {
                self.pool.missing()?.into_iter().filter(|s| *s != t).collect()
            }
            _ => vec![],
        };
        let bad = self.not_ready(&tolerated)?;
        if bad.is_empty() {
            return Ok(());
        }
        Err(Problem::new(
            format!("復元の途中で HDD が使えなくなったので、結果を確かめられません：{}。", bad.join("、")),
            "HDD の接続と電源を確認してから、再開してください。",
        ))
    }

    /// 最後の sync の時点にあって、今は無いファイルを調べる。
    pub fn search(&self) -> Outcome<Candidates> {
        self.refuse_during_change()?;
        let Some(_running) = snapraid::attempt(&self.env)? else {
            return Err(Problem::new("sync か scrub が動いています。", "終わってから、もう一度調べてください。"));
        };
        self.check_mounts()?;
        if !snapraid::has_content(&self.env) {
            return Err(Problem::new("sync がまだ 1 回も成功していないので、復元できるファイルがありません。", "先に「動作の試験」を済ませてください。"));
        }
        let (synced_run, synced_at) = self.last_sync()?;
        let files = snapraid::diff(&self.env)?
            .changes
            .into_iter()
            .filter(|c| c.kind == ChangeKind::Removed)
            // 別の HDD に同じパスのファイルがあれば、今もあるファイルなので除く。
            .filter(|c| !self.pool.data_slots().iter().any(|d| std::fs::symlink_metadata(rescue::at(&self.env, &d.name(), &c.path)).is_ok()))
            .map(|c| (c.disk, c.path))
            .collect();
        let found = Candidates { id: random_hex(8), at: self.env.now(), synced_run, synced_at, files };
        store::save(&self.candidates_path(), &found)?;
        Ok(found)
    }

    /// 前に調べた一覧。その後に sync が成功していれば、もう使えない。
    pub fn candidates(&self) -> Outcome<Option<Candidates>> {
        let last = self.last_sync()?.0;
        Ok(store::load::<Candidates>(&self.candidates_path()).ok().flatten().filter(|found| found.synced_run == last))
    }

    /// 選んだファイルかフォルダの復元を依頼する。一覧に無いものは受け付けない。
    pub fn request(&self, chosen: &[String]) -> Outcome<()> {
        if self.trial.current()?.is_open() {
            return Err(Problem::new("動作の試験が動いています。", "試験が終わってから依頼してください。"));
        }
        let found = self
            .candidates()?
            .ok_or_else(|| Problem::new("ファイルの一覧が古くなっています。", "削除したファイルを調べ直してから選んでください。"))?;
        self.request_from(&found, chosen, false)
    }

    /// 動作の試験で削除したファイルの復元を依頼する。
    pub fn request_for_trial(&self) -> Outcome<()> {
        let Some(file) = self.trial.current()?.restoring else { return Ok(()) };
        if self.current()?.is_some_and(|r| r.is_open()) {
            return Ok(());
        }
        let asked = self.search().and_then(|found| self.request_from(&found, &[file.path], true));
        if let Err(p) = asked {
            self.trial.finish_restore(Err(p.clone()))?;
            return Err(p);
        }
        Ok(())
    }

    fn request_from(&self, found: &Candidates, chosen: &[String], for_trial: bool) -> Outcome<()> {
        let mut targets = BTreeSet::new();
        for c in chosen {
            let c = c.trim_end_matches('/');
            let under = |p: &str| p == c || p.strip_prefix(c).is_some_and(|r| r.starts_with('/'));
            let matched: Vec<_> = found.files.iter().filter(|(_, p)| under(p)).collect();
            if c.is_empty() || matched.is_empty() {
                return Err(Problem::new(format!("「{c}」は、復元できるファイルの一覧にありません。"), "一覧から選び直してください。"));
            }
            targets.extend(matched.into_iter().cloned());
        }
        if targets.is_empty() {
            return Err(Problem::new("復元するファイルが選ばれていません。", "一覧から 1 つ以上選んでください。"));
        }
        self.refuse_during_change()?;
        self.check_mounts()?;
        let targets = targets.iter().map(|(d, p)| Target::new(d, p)).collect();
        let id = random_hex(8);
        self.begin(Scope::Files, &id.clone(), id, targets, for_trial)
    }

    /// 構成の変更が終わっていない間は、削除したファイルを復元しない（INV-0411）。
    fn refuse_during_change(&self) -> Outcome<()> {
        if layout_change(self.env.clone()).current()?.is_some_and(|c| !c.state.is_over()) {
            return Err(Problem::new(
                "構成の変更中なので、削除したファイルの復元は始められません。",
                "構成の変更が終わるのを待ってから、もう一度始めてください。",
            ));
        }
        Ok(())
    }

    /// 交換の中の復元を依頼する。停止の ID には、交換の ID を使う。
    pub fn request_for_replacement(&self, scope: Scope, work_id: &str) -> Outcome<String> {
        self.check_mounts_for(scope.slot())?;
        let id = random_hex(8);
        self.begin(scope, work_id, id.clone(), vec![], false)?;
        Ok(id)
    }

    fn begin(&self, scope: Scope, work_id: &str, id: String, targets: Vec<Target>, for_trial: bool) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        if let Some(open) = self.open()? {
            return Err(Problem::new(
                format!("前の復元が終わっていません：{}。", open.title()),
                "画面の「復元」か「交換」で、その復元を再開するか、受け入れてください。",
            ));
        }
        if scope == Scope::Files
            && self.hold.load()?.reasons.iter().any(|r| matches!(r, HoldReason::Recovering { .. } | HoldReason::Unrecoverable { .. }))
        {
            return Err(Problem::new("終わっていない復元か交換があります。", "画面の「交換」を開き、続きを行ってください。"));
        }
        // 停止を解除した直後で、交換がまだ終わりを保存していないこともある（INV-0411）。
        let replacing: Option<DiskReplacement> = store::load(&self.env.paths.var("replacement.json"))?;
        if scope == Scope::Files && replacing.is_some_and(|r| r.is_open()) {
            return Err(Problem::new("終わっていない交換があります。", "画面の「交換」を開き、続きを行ってください。"));
        }
        let (synced_run, synced_at) = self.last_sync()?;
        let run = RecoveryRun {
            id,
            work_id: work_id.into(),
            run_id: random_hex(8),
            scope,
            state: RecoveryState::Requested,
            targets,
            lost: vec![],
            new_folders: vec![],
            confirmation_id: String::new(),
            accept_id: String::new(),
            synced_run,
            synced_at,
            started: false,
            settled: false,
            checked: false,
            ended_at: None,
            for_trial,
            reason: String::new(),
            next: String::new(),
        };
        // 復元を先に保存する。停止だけが残って、解除できなくなるのを防ぐ。
        self.save(&run)?;
        self.hold.raise_recovering(work_id)?;
        self.ask_when_idle()
    }

    /// 期限の切れた確認を反映し、動いているものが無ければ確認コードを作る。5 秒ごとに呼ぶ。
    pub fn advance(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        self.ask_when_idle()
    }

    fn refresh(&self) -> Outcome<()> {
        let Some(mut run) = self.load()? else { return Ok(()) };
        if !run.is_open() {
            // 前の後始末が失敗していれば、もう一度行う（INV-0416）。
            return self.settle(run);
        }
        // 停止は解除したが、受け入れ済みと保存する前に終わった（INV-0405）。
        if run.state == RecoveryState::Incomplete && self.hold.released_by(&run.work_id)? == Some(ReleasedBy::Code) {
            return self.accepted(run);
        }
        if !run.accept_id.is_empty() && !self.confirmation.is_waiting(&run.accept_id)? {
            run.accept_id.clear();
            self.save(&run)?;
        }
        if run.confirmation_id.is_empty() || self.confirmation.is_waiting(&run.confirmation_id)? {
            return Ok(());
        }
        match run.state {
            RecoveryState::Requested => self.close_cancelled(run, "確認が取り消されたか、10 分の期限が切れました。"),
            RecoveryState::Reconfirmed => {
                run.state = RecoveryState::Interrupted;
                run.confirmation_id.clear();
                self.save(&run)
            }
            _ => Ok(()),
        }
    }

    fn ask_when_idle(&self) -> Outcome<()> {
        let Some(mut run) = self.open()? else { return Ok(()) };
        let asks = matches!(run.state, RecoveryState::Requested | RecoveryState::Reconfirmed) && run.confirmation_id.is_empty();
        if !asks {
            return Ok(());
        }
        // 依頼したときに停止を保存できていなくても、停止の無いまま進めない（INV-0401）。
        self.hold.raise_recovering(&run.work_id)?;
        if snapraid::attempt(&self.env)?.is_none() {
            return Ok(());
        }
        // 待っていた sync が成功すると、消したファイルは復元できなくなる。
        if run.scope == Scope::Files && !run.started && self.last_sync()?.0 != run.synced_run {
            return self.close_cancelled(run, "依頼したときに動いていた sync が成功したので、選んだファイルは復元できなくなりました。");
        }
        let operation = if matches!(run.scope, Scope::Parity(_)) { GuardedOperation::RebuildParity } else { GuardedOperation::Restore };
        let display = match run.targets.first() {
            Some(t) if run.targets.len() == 1 => format!("{}：{}", run.title(), t.path),
            Some(t) => format!("{}：{} ほか", run.title(), t.path),
            None => run.title(),
        };
        match self.confirmation.request(ConfirmedOperation { operation, key: run.key(), display }) {
            Ok(id) => {
                run.confirmation_id = id;
                self.save(&run)
            }
            // ほかの確認が終わるのを待つ。
            Err(_) => Ok(()),
        }
    }

    fn record(&self, run: &RecoveryRun, id: &str, outcome: OperationOutcome, files: Vec<String>) -> Outcome<()> {
        self.journal.append(OperationRecord {
            id: id.into(),
            kind: if matches!(run.scope, Scope::Parity(_)) { OperationKind::ParityRebuild } else { OperationKind::Restore },
            outcome,
            at: run.ended_at.unwrap_or_else(|| self.env.now()),
            target: run.title(),
            reason: run.reason.clone(),
            next: run.next.clone(),
            work_id: run.work_id.clone(),
            files: files.into_iter().take(1000).collect(),
        })
    }

    /// 終わっていない復元の、前の実行の終わり方を記録する。記録してあれば増えない。
    fn record_stop(&self, run: &RecoveryRun) -> Outcome<()> {
        match run.state {
            RecoveryState::Interrupted => self.record(run, &run.run_id, OperationOutcome::Interrupted, vec![]),
            RecoveryState::Incomplete => self.record(run, &run.run_id, OperationOutcome::Incomplete, run.unrecovered()),
            _ => Ok(()),
        }
    }

    /// 一度も書き込んでいない復元を終わらせる。交換の中なら、停止を続ける（INV-0412）。
    fn close_cancelled(&self, mut run: RecoveryRun, why: &str) -> Outcome<()> {
        self.confirmation.cancel(&run.confirmation_id, why)?;
        run.state = RecoveryState::Cancelled;
        run.ended_at = Some(self.env.now());
        run.reason = why.into();
        self.save(&run)?;
        self.settle(run)
    }

    /// 結果を保存した後の依頼。途中で電源が切れても、起動したときに同じものをもう一度行う（INV-0416）。
    fn settle(&self, mut run: RecoveryRun) -> Outcome<()> {
        if run.settled {
            return Ok(());
        }
        let slot = run.scope.slot();
        let mut trial = Ok(());
        match run.state {
            RecoveryState::Verified => {
                if let Some(slot) = slot {
                    self.pool.ensure_keep_file(slot)?;
                }
                self.hold.release(&run.work_id, true)?;
                self.record(&run, &run.run_id, OperationOutcome::Succeeded, vec![])?;
            }
            RecoveryState::Accepted => {
                self.record(&run, &format!("{}-accepted", run.id), OperationOutcome::Accepted, run.unrecovered())?;
            }
            RecoveryState::Cancelled => {
                if slot.is_none() {
                    self.hold.release(&run.work_id, false)?;
                }
                self.record(&run, &run.run_id, OperationOutcome::Cancelled, vec![])?;
                trial = Err(Problem::new(format!("復元の試験を取り消しました。{}", run.reason), "もう一度試験してください。"));
            }
            RecoveryState::Superseded => {
                self.record(&run, &format!("{}-superseded", run.id), OperationOutcome::Cancelled, vec![])?;
            }
            _ => return Ok(()),
        }
        if let Some(slot) = slot.filter(|_| matches!(run.state, RecoveryState::Verified | RecoveryState::Accepted)) {
            self.pool.finish_replacing(slot, &run.work_id)?;
        }
        run.settled = true;
        self.save(&run)?;
        if run.for_trial { self.trial.finish_restore(trial) } else { Ok(()) }
    }

    /// 確認コードを照合する。通ったら、続けて `execute` を呼ぶ。
    pub fn confirm(&self, code: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        let mut run = self
            .open()?
            .filter(|r| matches!(r.state, RecoveryState::Requested | RecoveryState::Reconfirmed) && !r.confirmation_id.is_empty())
            .ok_or_else(|| Problem::new("確認を待っている復元がありません。", "復元の依頼からやり直してください。"))?;
        let result = self.confirmation.confirm(&run.confirmation_id, code, true);
        if result.is_err() {
            self.refresh()?;
            return result;
        }
        if run.state == RecoveryState::Reconfirmed {
            // やり直しは、確認が済んで初めて 1 回の実行になる（INV-0413）。
            run.run_id = random_hex(8);
        }
        run.state = RecoveryState::Confirmed;
        self.save(&run)
    }

    /// 確認した復元を、1 回だけ実行する。
    pub fn execute(&self) -> Outcome<()> {
        let mut run = {
            let _lock = self.lock()?;
            self.open()?
                .filter(|r| r.state == RecoveryState::Confirmed)
                .ok_or_else(|| Problem::new("確認コードでの確認が済んでいません。", "確認コードを入れてください。"))?
        };
        let _running = snapraid::wait(&self.env)?;
        if let Err(p) = self.prepare(&mut run) {
            let _lock = self.lock()?;
            if !run.started {
                run.next = p.next.clone();
                self.close_cancelled(run, &p.cause)?;
            } else {
                self.confirmation.cancel(&run.confirmation_id, &p.cause)?;
                self.interrupt(run, &p)?;
            }
            return Err(p);
        }
        let result = self.work(&mut run).and_then(|()| {
            self.require_still_mounted(run.scope.slot()).inspect_err(|_| run.lost.clear())
        });
        let _lock = self.lock()?;
        run.ended_at = Some(self.env.now());
        run.checked = result.is_ok();
        // 計算できなかった部分が残っていれば、次の sync で作り直して検証する。
        if result.is_ok() && run.lost.is_empty() && matches!(run.scope, Scope::Parity(_)) {
            parity_state::mark_finished(&self.env)?;
        }
        match result {
            Err(p) => {
                self.interrupt(run, &p)?;
                Err(p)
            }
            Ok(()) if run.unrecovered().is_empty() => {
                run.state = RecoveryState::Verified;
                self.save(&run)?;
                self.settle(run)
            }
            Ok(()) => {
                rescue::note_partials(&self.env, &mut run.targets);
                self.leave(run)
            }
        }
    }

    /// 書き込みの直前に、マウントと対象を確かめる。
    fn prepare(&self, run: &mut RecoveryRun) -> Outcome<()> {
        self.check_mounts_for(run.scope.slot())?;
        self.hold.raise_recovering(&run.work_id)?;
        let expected = match &run.scope {
            Scope::Files => None,
            Scope::Disk { slot, uuid } => Some((*slot, uuid.clone())),
            Scope::Parity(p) => Some((p.slot, p.uuid.clone())),
        };
        if let Some((slot, uuid)) = expected
            && self.pool.layout()?.entries.get(&slot).is_none_or(|e| e.uuid != uuid)
        {
            return Err(Problem::new(format!("{slot} の HDD が、確認したものと違います。"), "復元の依頼からやり直してください。"));
        }
        let operation = if matches!(run.scope, Scope::Parity(_)) { GuardedOperation::RebuildParity } else { GuardedOperation::Restore };
        self.confirmation.consume(&run.confirmation_id, operation, &run.key())?;
        run.confirmation_id.clear();
        run.lost.clear();
        run.checked = false;
        run.reason.clear();
        run.next.clear();
        if matches!(run.scope, Scope::Parity(_)) {
            parity_state::mark_unfinished(&self.env)?;
        }
        rescue::clear_way(&self.env, &mut run.targets)?;
        run.new_folders.extend(rescue::missing_folders(&self.env, &run.targets));
        run.state = RecoveryState::Running;
        run.started = true;
        self.save(run)
    }

    fn work(&self, run: &mut RecoveryRun) -> Outcome<()> {
        let owner = self.pool.owner()?;
        match run.scope.clone() {
            Scope::Files => {
                rescue::restore_files(&self.env, &mut run.targets)?;
                // 所有者を変えると、復元したファイルを自分のものと見分けられなくなる。結果を先に保存する。
                self.save(run)?;
                let files = run.targets.iter().filter(|t| t.state == TargetState::Verified).map(|t| (&t.disk, &t.path));
                let folders = run.new_folders.iter().map(|(d, p)| (d, p));
                let paths: Vec<PathBuf> =
                    folders.chain(files).map(|(d, p)| rescue::at(&self.env, d, p)).filter(|p| p.exists()).collect();
                rescue::set_owner(&self.env, &owner, &paths)?;
                let disks: std::collections::BTreeSet<&String> = run.targets.iter().map(|t| &t.disk).collect();
                disks.into_iter().try_for_each(|d| rescue::flush(&self.env, d))
            }
            // 一度も sync していなければ、復元するものも、計算し直すものも無い。
            _ if !snapraid::has_content(&self.env) => {
                run.reason = "sync がまだ 1 回も成功していないので、復元するものはありませんでした。".into();
                Ok(())
            }
            Scope::Disk { slot, .. } => {
                run.lost = rescue::restore_disk(&self.env, slot)?;
                rescue::set_owner_of_disk(&self.env, &owner, slot)?;
                rescue::flush(&self.env, &slot.name())
            }
            Scope::Parity(p) => {
                run.lost = rescue::rebuild_parity(&self.env, p.slot)?;
                Ok(())
            }
        }
    }

    fn interrupt(&self, mut run: RecoveryRun, why: &Problem) -> Outcome<()> {
        // 書き込みを始めていなければ、いまあるファイルは人が置いたもの。
        if run.state == RecoveryState::Running {
            rescue::note_partials(&self.env, &mut run.targets);
        }
        run.state = RecoveryState::Interrupted;
        run.ended_at = Some(self.env.now());
        run.confirmation_id.clear();
        run.reason = why.cause.clone();
        run.next = "画面の「復元」か「交換」で、再開するか、復元できないファイルを受け入れるかを選んでください。".into();
        self.save(&run)?;
        self.record(&run, &run.run_id, OperationOutcome::Interrupted, vec![])
    }

    /// 復元できないファイルが残った。一覧を保存してから、停止を置き換える（INV-0405）。
    fn leave(&self, mut run: RecoveryRun) -> Outcome<()> {
        run.state = RecoveryState::Incomplete;
        run.ended_at = Some(self.env.now());
        (run.reason, run.next) = match run.scope {
            Scope::Parity(_) if !run.checked => (
                "パリティの再作成が済んでいません。ファイルは失われていませんが、いまは HDD の故障に備えられません。".into(),
                "もう一度試すか、確認コードで受け入れるかを選んでください。受け入れると、次の sync でパリティを作り直します。".into(),
            ),
            Scope::Parity(_) => (
                format!("ファイル {} 件の部分は、パリティを計算できませんでした。最後の sync より後に変えたファイルなら、失われていません。", run.unrecovered().len()),
                "受け入れて sync すると、いまの内容で守れるようになります。変えた覚えの無いファイルは、中身が壊れていないかを先に確認してください。".into(),
            ),
            _ => (
                format!("復元できないファイルが {} 件あります。", run.unrecovered().len()),
                "もう一度試すか、確認コードで受け入れるかを選んでください。受け入れて sync すると、もう復元できません。".into(),
            ),
        };
        self.save(&run)?;
        self.hold.replace_with_unrecoverable(&run.work_id)?;
        self.record(&run, &run.run_id, OperationOutcome::Incomplete, run.unrecovered())?;
        if run.for_trial {
            self.trial.finish_restore(Err(Problem::new(run.reason, "画面の「復元」で受け入れてから、もう一度試験してください。")))?;
        }
        Ok(())
    }

    /// 一度も書き込んでいない復元だけを取り消せる。
    pub fn cancel(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        let run = self.open()?.ok_or_else(|| Problem::new("取り消せる復元はありません。", "画面を開き直してください。"))?;
        if run.started || run.state != RecoveryState::Requested {
            return Err(Problem::new(
                "もう書き込みを始めているので、この復元は取り消せません。",
                "再開するか、復元できないファイルを受け入れてください。",
            ));
        }
        self.close_cancelled(run, "人が取り消しました。")
    }

    /// 中断したか、復元できないファイルが残った復元を、同じ対象でやり直す。新しい確認コードを求める。
    pub fn retry(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        let mut run = self
            .open()?
            .filter(|r| matches!(r.state, RecoveryState::Interrupted | RecoveryState::Incomplete))
            .ok_or_else(|| Problem::new("やり直せる復元はありません。", "画面を開き直してください。"))?;
        self.check_mounts_for(run.scope.slot())?;
        // 前の終わりを履歴に残せていなければ、上書きする前に残す。
        self.record_stop(&run)?;
        self.confirmation.cancel(&run.accept_id, "やり直すことにしました。")?;
        // 先に停止を復元中へ戻す。やり直しの途中で、受け入れの確認が通らないようにする（INV-0311）。
        self.hold.replace_with_recovering(&run.work_id)?;
        run.accept_id.clear();
        run.state = RecoveryState::Reconfirmed;
        self.save(&run)?;
        self.ask_when_idle()
    }

    /// 復元できないファイルを受け入れることを依頼する。中断した復元は、ここであきらめる。
    pub fn request_accept(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        let nothing = || Problem::new("受け入れを待っている、復元できないファイルはありません。", "画面を開き直して、いまの状態を確認してください。");
        let mut run = self.open()?.ok_or_else(nothing)?;
        match run.state {
            RecoveryState::Incomplete => {}
            RecoveryState::Interrupted | RecoveryState::Reconfirmed => {
                self.confirmation.cancel(&run.confirmation_id, "復元をあきらめました。")?;
                run.confirmation_id.clear();
                // 一覧が残っていれば、最後まで検証した後は何も書いていない。その一覧をそのまま使う。
                match &run.scope {
                    Scope::Disk { slot, .. } if run.lost.is_empty() => {
                        run.lost = vec![format!("{slot} の、検証が済んでいないすべてのファイル")];
                    }
                    Scope::Parity(p) if run.lost.is_empty() => run.lost = vec![unfinished_parity(p.slot)],
                    _ => {}
                }
                self.leave(run)?;
                run = self.open()?.ok_or_else(nothing)?;
            }
            _ => return Err(nothing()),
        }
        if let Some(slot) = run.scope.slot() {
            for line in self.lost_with(slot)? {
                if !run.lost.contains(&line) {
                    run.lost.push(line);
                }
            }
        }
        let left = run.unrecovered();
        let more = if left.len() > 1 { " ほか" } else { "" };
        let display = format!("{}：復元できないもの {} 件（{}{more}）を受け入れる", run.title(), left.len(), left.first().cloned().unwrap_or_default());
        run.accept_id = self.hold.request_accept(&run.work_id, &run.loss_key(), &display)?;
        self.save(&run)
    }

    /// `slot` の復元をあきらめると一緒に復元できなくなる、ほかの欠けている HDD のファイル。
    pub fn lost_with(&self, slot: DiskSlot) -> Outcome<Vec<String>> {
        // パリティの台数で復元できる欠けは、復元できないものに数えない。
        if tolerance::count(&self.env, slot)?.is_none() {
            return Ok(vec![]);
        }
        let others = self.pool.missing()?.into_iter().filter(|s| *s != slot && s.is_data());
        Ok(others.map(|s| format!("{s} のすべてのファイル（{slot} が無いと、{s} も復元できないため）")).collect())
    }

    pub fn cancel_accept(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        if let Some(mut run) = self.open()? {
            self.confirmation.cancel(&run.accept_id, "人が取り消しました。")?;
            run.accept_id.clear();
            self.save(&run)?;
        }
        Ok(())
    }

    pub fn confirm_accept(&self, code: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        let run = self
            .open()?
            .filter(|r| r.state == RecoveryState::Incomplete && !r.accept_id.is_empty())
            .ok_or_else(|| Problem::new("確認を待っている受け入れがありません。", "受け入れの依頼からやり直してください。"))?;
        self.hold.confirm_accept(&run.work_id, &run.accept_id, code)?;
        // HDD のファイルがすべて無くなっても sync できるように、停止を解除する前に管理用のファイルを作る。
        if let Scope::Disk { slot, .. } = &run.scope {
            self.pool.ensure_keep_file(*slot)?;
        }
        self.hold.accept(&run.work_id, &run.accept_id, &run.loss_key())?;
        self.accepted(run)
    }

    fn accepted(&self, mut run: RecoveryRun) -> Outcome<()> {
        run.state = RecoveryState::Accepted;
        run.ended_at = Some(self.env.now());
        run.accept_id.clear();
        run.next.clear();
        self.save(&run)?;
        self.settle(run)
    }

    /// 復元を始められないまま、あきらめる（INV-0407）。
    pub fn give_up(&self, scope: Scope, work_id: &str, lost: Vec<String>) -> Outcome<String> {
        let _lock = self.lock()?;
        self.refresh()?;
        if let Some(open) = self.open()? {
            // 止まった復元なら、書いたところまでを残して、あきらめる。
            let stopped = matches!(open.state, RecoveryState::Interrupted | RecoveryState::Reconfirmed | RecoveryState::Incomplete);
            if open.work_id == work_id && open.started && stopped {
                for id in [&open.confirmation_id, &open.accept_id] {
                    self.confirmation.cancel(id, "復元をあきらめました。")?;
                }
                let id = open.id.clone();
                self.leave(RecoveryRun { lost, checked: false, confirmation_id: String::new(), accept_id: String::new(), ..open })?;
                return Ok(id);
            }
            if open.work_id != work_id || open.started {
                return Err(Problem::new(format!("前の復元が終わっていません：{}。", open.title()), "その復元の画面で、受け入れてください。"));
            }
            self.close_cancelled(open, "復元をあきらめました。")?;
        }
        let (synced_run, synced_at) = self.last_sync()?;
        let id = random_hex(8);
        let run = RecoveryRun {
            id: id.clone(),
            work_id: work_id.into(),
            run_id: random_hex(8),
            scope,
            state: RecoveryState::Requested,
            targets: vec![],
            lost,
            new_folders: vec![],
            confirmation_id: String::new(),
            accept_id: String::new(),
            synced_run,
            synced_at,
            started: true,
            settled: false,
            checked: false,
            ended_at: None,
            for_trial: false,
            reason: String::new(),
            next: String::new(),
        };
        if matches!(run.scope, Scope::Parity(_)) {
            parity_state::mark_unfinished(&self.env)?;
        }
        self.leave(run)?;
        Ok(id)
    }

    /// 交換用の HDD をもう一度替える。前の復元を置き換え済みにし、停止は残す。
    pub fn supersede(&self, work_id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        self.refresh()?;
        if self.open()?.is_some_and(|r| r.work_id == work_id && matches!(r.state, RecoveryState::Running | RecoveryState::Confirmed)) {
            return Err(Problem::new("復元が動いています。", "終わるのを待ってください。"));
        }
        self.hold.raise_recovering(work_id)?;
        self.hold.replace_with_recovering(work_id)?;
        let Some(mut run) = self.open()?.filter(|r| r.work_id == work_id) else { return Ok(()) };
        for id in [&run.confirmation_id, &run.accept_id] {
            self.confirmation.cancel(id, "交換用の HDD を、もう一度替えることにしました。")?;
        }
        run.state = RecoveryState::Superseded;
        run.ended_at = Some(self.env.now());
        run.reason = "交換用の HDD を、もう一度替えることにしました。".into();
        run.next.clear();
        self.save(&run)?;
        self.settle(run)
    }

    /// 起動したとき。中断した復元と、済んでいない停止の解除を片付ける。
    pub fn recover(&self) -> Outcome<()> {
        let _lock = self.lock()?;
        let Some(run) = self.load()? else { return Ok(()) };
        if !run.is_open() {
            return self.settle(run);
        }
        // 受け入れの確認が済んだ直後に電源が切れた。
        if self.hold.released_by(&run.work_id)? == Some(ReleasedBy::Code) {
            return self.accepted(run);
        }
        self.hold.raise_recovering(&run.work_id)?;
        let stopped = Problem::new("復元の途中で、電源が切れたかサービスが終わりました。", "");
        match run.state {
            RecoveryState::Running => self.interrupt(run, &stopped)?,
            RecoveryState::Confirmed if run.started => self.interrupt(run, &stopped)?,
            RecoveryState::Confirmed => self.close_cancelled(run, &stopped.cause)?,
            RecoveryState::Requested if run.for_trial && self.trial.current()?.restoring.is_none() => {
                self.close_cancelled(run, "動作の試験が中断しました。")?
            }
            // 結果を保存した直後に電源が切れていれば、記録が残っていない。同じ ID なので、2 件にはならない。
            RecoveryState::Interrupted => self.record_stop(&run)?,
            RecoveryState::Incomplete => {
                self.hold.replace_with_unrecoverable(&run.work_id)?;
                self.record_stop(&run)?;
            }
            _ => {}
        }
        self.refresh()
    }
}
