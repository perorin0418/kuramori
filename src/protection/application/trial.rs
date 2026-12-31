//! 動作の試験。

use super::health::Health;
use super::hold::Hold;
use super::runner::Runner;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex, text};
use crate::foundation::infrastructure::store;
use crate::journal::application::journal::{Ending, Journal, OpenRun};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::application::build::Build;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::storage_pool::PoolState;
use crate::protection::domain::protection_setup::{ProtectionSetup, SetupState, TrialFile, TrialItem};
use crate::protection::domain::sync_run::{RunState, SyncMode, SyncSkip};
use crate::protection::infrastructure::system;
use std::path::PathBuf;

const OWNER: &str = "trial";
const FILES_PER_ROUND: usize = 100;
const MAX_ROUNDS: usize = 4;
const FILE_BYTES: usize = 1 << 20;
const RETRY: &str = "原因を直してから、「動作の試験を始める」をもう一度押してください。";

#[derive(Clone)]
pub struct Trial {
    env: Env,
    journal: Journal,
    runner: Runner,
    pool: Pool,
    build: Build,
    file_bytes: usize,
}

impl Trial {
    pub fn new(env: Env) -> Self {
        Self {
            journal: Journal::new(env.clone()),
            runner: Runner::new(env.clone()),
            pool: Pool::new(env.clone()),
            build: Build::new(env.clone()),
            file_bytes: FILE_BYTES,
            env,
        }
    }

    /// 試験用のファイルの大きさを変える。分散のほかの項目を、短い時間で試すときに使う。
    pub fn with_file_bytes(mut self, bytes: usize) -> Self {
        self.file_bytes = bytes;
        self
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("trial.json")
    }

    pub fn current(&self) -> Outcome<ProtectionSetup> {
        let setup = store::load(&self.path()).map_err(|p| {
            Problem::new(p.cause, format!("{} その後、動作の試験を最初からやり直してください。合格するまで、毎晩の sync は動きません。", p.next))
        })?;
        Ok(setup.unwrap_or_default())
    }

    fn save(&self, setup: &ProtectionSetup) -> Outcome<()> {
        store::save(&self.path(), setup)
    }

    pub fn next_runs(&self) -> Outcome<Vec<(String, crate::foundation::domain::timestamp::Timestamp)>> {
        system::next_runs(&self.env)
    }

    /// 試験を始める。続けて `run` を呼ぶ。
    pub fn start(&self) -> Outcome<()> {
        if !self.build.current()?.is_some_and(|b| b.is_configured()) {
            return Err(Problem::new("NAS の構築が済んでいません。", "画面の「構築」を最後まで進めてください。"));
        }
        let mut setup = self.current()?;
        match setup.state {
            SetupState::Enabled => return Err(Problem::new("動作の試験は、もう合格しています。", "タイマーは有効です。")),
            SetupState::Testing | SetupState::AwaitingReboot => {
                return Err(Problem::new("動作の試験が、もう動いています。", "終わるのを待ってください。"));
            }
            SetupState::Untested => {}
        }
        // 兆候を数え始める起点を保存する。既にある兆候は、人が確認するまで停止の理由になる（INV-0316）。
        Health::new(self.env.clone()).check()?;
        let hold = Hold::new(self.env.clone()).load()?;
        if hold.is_held() {
            return Err(Problem::new(format!("sync が停止しています。{}。", hold.describe()), hold.next()));
        }
        if self.pool.state()? != PoolState::ReadWrite {
            return Err(Problem::new("/srv/pool に書き込めません。", "画面の「状態」で、読み取り専用になっている理由を確認してください。"));
        }
        let denied = system::selinux_denials(&self.env)?;
        // trial.json を失った後のやり直しでは、前に有効にしたタイマーが残っている。試験の間は動かさない（INV-0301）。
        system::disable_timers(&self.env)?;
        let run = self.journal.begin(OWNER, OperationKind::Trial, "", "")?;
        setup.start(self.env.now(), run.id, format!("kuramori-trial-{}", random_hex(4)), denied);
        self.save(&setup)
    }

    /// 人の操作を待つところか、終わるところまで進める。
    pub fn run(&self) -> Outcome<()> {
        loop {
            let mut setup = self.current()?;
            if setup.state != SetupState::Testing || setup.restoring.is_some() {
                return Ok(());
            }
            let Some(item) = setup.next_item() else { return self.finish(setup) };
            let result = match item {
                TrialItem::Spread => self.spread(&setup),
                TrialItem::Sync => self.sync_twice(&setup),
                TrialItem::Restore => return self.ask_restore(setup),
                TrialItem::Limit => self.limit(&setup),
                TrialItem::Unmount => self.unmount(),
                TrialItem::Reboot => {
                    setup.await_reboot(system::boot_id(&self.env));
                    return self.save(&setup);
                }
                TrialItem::Selinux => self.selinux(&setup),
            };
            match result {
                Ok(()) => {
                    setup.pass(item);
                    self.save(&setup)?;
                }
                Err(p) => return self.fail(setup, Some(item), p),
            }
        }
    }

    fn folder(setup: &ProtectionSetup) -> &str {
        setup.folders.last().map(String::as_str).unwrap_or_default()
    }

    fn file(setup: &ProtectionSetup, n: usize) -> String {
        format!("{}/file{n:03}.bin", Self::folder(setup))
    }

    fn spread(&self, setup: &ProtectionSetup) -> Outcome<()> {
        let minfree = self.build.current()?.map(|b| b.minfree).unwrap_or_default();
        let folder = Self::folder(setup);
        let mut empty = vec![];
        for round in 0..MAX_ROUNDS {
            for n in round * FILES_PER_ROUND..(round + 1) * FILES_PER_ROUND {
                system::write_random(&self.env.paths.pool().join(Self::file(setup, n)), self.file_bytes)?;
            }
            empty.clear();
            for slot in self.pool.data_slots() {
                let disk = self.env.paths.disk(&slot.name());
                let open = system::free_bytes(&self.env, &text(&disk))? > minfree;
                let files = std::fs::read_dir(disk.join(folder)).map(|d| d.count()).unwrap_or(0);
                if open && files == 0 {
                    empty.push(slot.name());
                }
            }
            let seen = std::fs::read_dir(self.env.paths.pool().join(folder)).map(|d| d.count()).unwrap_or(0);
            if seen != (round + 1) * FILES_PER_ROUND {
                return Err(Problem::new(
                    format!("作ったファイル {} 個のうち、/srv/pool の 1 つのフォルダに見えるのは {seen} 個です。", (round + 1) * FILES_PER_ROUND),
                    RETRY,
                ));
            }
            if empty.is_empty() {
                return Ok(());
            }
        }
        Err(Problem::new(
            format!("ファイルを {} 個作っても、{} に 1 個も入りませんでした。", MAX_ROUNDS * FILES_PER_ROUND, empty.join("、")),
            "空きの割合が小さい HDD には、偶然入らないことがあります。もう一度試験してください。続けて入らなければ、残す空きの設定を確認してください。",
        ))
    }

    fn sync_twice(&self, setup: &ProtectionSetup) -> Outcome<()> {
        let mode = SyncMode::Trial(setup.folders.clone());
        self.must_succeed(&self.runner.sync(mode.clone()).state)?;
        match self.runner.sync(mode).state {
            RunState::Succeeded { unchanged: true } => Ok(()),
            RunState::Succeeded { .. } => {
                Err(Problem::new("続けて 2 回目の sync をしたのに、変更がありました。", "試験の間は /srv/pool に書き込まずに、もう一度試験してください。"))
            }
            other => self.must_succeed(&other),
        }
    }

    fn must_succeed(&self, state: &RunState) -> Outcome<()> {
        if state.is_success() {
            return Ok(());
        }
        Err(Problem::new(format!("sync が{}で終わりました。{}", state.outcome().label(), state.reason()), state.next()))
    }

    /// 1 個を削除し、復元を recovery に任せる。
    fn ask_restore(&self, mut setup: ProtectionSetup) -> Outcome<()> {
        let path = Self::file(&setup, 0);
        let at = self.env.paths.pool().join(&path);
        let deleted = system::hash_file(&at).filter(|_| std::fs::remove_file(&at).is_ok());
        let Some(hash) = deleted else {
            return self.fail(setup, Some(TrialItem::Restore), Problem::new("試験用のファイルを削除できません。", RETRY));
        };
        setup.restoring = Some(TrialFile { path, hash });
        self.save(&setup)
    }

    /// recovery から、復元の結果を受け取る。続けて `run` を呼ぶ。
    pub fn finish_restore(&self, result: Outcome<()>) -> Outcome<()> {
        let mut setup = self.current()?;
        let Some(file) = setup.restoring.take().filter(|_| setup.state == SetupState::Testing) else { return Ok(()) };
        let checked = result.and_then(|_| {
            if system::hash_file(&self.env.paths.pool().join(&file.path)).as_ref() == Some(&file.hash) {
                return Ok(());
            }
            Err(Problem::new("復元したファイルのハッシュ値が、削除する前と違います。", RETRY))
        });
        match checked {
            Ok(()) => {
                setup.pass(TrialItem::Restore);
                self.save(&setup)
            }
            Err(p) => self.fail(setup, Some(TrialItem::Restore), p),
        }
    }

    fn limit(&self, setup: &ProtectionSetup) -> Outcome<()> {
        let at = self.env.paths.pool().join(Self::file(setup, 1));
        std::fs::remove_file(&at).map_err(|e| Problem::new(format!("試験用のファイルを削除できません: {e}"), RETRY))?;
        match self.runner.sync(SyncMode::TrialLimit).state {
            RunState::Skipped(SyncSkip::TooMany { .. }) => Ok(()),
            other => Err(Problem::new(
                format!("件数の上限を超えたのに、sync が見送りになりませんでした（{}）。{}", other.outcome().label(), other.reason()),
                RETRY,
            )),
        }
    }

    fn unmount(&self) -> Outcome<()> {
        let first = *self.pool.data_slots().first().ok_or_else(|| Problem::new("データ用の HDD が登録されていません。", RETRY))?;
        let tried = self.pool.unmount_for_trial(first).map(|_| self.runner.sync(SyncMode::Trial(vec![])).state);
        // どんな結果でも、必ず元に戻す。
        let back = self.pool.remount_after_trial();
        let state = tried?;
        back?;
        if !self.pool.states()?.iter().all(|(_, s)| s.is_ready()) || self.pool.state()? != PoolState::ReadWrite {
            return Err(Problem::new("試験でアンマウントした HDD を、元に戻せませんでした。", "画面の「交換」で、HDD の状態を確認してください。"));
        }
        match state {
            RunState::Skipped(SyncSkip::Missing(_)) => Ok(()),
            other => Err(Problem::new(
                format!("{first} をアンマウントしたのに、sync が見送りになりませんでした（{}）。{}", other.outcome().label(), other.reason()),
                RETRY,
            )),
        }
    }

    /// 人が再起動を了承した。
    pub fn approve_reboot(&self) -> Outcome<()> {
        let mut setup = self.current()?;
        if setup.state != SetupState::AwaitingReboot {
            return Err(Problem::new("再起動を待っている試験はありません。", "画面を開き直してください。"));
        }
        setup.approved_boot = Some(system::boot_id(&self.env));
        self.save(&setup)?;
        system::reboot(&self.env)
    }

    fn after_reboot(&self) -> Outcome<()> {
        let bad: Vec<String> =
            self.pool.states()?.iter().filter(|(_, s)| !s.is_ready()).map(|(slot, s)| format!("{slot}（{}）", s.describe())).collect();
        if !bad.is_empty() {
            return Err(Problem::new(format!("再起動の後に、自動でマウントされない HDD があります：{}。", bad.join("、")), "画面の「交換」で、HDD の状態を確認してください。"));
        }
        if self.pool.state()? != PoolState::ReadWrite {
            return Err(Problem::new("再起動の後に、/srv/pool が書き込みできる状態でマウントされていません。", RETRY));
        }
        Ok(())
    }

    fn selinux(&self, setup: &ProtectionSetup) -> Outcome<()> {
        let mut denied = system::selinux_denials(&self.env)?;
        denied.retain(|d| !setup.known_denials.contains(d));
        if denied.is_empty() {
            return Ok(());
        }
        Err(Problem::new(
            format!("SELinux の拒否が {} 件あります。\n{}", denied.len(), denied.iter().take(10).cloned().collect::<Vec<_>>().join("\n")),
            "SELinux は無効にしないでください。上の内容を控えて、kuramori の配布元に報告してください。",
        ))
    }

    fn remove_folders(&self, setup: &mut ProtectionSetup) -> Outcome<()> {
        setup.folders.iter().try_for_each(|f| system::remove_folder(&self.env, f))
    }

    /// 後始末をしてから、タイマーを有効にする。
    fn finish(&self, mut setup: ProtectionSetup) -> Outcome<()> {
        let done = self
            .remove_folders(&mut setup)
            .and_then(|_| self.must_succeed(&self.runner.sync(SyncMode::Trial(setup.folders.clone())).state))
            .map_err(|p| Problem::new(format!("試験の後始末ができませんでした。{}", p.cause), p.next))
            .and_then(|_| {
                let mut enabled = setup.clone();
                if !enabled.enable() {
                    return Err(Problem::new("合格していない項目があります。", RETRY));
                }
                system::enable_timers(&self.env)?;
                self.save(&enabled)
            });
        match done {
            Ok(()) => {
                self.record(&setup, OperationOutcome::Succeeded, Ending::because("7 項目とも合格しました。sync と scrub のタイマーを有効にしました。"))
            }
            Err(p) => self.fail(setup, None, p),
        }
    }

    fn record(&self, setup: &ProtectionSetup, outcome: OperationOutcome, ending: Ending) -> Outcome<()> {
        let run = OpenRun {
            id: setup.run_id.clone(),
            kind: OperationKind::Trial,
            target: String::new(),
            work_id: String::new(),
            started_at: self.env.now(),
            ended: None,
        };
        self.journal.finish(OWNER, &run, outcome, ending)
    }

    fn fail(&self, mut setup: ProtectionSetup, item: Option<TrialItem>, why: Problem) -> Outcome<()> {
        // 消し切れなかったフォルダは名前を残し、次の試験の後始末で消す。
        if let Err(p) = self.remove_folders(&mut setup) {
            self.env.warn(format!("試験の後始末が済んでいません：{p}"));
        }
        // 有効にする途中で失敗したか、電源が切れたときも、不合格のままタイマーを動かさない（INV-0301）。
        let why = match system::disable_timers(&self.env) {
            Ok(()) => why,
            Err(p) => Problem::new(
                format!("{}\nsync と scrub のタイマーを無効にできませんでした：{}", why.cause, p.cause),
                format!("端末で sudo systemctl disable --now {} を実行してください。\n{}", system::TIMERS.join(" "), why.next),
            ),
        };
        setup.fail(item, why.cause.clone(), why.next.clone());
        self.save(&setup)?;
        let label = item.map(|i| format!("「{}」が不合格でした。", i.label())).unwrap_or_default();
        self.record(&setup, OperationOutcome::Failed, Ending::because(format!("{label}{}", why.cause)).next(why.next))
    }

    /// 起動したとき。OS がマウントした状態を見るので、プールの点検より先に呼ぶ。続けて `run` を呼ぶ。
    pub fn recover(&self) -> Outcome<()> {
        // 元に戻せなくても、試験は必ず不合格で終える。
        let back = if self.pool.is_watch_suspended() { self.pool.remount_after_trial() } else { Ok(()) };
        self.close_interrupted()?;
        back
    }

    fn close_interrupted(&self) -> Outcome<()> {
        let mut setup = self.current()?;
        match setup.state {
            SetupState::Testing => {
                let why = Problem::new("試験の途中で、電源が切れたかサービスが終わりました。", "「動作の試験を始める」を押して、最初からやり直してください。");
                let item = setup.next_item();
                self.fail(setup, item, why)
            }
            SetupState::AwaitingReboot if system::boot_id(&self.env) != setup.waiting_boot => {
                let approved = setup.approved_boot.as_ref() == Some(&setup.waiting_boot);
                let result = if approved {
                    self.after_reboot()
                } else {
                    Err(Problem::new("了承していない再起動か電源断で、試験が中断しました。", RETRY))
                };
                match result {
                    Ok(()) => {
                        setup.resume();
                        self.save(&setup)
                    }
                    Err(p) => self.fail(setup, Some(TrialItem::Reboot), p),
                }
            }
            _ => Ok(()),
        }
    }
}
