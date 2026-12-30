//! sync と scrub の実行。

use crate::protection::domain::sync_hold::HoldReason;
use super::health::Health;
use super::hold::Hold;
use super::limits::Limits;
use super::parity_state;
use std::collections::BTreeSet;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::journal::application::journal::{Ending, Journal, OpenRun};
use crate::journal::domain::operation_record::OperationKind;
use crate::provisioning::application::build::Build;
use crate::provisioning::application::pool::Pool;
use crate::protection::domain::change_limit::ChangeLimit;
use crate::protection::domain::change_set::{ChangeKind, ChangeSet};
use crate::protection::domain::scrub_run::{OLDER_THAN_DAYS, PERCENT, ScrubRun};
use crate::protection::domain::shared::DiskSlot;
use crate::protection::domain::sync_run::{LastRun, RunState, SyncMode, SyncRun, SyncSkip};
use crate::protection::infrastructure::snapraid;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 終わりを記録していない実行を保存するフォルダの名前。
pub const OWNER: &str = "protection";

const LAST_RUN: &str = "last-sync.json";

/// 見送った sync の変更の一覧。人は、これを見て 1 回だけ通すかを決める。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedChanges {
    pub id: String,
    pub at: Timestamp,
    pub changes: ChangeSet,
}

#[derive(Clone)]
pub struct Runner {
    env: Env,
    journal: Journal,
    hold: Hold,
    health: Health,
    limits: Limits,
    pool: Pool,
    build: Build,
}

impl Runner {
    pub fn new(env: Env) -> Self {
        Self {
            journal: Journal::new(env.clone()),
            hold: Hold::new(env.clone()),
            health: Health::new(env.clone()),
            limits: Limits::new(env.clone()),
            pool: Pool::new(env.clone()),
            build: Build::new(env.clone()),
            env,
        }
    }

    fn skipped_path(&self) -> PathBuf {
        self.env.paths.var("skipped.json")
    }

    /// 件数の上限で見送ったままの変更。
    pub fn skipped_changes(&self) -> Option<SkippedChanges> {
        store::load(&self.skipped_path()).ok().flatten()
    }

    /// 動いているものが終わるのを待ってから、sync する。
    pub fn sync(&self, mode: SyncMode) -> SyncRun {
        match snapraid::wait(&self.env) {
            Ok(lock) => self.sync_with(&lock, mode),
            Err(p) => SyncRun { mode, state: p.into() },
        }
    }

    /// 実行権を持って呼ぶ。
    pub fn sync_with(&self, _lock: &Lock, mode: SyncMode) -> SyncRun {
        // 途中で電源が切れても、記録を始められなくても、前の回の成功が残らないようにする。
        let path = self.env.paths.var(LAST_RUN);
        let mut last = LastRun { started_at: self.env.now(), succeeded: false };
        if let Err(p) = store::save(&path, &last) {
            let _ = store::remove(&path);
            return SyncRun { mode, state: p.into() };
        }
        let state = self.recorded(OperationKind::Sync, mode.is_trial(), || {
            let state = self.try_sync(&mode)?;
            last.succeeded = state.is_success();
            store::save(&self.env.paths.var(LAST_RUN), &last)?;
            Ok(state)
        });
        SyncRun { mode, state }
    }

    /// 直近の sync の回。記録が無いか読めなければ None。
    pub fn last_run(&self) -> Option<LastRun> {
        store::load(&self.env.paths.var(LAST_RUN)).ok().flatten()
    }

    /// 構成の変更の中の sync。ほかの sync か scrub が動いていれば始めない。`shown` は確認の画面で示した停止の理由。
    /// 強制のオプションを付ける sync は、ファイルの移動やパリティの作り直しだけを反映するので、件数を調べない。
    /// （始める前の sync で、件数を調べている。移したファイルの削除は、件数に数えない。）
    pub fn change_sync(
        &self,
        flags: &[&str],
        shown: &BTreeSet<String>,
        passed: Option<&ChangeSet>,
    ) -> RunState {
        match snapraid::attempt(&self.env) {
            Ok(Some(_lock)) => {
                self.recorded(OperationKind::Sync, false, || self.try_change_sync(flags, shown, passed))
            }
            Ok(None) => RunState::Held { reason: "sync か scrub が動いています".into(), next: "終わってから、もう一度実行してください。".into() },
            Err(p) => p.into(),
        }
    }

    fn try_change_sync(
        &self,
        flags: &[&str],
        shown: &BTreeSet<String>,
        passed: Option<&ChangeSet>,
    ) -> Outcome<RunState> {
        let hold = self.hold.load()?;
        let blocking: Vec<&HoldReason> = hold
            .reasons
            .iter()
            .filter(|r| !matches!(r, HoldReason::Changing { .. }) && !shown.contains(&r.describe()))
            .collect();
        if let Some(r) = blocking.first() {
            return Ok(RunState::Held { reason: r.describe(), next: r.next().to_string() });
        }
        let mut unchanged = false;
        if flags.is_empty() {
            let diff = snapraid::diff_for_sync(&self.env)?;
            unchanged = diff.unchanged;
            let found = diff.changes;
            let changes = ChangeSet::new(&found);
            match passed {
                Some(confirmed) => {
                    let extra = changes.missing_from(confirmed);
                    if !extra.is_empty() {
                        return Ok(RunState::Skipped(SyncSkip::NotConfirmed(extra)));
                    }
                }
                None => {
                    let count = |kind| found.iter().filter(|c| c.kind == kind).count() as u64;
                    let limit = self.limits.current()?;
                    if !limit.allows(count(ChangeKind::Removed), count(ChangeKind::Updated)) {
                        store::save(&self.skipped_path(), &SkippedChanges { id: random_hex(8), at: self.env.now(), changes: changes.clone() })?;
                        return Ok(RunState::Skipped(SyncSkip::TooMany {
                            removed: changes.paths(ChangeKind::Removed),
                            updated: changes.paths(ChangeKind::Updated),
                            limit,
                        }));
                    }
                }
            }
        }
        let report = snapraid::run_change(&self.env, flags, "sync")?;
        if !report.ok() {
            return Ok(report.failure("sync").into());
        }
        store::remove(&self.skipped_path())?;
        Ok(RunState::Succeeded { unchanged })
    }

    /// `full` なら全体を、そうでなければ 8% ずつ点検する。
    pub fn scrub(&self, full: bool) -> ScrubRun {
        let state = match snapraid::wait(&self.env) {
            Ok(_lock) => self.recorded(OperationKind::Scrub, false, || self.try_scrub(full)),
            Err(p) => p.into(),
        };
        ScrubRun { state }
    }

    /// 始める前に実行の ID を保存し、終わり方を 1 件記録する（INV-0308）。
    fn recorded(&self, kind: OperationKind, trial: bool, work: impl FnOnce() -> Outcome<RunState>) -> RunState {
        let target = if trial { "動作の試験" } else { "" };
        let begun = self.close_stale().and_then(|_| self.journal.begin(OWNER, kind, target, ""));
        let run: OpenRun = match begun {
            Ok(run) => run,
            Err(p) => return p.into(),
        };
        let state = work().unwrap_or_else(RunState::from);
        let mut reason = state.reason();
        if trial && !state.is_success() {
            reason = format!("動作の試験で、わざと起こしたか、試験の途中で起きたものです。{reason}");
        }
        let ending = Ending::because(reason).next(state.next()).files(state.files());
        if let Err(p) = self.journal.finish(OWNER, &run, state.outcome(), ending) {
            self.env.warn(format!("{} の終わりを記録できませんでした：{p}", kind.label()));
        }
        state
    }

    /// 前の実行が途中で終わっていたら、失敗として記録する。実行権を持って呼ぶ。
    fn close_stale(&self) -> Outcome<()> {
        for run in self.journal.open_runs(OWNER) {
            let why = Ending::because("途中で電源が切れたか、強制終了されました。").next("次の sync か scrub で、続きから処理します。");
            self.journal.finish(OWNER, &run, crate::journal::domain::operation_record::OperationOutcome::Failed, why)?;
        }
        Ok(())
    }

    /// 起動したとき。別のプロセスが動かしている最中なら、何もしない。
    pub fn recover(&self) -> Outcome<()> {
        match snapraid::attempt(&self.env)? {
            Some(_lock) => self.close_stale(),
            None => Ok(()),
        }
    }

    /// 停止の理由 → 5 台のマウント → 故障の兆候の順に点検する（INV-0303）。満たさなければ、その終わり方を返す。
    pub(super) fn check(&self) -> Outcome<Option<RunState>> {
        if !self.build.current()?.is_some_and(|b| b.is_configured()) {
            return Err(Problem::new("NAS の構築が済んでいません。", "画面の「構築」を最後まで進めてください。"));
        }
        self.limits.current()?;
        if let Some(state) = self.check_again()? {
            return Ok(Some(state));
        }
        self.health.check()?;
        self.held()
    }

    fn held(&self) -> Outcome<Option<RunState>> {
        let hold = self.hold.load()?;
        Ok(hold.is_held().then(|| RunState::Held { reason: hold.describe(), next: hold.next() }))
    }

    /// 実行の直前に、停止とマウントをもう一度確かめる。
    fn check_again(&self) -> Outcome<Option<RunState>> {
        if let Some(held) = self.held()? {
            return Ok(Some(held));
        }
        let states = self.pool.states()?;
        let mut missing: Vec<(DiskSlot, String)> =
            states.iter().filter(|(_, s)| !s.is_ready()).map(|(slot, s)| (*slot, s.describe().to_string())).collect();
        for slot in self.pool.slots() {
            if !states.iter().any(|(s, _)| *s == slot) {
                missing.push((slot, "対応表に無い".into()));
            }
        }
        if missing.is_empty() {
            return Ok(None);
        }
        // 欠けを見つけたことを provisioning に伝え、プールを読み取り専用にする。
        if let Err(p) = self.pool.inspect() {
            self.env.warn(format!("プールの点検に失敗しました：{p}"));
        }
        Ok(Some(RunState::Skipped(SyncSkip::Missing(missing))))
    }

    fn parity_slots(&self) -> Vec<crate::inventory::domain::disk_identity::DiskSlot> {
        self.pool.slots().into_iter().filter(|s| s.is_parity()).collect()
    }

    fn try_sync(&self, mode: &SyncMode) -> Outcome<RunState> {
        if let Some(state) = self.check()? {
            return Ok(state);
        }
        let mut compared = self.compare(mode)?;
        let unfinished = parity_state::is_unfinished(&self.env);
        if unfinished && compared.is_ok() {
            let rebuilt = parity_state::rebuild(&self.env, &self.parity_slots())?;
            // 作り直しには長い時間がかかる。その間に変わったかもしれないので、点検も件数の判定もやり直す。
            // HDD が外れて失敗したときに本当の理由を示すため、点検を先に行う。
            if let Some(state) = self.check()? {
                return Ok(state);
            }
            if !rebuilt.is_complete() {
                return Ok(rebuilt.failure("fix").into());
            }
            compared = self.compare(mode)?;
        }
        let unchanged = match compared {
            Ok(unchanged) => unchanged,
            Err(state) => return Ok(state),
        };
        let report = snapraid::run(&self.env, &snapraid::args(&["sync"]))?;
        if !report.ok() {
            return Ok(report.failure("sync").into());
        }
        if unfinished {
            let checked = parity_state::check(&self.env, &self.parity_slots())?;
            if !checked.ok() {
                let files: Vec<String> = checked.damaged().into_iter().map(|(disk, path)| format!("{disk}: {path}")).collect();
                if !files.is_empty() {
                    return Ok(RunState::Failed {
                        why: Problem::new(
                            format!("パリティを作り直しましたが、中身の壊れたファイルが {} 件あるので、守れていません。", files.len()),
                            "一覧のファイルを、正しい内容で置き直すか削除してから、もう一度 sync を実行してください。パリティも作り直しているので、snapraid では直せません。",
                        ),
                        files,
                    });
                }
                let p = checked.failure("check");
                return Ok(Problem::new(format!("パリティを作り直しましたが、検証が通りませんでした。{}", p.cause), p.next).into());
            }
            parity_state::mark_finished(&self.env)?;
        }
        store::remove(&self.skipped_path())?;
        Ok(RunState::Succeeded { unchanged })
    }

    /// 最後の sync と比べる。sync してよければ変更が無いかどうかを、だめなら終わり方を返す。
    fn compare(&self, mode: &SyncMode) -> Outcome<Result<bool, RunState>> {
        let found = snapraid::diff_for_sync(&self.env);
        // 比べている間に HDD が外れると、その HDD のファイルがすべて消えたように見える。件数より先に確かめる。
        if let Some(state) = self.check_again()? {
            return Ok(Err(state));
        }
        let snapraid::Diff { changes: found, unchanged } = found?;
        let changes = ChangeSet::new(&found);
        let count = |kind| found.iter().filter(|c| c.kind == kind).count() as u64;
        let (removed, updated) = (count(ChangeKind::Removed), count(ChangeKind::Updated));
        let over = |limit: ChangeLimit| {
            (!limit.allows(removed, updated)).then(|| SyncSkip::TooMany {
                removed: changes.paths(ChangeKind::Removed),
                updated: changes.paths(ChangeKind::Updated),
                limit,
            })
        };
        let skip = match mode {
            SyncMode::Nightly => over(self.limits.current()?),
            SyncMode::TrialLimit => over(ChangeLimit { max_removed: 0, max_updated: 0 }),
            SyncMode::Trial(folders) if changes.is_only_under(folders) => None,
            SyncMode::Trial(_) => over(self.limits.current()?),
            SyncMode::Passed(confirmed) => {
                let extra = changes.missing_from(confirmed);
                (!extra.is_empty()).then_some(SyncSkip::NotConfirmed(extra))
            }
        };
        if let Some(skip) = skip {
            if *mode != SyncMode::TrialLimit {
                store::save(&self.skipped_path(), &SkippedChanges { id: random_hex(8), at: self.env.now(), changes })?;
            }
            return Ok(Err(RunState::Skipped(skip)));
        }
        Ok(Ok(unchanged))
    }

    fn try_scrub(&self, full: bool) -> Outcome<RunState> {
        if let Some(state) = self.check()? {
            return Ok(state);
        }
        if let Some(state) = self.check_again()? {
            return Ok(state);
        }
        if parity_state::is_unfinished(&self.env) {
            return Err(Problem::new("パリティの再作成が済んでいないので、点検できません。", "次の sync で、パリティを作り直します。すぐに始めるなら、Pi の端末で sudo kuramori sync を実行してください。"));
        }
        let (percent, days) = (PERCENT.to_string(), OLDER_THAN_DAYS.to_string());
        let args: &[&str] = if full { &["-p", "full", "scrub"] } else { &["-p", &percent, "-o", &days, "scrub"] };
        let report = snapraid::run(&self.env, &snapraid::args(args))?;
        if report.ok() {
            return Ok(RunState::Succeeded { unchanged: false });
        }
        let files: Vec<String> = report.damaged().into_iter().map(|(disk, path)| format!("{disk}: {path}")).collect();
        if files.is_empty() {
            return Ok(report.failure("scrub").into());
        }
        Ok(RunState::Failed {
            why: Problem::new(
                format!("壊れたデータが見つかりました（ファイル {} 件）。ファイルは変更していません。", files.len()),
                "Pi の端末で sudo snapraid -e fix を実行すると、壊れた部分をパリティから直します。続けて sudo kuramori scrub を実行し、成功すれば直っています。直すまでは、このファイルを書き換えないでください。",
            ),
            files,
        })
    }
}
