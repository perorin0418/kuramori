//! NAS の構築。決まった順に進め、中断したら済んだ段階の次から続ける。

use super::pool::Pool;
use super::software::Software;
use super::service::{OWNER, disks_root};
use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex, text};
use crate::foundation::infrastructure::{mounts, store};
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_health::HealthStatus;
use crate::inventory::domain::disk_survey::DiskSurvey;
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::domain::shared::{DiskIdentity, DiskSlot};
use crate::provisioning::domain::storage_build::{BuildState, StorageBuild};
use crate::provisioning::domain::disk_initialization::DiskInitialization;
use crate::provisioning::domain::storage_layout::StorageLayout;
use crate::provisioning::domain::storage_pool::PoolState;
use crate::provisioning::infrastructure::{disks, fstab, snapraid_conf};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Build {
    env: Env,
    journal: Journal,
    inventory: Inventory,
    pool: Pool,
}

impl Build {
    pub fn new(env: Env) -> Self {
        Self { journal: Journal::new(env.clone()), inventory: Inventory::new(env.clone()), pool: Pool::new(env.clone()), env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("build.json")
    }

    pub fn current(&self) -> Outcome<Option<StorageBuild>> {
        store::load(&self.path())
    }

    fn save(&self, build: &StorageBuild) -> Outcome<()> {
        store::save(&self.path(), build)
    }

    /// 終わりを記録していない構築の実行。無ければ始める（再開は、新しい実行の ID になる）。
    fn ensure_run(&self, build: &StorageBuild) -> Outcome<()> {
        let (ended, open): (Vec<_>, Vec<_>) =
            self.journal.open_runs(OWNER).into_iter().filter(|r| r.kind == OperationKind::Build).partition(|r| r.ended.is_some());
        // 中断したことを記録できていない実行は、続きに使わない。
        for run in &ended {
            self.journal.finish_ended(OWNER, run)?;
        }
        if open.is_empty() {
            self.journal.begin(OWNER, OperationKind::Build, "NAS の構築", &build.id)?;
        }
        Ok(())
    }

    /// 構築中のもの。済んでいれば拒否する（INV-0204）。
    fn open(&self) -> Outcome<StorageBuild> {
        match self.current()? {
            Some(b) if b.is_configured() => Err(self.no_rebuild()),
            Some(b) => Ok(b),
            None => Ok(StorageBuild::new(random_hex(8))),
        }
    }

    pub fn no_rebuild(&self) -> Problem {
        let steps: Vec<String> = self.teardown_commands().iter().enumerate().map(|(i, c)| format!("({}) {c}", i + 1)).collect();
        Problem::new(
            "構築は済んでいます。画面からは作り直せません。",
            format!("作り直すときは、必要なファイルを別の場所へコピーしてから、Pi の端末で次の順に実行してください。{}", steps.join(" ")),
        )
    }

    /// 設定を削除して、構築の前の状態に戻す端末のコマンド。HDD の中のファイルは消さない。
    pub fn teardown_commands(&self) -> Vec<String> {
        let p = &self.env.paths;
        let disk = |s: &DiskSlot| text(&p.disk(&s.name()));
        let copies: Vec<String> = self
            .inventory
            .data_slots()
            .iter()
            .map(|s| format!("{}/{}", disk(s), crate::inventory::infrastructure::probe::REGISTER_COPY))
            .collect();
        let mut commands = vec![
            "sudo systemctl disable --now kuramori-sync.timer kuramori-scrub.timer".to_string(),
            "sudo systemctl stop kuramori".to_string(),
            format!("sudo umount {}", text(&p.pool())),
            format!("sudo rm -f {}", copies.join(" ")),
        ];
        commands.extend(self.inventory.slots().iter().map(|s| format!("sudo umount {}", disk(s))));
        commands.extend([
            format!("sudo sed -i '/^# kuramori-begin/,/^# kuramori-end/d' {}", text(&p.fstab())),
            format!("sudo mv {0} {0}.old", text(&p.snapraid_conf())),
            format!("sudo mv {0} {0}.old", text(&p.at("/var/lib/snapraid"))),
            format!("sudo mv {0} {0}.old", text(&p.at("/var/lib/kuramori"))),
            "sudo systemctl daemon-reload".to_string(),
            "sudo systemctl start kuramori".to_string(),
        ]);
        commands
    }

    /// OS を入れ直した Pi で、前の NAS の設定に戻す端末のコマンド。`survey` で見つかった HDD から作る。
    pub fn readopt_commands(&self, survey: &DiskSurvey) -> Vec<String> {
        use crate::inventory::domain::disk_survey::Mark;
        let source = survey.disks.iter().find(|d| d.mark == Some(Mark::OldNas) && d.has_register_copy);
        let Some(uuid) = source.and_then(|d| d.uuids.first()) else { return vec![] };
        let (at, register) = (text(&self.env.paths.run("old")), text(&self.env.paths.var("register.json")));
        vec![
            format!("sudo mkdir -p {at}"),
            format!("sudo mount -o ro UUID={uuid} {at}"),
            format!("sudo cp {at}/{} {register}", crate::inventory::infrastructure::probe::REGISTER_COPY),
            format!("sudo umount {at}"),
            "sudo systemctl restart kuramori".to_string(),
        ]
    }

    /// 古い対応表を、マウントされている HDD の新しいコピーに戻す端末のコマンド。戻す必要が無ければ空。
    pub fn update_register_commands(&self) -> Outcome<Vec<String>> {
        let Some(copy) = self.inventory.newer_copy()? else { return Ok(vec![]) };
        Ok(vec![
            format!("sudo cp {} {}", text(&copy), text(&self.env.paths.var("register.json"))),
            "sudo systemctl restart kuramori".to_string(),
        ])
    }

    /// 所有者にできる、一般のユーザーか。
    fn check_owner(&self, owner: &str) -> Outcome<()> {
        let bad = || {
            Problem::new(
                format!("「{owner}」は、所有者に指定できません。"),
                "Pi に存在する一般のユーザー（root 以外）の名前を入れてください。ユーザーの一覧は、端末の getent passwd で確認できます。",
            )
        };
        let plain = !owner.is_empty() && !owner.starts_with('-') && owner.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if !plain || owner.chars().all(|c| c.is_ascii_digit()) {
            return Err(bad());
        }
        let out = self.env.run(Cmd::new("getent", &["passwd", owner]))?;
        let uid: Option<u32> = out.stdout.split(':').nth(2).and_then(|u| u.parse().ok());
        if out.ok() && uid.is_some_and(|u| (1000..65000).contains(&u)) { Ok(()) } else { Err(bad()) }
    }

    fn registered(&self) -> Outcome<BTreeMap<DiskSlot, DiskIdentity>> {
        let register = self.inventory.register()?.unwrap_or_default();
        Ok(register.disks.into_iter().map(|(s, d)| (s, d.identity)).collect())
    }

    fn refuse_while_initializing(&self) -> Outcome<()> {
        let initializing: Option<DiskInitialization> = store::load(&self.env.paths.var("initialization.json"))?;
        match initializing.filter(DiskInitialization::is_open) {
            Some(i) => Err(Problem::new(
                format!("{} の初期化が終わっていないので、割り当てを変えられません。", i.slot),
                "終わるのを待つか、取り消してから変えてください。",
            )),
            None => Ok(()),
        }
    }

    /// 割り当てを決める。初期化が済んでいて故障していない割り当て名は、変えられない（INV-0219）。
    pub fn assign(&self, wanted: &BTreeMap<DiskSlot, DiskIdentity>) -> Outcome<()> {
        let mut build = self.open()?;
        self.refuse_while_initializing()?;
        let setup = Software::new(self.env.clone()).check()?;
        if !setup.is_ready() {
            let names: Vec<String> = setup.needed().iter().map(|i| i.name.clone()).collect();
            return Err(Problem::new(format!("必要なソフトが足りません（{}）。", names.join("、")), "先に、ソフトの導入を済ませてください。"));
        }
        let survey = self.inventory.last_survey().ok_or_else(|| Problem::new("HDD の調査がまだです。", "先に、HDD を調べてください。"))?;
        let registered = self.registered()?;
        for (slot, identity) in wanted {
            if registered.get(slot) == Some(identity) {
                continue;
            }
            if registered.contains_key(slot) {
                return Err(Problem::new(
                    format!("{slot} の初期化は済んでいるので、割り当てを変えられません。"),
                    "この HDD が故障したときは、画面の「この HDD は故障した」を選んでください。",
                ));
            }
            let disk = survey.find(identity).ok_or_else(|| {
                Problem::new("選んだ HDD が、調査の結果にありません。", "HDD を調べ直してから、選び直してください。")
            })?;
            // シリアルが重複する HDD も、割り当ての案には入れられる。初期化のときに、1 台だけの接続を求める。
            if let Some(why) = survey.refusal(disk).filter(|_| disk.mark.is_some() || survey.blocked.is_some()) {
                return Err(Problem::new(why, "別の HDD を選んでください。"));
            }
        }
        build.assign(wanted, &registered)?;
        self.ensure_run(&build)?;
        self.save(&build)
    }

    pub fn set_options(&self, owner: &str, minfree: i64) -> Outcome<()> {
        let mut build = self.open()?;
        self.check_owner(owner)?;
        build.set_minfree(minfree)?;
        build.owner = owner.to_string();
        self.save(&build)
    }

    /// 構築の途中で故障した HDD の登録だけを取り消す。ほかの HDD は、そのまま使う。
    pub fn drop_failed(&self, slot: DiskSlot) -> Outcome<()> {
        let _lock = self.pool.lock()?;
        let mut build = self.open()?;
        self.refuse_while_initializing()?;
        let register = self.inventory.register()?.unwrap_or_default();
        if !register.disks.contains_key(&slot) {
            return Err(Problem::new(format!("{slot} は、まだ登録されていません。"), "割り当てを選び直してください。"));
        }
        let gone = self.pool.states()?.iter().any(|(s, st)| *s == slot && !st.is_ready());
        let sign = self.inventory.health(&BTreeMap::new())?.get(&slot).is_some_and(|h| h.status == HealthStatus::Sign);
        if !gone && !sign {
            return Err(Problem::new(format!("{slot} は故障していないので、割り当てを変えられません。"), "このまま構築を続けてください。"));
        }
        let mut layout = self.pool.layout()?;
        let entry = layout.entries.remove(&slot).expect("登録されている割り当て名");
        // 先に fstab から消す。この後のどこで電源が切れても、故障した HDD を含むプールで起動しない。
        fstab::write(&self.env, &layout, None)?;
        let unmounted = disks::unmount_pool(&self.env, true);
        self.pool.notify();
        unmounted?;
        disks::unmount(&self.env, &entry.mount)?;
        build.replace_failed(slot);
        self.save(&build)?;
        self.inventory.unregister(slot).map(|_| ())
    }

    /// 1 台の登録が済んだ。5 台そろっていれば、次の段階に進める。
    pub fn note_registered(&self) -> Outcome<()> {
        let Some(mut build) = self.current()? else { return Ok(()) };
        if self.inventory.register()?.is_some_and(|r| r.has_initial_layout()) && build.state <= BuildState::Assigned {
            build.finish_initialization();
            self.save(&build)?;
        }
        Ok(())
    }

    fn require_all_registered(&self) -> Outcome<()> {
        let register = self.inventory.register()?.unwrap_or_default();
        let left: Vec<String> = DiskSlot::INITIAL.iter().filter(|s| !register.disks.contains_key(s)).map(|s| s.name()).collect();
        if left.is_empty() {
            return Ok(());
        }
        Err(Problem::new(format!("{} の初期化が残っています。", left.join("、")), "先に、残っている HDD を初期化してください。"))
    }

    pub fn mount_pool(&self) -> Outcome<()> {
        let mut build = self.open()?;
        self.require_all_registered()?;
        self.note_registered()?;
        if build.owner.is_empty() {
            return Err(Problem::new("プールの所有者が決まっていません。", "/srv/pool を使う Linux のユーザー名を入れてください。"));
        }
        let bad: Vec<String> = self
            .pool
            .states()?
            .into_iter()
            .filter(|(_, st)| !st.is_ready())
            .map(|(s, st)| format!("{s}（{}）", st.describe()))
            .collect();
        if !bad.is_empty() {
            return Err(Problem::new(format!("そろっていない HDD があります：{}", bad.join("、")), "HDD の接続を確認してください。"));
        }
        self.ensure_run(&build)?;
        // 1 台ずつ接続して初期化したときに書けなかったコピーを、5 台がそろったここで書く。
        self.inventory.rewrite_copies()?;
        disks::prepare_mountpoint(&self.env, &self.env.paths.pool())?;
        build.state = BuildState::Pooled;
        self.save(&build)?;
        self.pool.apply().inspect_err(|_| {
            build.state = BuildState::Initialized;
            if let Err(p) = self.save(&build).and_then(|_| self.drop_pool()) {
                self.env.warn(format!("プールの後始末が済んでいません：{p}"));
            }
        })
    }

    /// 作れなかったプールを切り離し、次の起動で OS がマウントしないように、fstab の行も消す。
    fn drop_pool(&self) -> Outcome<()> {
        let _lock = self.pool.lock()?;
        let removed = fstab::write(&self.env, &self.pool.layout()?, None);
        let unmounted = disks::unmount_pool(&self.env, true);
        self.pool.notify();
        unmounted?;
        store::remove(&self.env.paths.run("pool-mounted.json"))?;
        removed
    }

    /// SnapRAID の設定ファイルを作り、構築を終える。
    pub fn configure(&self) -> Outcome<()> {
        let mut build = self.open()?;
        self.require_all_registered()?;
        if !build.has_pool() {
            return Err(Problem::new("プールのマウントが残っています。", "先に、プールをマウントしてください。"));
        }
        self.ensure_run(&build)?;
        // マウントの途中で電源が切れて、OS がマウントしたときも、残す空きと所有者を必ず設定する。
        self.pool.apply()?;
        if self.pool.state()? != PoolState::ReadWrite {
            return Err(Problem::new(
                format!("/srv/pool に書き込めません。{}", self.pool.reasons()?.describe()),
                "5 台の HDD の接続を確認し、画面の「交換」に確認のボタンがあれば、戻ったことを確認してから、もう一度進めてください。",
            ));
        }
        disks::set_owner(&self.env, &self.pool.layout()?, &build.owner)?;
        for slot in self.inventory.data_slots() {
            disks::write_keep_file(&self.env, slot)?;
        }
        snapraid_conf::write(&self.env, &self.pool.layout()?)?;
        build.state = BuildState::Configured;
        self.save(&build)?;
        self.finish_run(OperationOutcome::Succeeded, Ending::default())
    }

    fn finish_run(&self, outcome: OperationOutcome, ending: Ending) -> Outcome<()> {
        for run in self.journal.open_runs(OWNER).into_iter().filter(|r| r.kind == OperationKind::Build) {
            self.journal.finish(OWNER, &run, outcome, ending.clone())?;
        }
        Ok(())
    }

    /// 起動したとき。中断を記録し、対応表だけがある Pi では、前の NAS の設定を作り直す。
    pub fn recover(&self) -> Outcome<()> {
        let current = self.current()?;
        // 新しい HDD を割り当てた後に、前の NAS の対応表を戻したとき。いまの割り当てではなく、対応表に合わせる。
        if let (Some(b), Some(r)) = (&current, self.inventory.register()?)
            && !b.is_configured()
            && r.has_initial_layout()
            && !b.owns(&r.disks.iter().map(|(s, d)| (*s, d.identity.clone())).collect())
        {
            self.finish_run(OperationOutcome::Interrupted, Ending::because("前の NAS の対応表が戻されたので、途中の構築をやめました。"))?;
            return self.readopt();
        }
        match current {
            Some(b) if b.is_configured() => self.finish_run(OperationOutcome::Succeeded, Ending::default()),
            Some(_) => self.finish_run(
                OperationOutcome::Interrupted,
                Ending::because("構築の途中で、サービスが再起動しました。").next("画面の「構築」で、続きから進めてください。"),
            ),
            None => self.readopt(),
        }
    }

    fn readopt(&self) -> Outcome<()> {
        let Some(register) = self.inventory.register()?.filter(|r| r.has_initial_layout()) else { return Ok(()) };
        let _lock = self.pool.lock()?;
        let layout = StorageLayout::from_register(&register, &disks_root(&self.env));
        for e in layout.entries.values() {
            disks::prepare_mountpoint(&self.env, std::path::Path::new(&e.mount))?;
        }
        fstab::write(&self.env, &layout, None)?;
        let mounted = mounts::list(&self.env)?;
        for e in layout.entries.values() {
            match mounts::at(&mounted, &e.mount) {
                Some(m) if m.uuid == e.uuid => continue,
                Some(_) => disks::unmount(&self.env, &e.mount)?,
                None => {}
            }
            let _ = disks::mount_disk(&self.env, e);
        }
        // 所有者は、前の NAS で設定した、HDD の最上位の所有者から分かる。
        let owner = self.inventory.data_slots().iter().find_map(|s| {
            let out = self.env.run(Cmd::new("stat", &["--format=%U", &layout.entries[s].mount])).ok()?;
            let name = out.stdout.trim().to_string();
            self.check_owner(&name).is_ok().then_some(name)
        });
        let Some(owner) = owner else {
            return Err(Problem::new(
                "前の NAS の設定を作り直せません。プールの所有者だったユーザーが、この Pi にありません。",
                "端末で、前と同じユーザー ID のユーザーを作ってから、sudo systemctl restart kuramori を実行してください。",
            ));
        };
        let mut build = StorageBuild::new(random_hex(8));
        build.assigned = register.disks.iter().map(|(s, d)| (*s, d.identity.clone())).collect();
        build.owner = owner;
        build.state = BuildState::Configured;
        disks::prepare_mountpoint(&self.env, &self.env.paths.pool())?;
        snapraid_conf::write(&self.env, &layout)?;
        let run = self.journal.begin(OWNER, OperationKind::Build, "NAS の構築", &build.id)?;
        self.save(&build)?;
        self.journal.finish(OWNER, &run, OperationOutcome::Succeeded, Ending::because("対応表から、前の NAS の設定を作り直しました。"))
    }
}
