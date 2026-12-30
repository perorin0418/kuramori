//! 1 台の HDD の初期化。データを失う操作なので、確認と照合をここにまとめる。

use super::build::Build;
use super::pool::Pool;
use super::service::{OWNER, disks_root};
use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_bytes, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_register::RegisteredDisk;
use crate::inventory::domain::disk_survey::SurveyedDisk;
use crate::journal::application::journal::{Ending, Journal, OpenRun};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::domain::disk_initialization::{DiskInitialization, InitializationState, Purpose};
use crate::provisioning::domain::shared::{ConfirmedOperation, DiskIdentity, DiskSlot};
use crate::provisioning::domain::storage_build::check_parity;
use crate::provisioning::domain::storage_layout::{LayoutEntry, StorageLayout};
use crate::provisioning::infrastructure::{disks, fstab};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Initialize {
    env: Env,
    journal: Journal,
    inventory: Inventory,
    confirmation: Confirmation,
    pool: Pool,
    build: Build,
}

impl Initialize {
    pub fn new(env: Env) -> Self {
        Self {
            journal: Journal::new(env.clone()),
            inventory: Inventory::new(env.clone()),
            confirmation: Confirmation::new(env.clone()),
            pool: Pool::new(env.clone()),
            build: Build::new(env.clone()),
            env,
        }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("initialization.json")
    }

    fn save(&self, i: &DiskInitialization) -> Outcome<()> {
        store::save(&self.path(), i)
    }

    /// いちばん新しい初期化。確認の期限が切れていれば、取り消しにする。
    pub fn current(&self) -> Outcome<Option<DiskInitialization>> {
        match store::load::<DiskInitialization>(&self.path())? {
            Some(i) if self.has_lost_confirmation(&i)? => {
                let _lock = self.lock()?;
                self.refreshed()
            }
            other => Ok(other),
        }
    }

    fn has_lost_confirmation(&self, i: &DiskInitialization) -> Outcome<bool> {
        let asked = matches!(i.state, InitializationState::Requested | InitializationState::Acknowledged) && !i.confirmation_id.is_empty();
        Ok(asked && !self.confirmation.is_waiting(&i.confirmation_id)?)
    }

    /// ロックを取ってから呼ぶ。
    fn refreshed(&self) -> Outcome<Option<DiskInitialization>> {
        let Some(mut i) = store::load::<DiskInitialization>(&self.path())? else { return Ok(None) };
        if self.has_lost_confirmation(&i)? {
            self.close(&mut i, InitializationState::Cancelled, &Problem::new("確認が取り消されたか、期限が切れました。", "初期化の依頼からやり直してください。"))?;
        }
        Ok(Some(i))
    }

    fn close(&self, i: &mut DiskInitialization, state: InitializationState, why: &Problem) -> Outcome<()> {
        i.state = state;
        i.reason = why.cause.clone();
        i.next = why.next.clone();
        self.save(i)?;
        self.record(i)
    }

    /// 終わった初期化を、状態のとおりに記録する。
    fn record(&self, i: &DiskInitialization) -> Outcome<()> {
        let outcome = match i.state {
            InitializationState::Mounted => OperationOutcome::Succeeded,
            InitializationState::Cancelled => OperationOutcome::Cancelled,
            _ => OperationOutcome::Failed,
        };
        let run = OpenRun {
            id: i.run_id.clone(),
            kind: OperationKind::Initialization,
            target: format!("{}：{}", i.slot, i.seen.identity.describe()),
            work_id: match &i.purpose {
                Purpose::Build => i.id.clone(),
                Purpose::Replacement(id) => id.clone(),
            },
            started_at: self.env.now(),
            ended: None,
        };
        self.journal.finish(OWNER, &run, outcome, Ending::because(i.reason.clone()).next(i.next.clone()))
    }

    /// 依頼は 1 つだけなので、依頼と確認を同時に受け付けない。
    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("initialization.lock"))
    }

    /// 初期化を依頼する。調べ直した結果から、確認の内容を作る。
    pub fn request(&self, slot: DiskSlot, disk_key: &str, purpose: Purpose) -> Outcome<DiskInitialization> {
        let _lock = self.lock()?;
        if let Some(open) = self.refreshed()?.filter(DiskInitialization::is_open) {
            let doing = if open.is_running() { "動いています" } else { "確認を待っています" };
            return Err(Problem::new(format!("{} の初期化が{doing}。", open.slot), "終わるのを待つか、取り消してから依頼してください。"));
        }
        let build = self.build.current()?;
        if purpose == Purpose::Build && build.as_ref().is_some_and(|b| b.is_configured()) {
            return Err(self.build.no_rebuild());
        }
        let survey = self.inventory.survey()?;
        let disk = survey.disks.iter().find(|d| d.identity.key() == disk_key).ok_or_else(|| {
            Problem::new(
                "選んだ HDD が、初期化できる HDD の中に見つかりません（OS のディスクは選べません）。",
                "HDD の接続を確認し、調べ直してから選んでください。",
            )
        })?;
        if let Some(why) = survey.refusal(disk) {
            return Err(Problem::new(why, "別の HDD を選ぶか、示された手順のとおりにしてから、調べ直してください。"));
        }
        if purpose == Purpose::Build {
            self.check_assigned(slot, &disk.identity)?;
        }
        let run = self.journal.begin(OWNER, OperationKind::Initialization, slot.name(), "")?;
        let mut i = DiskInitialization {
            id: random_hex(8),
            run_id: run.id,
            slot,
            purpose,
            seen: disk.clone(),
            state: InitializationState::Requested,
            confirmation_id: String::new(),
            uuid: String::new(),
            reason: String::new(),
            next: String::new(),
        };
        self.save(&i)?;
        if !i.needs_acknowledgement() {
            self.ask(&mut i)?;
        }
        Ok(i)
    }

    /// 構築での割り当てを確かめる。1 台だけを接続して調べ直したときは、ここで割り当て直す。
    fn check_assigned(&self, slot: DiskSlot, identity: &DiskIdentity) -> Outcome<()> {
        let assigned = self.build.current()?.and_then(|b| b.assigned.get(&slot).cloned());
        if assigned.as_ref() != Some(identity) {
            self.build.assign(&[(slot, identity.clone())].into())?;
        }
        Ok(())
    }

    /// 確認コードを作る。作れなければ、依頼を取り消す。
    fn ask(&self, i: &mut DiskInitialization) -> Outcome<()> {
        let operation = ConfirmedOperation { operation: GuardedOperation::Initialize, key: i.key(), display: i.display() };
        match self.confirmation.request(operation) {
            Ok(id) => {
                i.confirmation_id = id;
                self.save(i)
            }
            Err(p) => {
                self.close(i, InitializationState::Cancelled, &p)?;
                Err(p)
            }
        }
    }

    /// ロックを取ってから呼ぶ。
    fn open(&self, id: &str) -> Outcome<DiskInitialization> {
        self.refreshed()?.filter(|i| i.id == id && i.is_open()).ok_or_else(|| {
            Problem::new("この初期化の依頼は、もう使えません。", "画面を開き直して、依頼からやり直してください。")
        })
    }

    /// 人が「退避済みか不要」を選んだ。
    pub fn acknowledge(&self, id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut i = self.open(id)?;
        if i.state != InitializationState::Requested {
            return Ok(());
        }
        i.state = InitializationState::Acknowledged;
        self.save(&i)?;
        self.ask(&mut i)
    }

    /// 確認コードとシリアルを照合する。通ったら、続けて `run` を呼ぶ。
    pub fn confirm(&self, id: &str, code: &str, serial: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let mut i = self.open(id)?;
        if i.needs_acknowledgement() {
            return Err(Problem::new(
                "HDD の中身を確認していません。",
                "一覧を見て、「退避済みか不要」を選んでから、確認コードを入れてください。",
            ));
        }
        if i.is_running() {
            return Err(Problem::new(format!("{} の初期化が動いています。", i.slot), "終わるのを待ってください。"));
        }
        let result = self.confirmation.confirm(&i.confirmation_id, code, i.serial_matches(serial));
        if result.is_ok() {
            i.state = InitializationState::Confirmed;
            return self.save(&i);
        }
        self.refreshed()?;
        result
    }

    pub fn cancel(&self, id: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        let i = self.open(id)?;
        if i.is_running() {
            return Err(Problem::new("初期化が動いているので、取り消せません。", "終わるのを待ってください。"));
        }
        self.close_unused(i, &Problem::new("人が取り消しました。", ""))
    }

    /// 確認が済んだ後に、続けられない理由が見つかった。書き込まずに取り消す。
    pub fn abandon(&self, id: &str, why: &Problem) -> Outcome<()> {
        let _lock = self.lock()?;
        let i = self.open(id)?;
        if i.state == InitializationState::Formatting {
            return Err(Problem::new("初期化が動いているので、取り消せません。", "終わるのを待ってください。"));
        }
        self.close_unused(i, why)
    }

    fn close_unused(&self, mut i: DiskInitialization, why: &Problem) -> Outcome<()> {
        self.confirmation.cancel(&i.confirmation_id, &why.cause)?;
        self.close(&mut i, InitializationState::Cancelled, why)
    }

    /// 確認した 1 台を初期化する。失敗したら、設定を元に戻してから失敗を保存する。
    pub fn run(&self, id: &str) -> Outcome<()> {
        let mut i = {
            let _lock = self.lock()?;
            self.open(id)?
        };
        if i.state != InitializationState::Confirmed {
            return Err(Problem::new("確認コードでの確認が済んでいません。", "確認コードを入れてください。"));
        }
        let result = self.execute(&mut i);
        match result {
            Ok(()) => self.complete(&mut i),
            Err(p) => {
                self.roll_back(&i);
                self.close(&mut i, InitializationState::Failed, &p)?;
                Err(p)
            }
        }
    }

    fn execute(&self, i: &mut DiskInitialization) -> Outcome<()> {
        self.confirmation.consume(&i.confirmation_id, GuardedOperation::Initialize, &i.key())?;
        // 書き込む直前に調べ直し、人が見た 1 台と同じことを確かめる（INV-0210）。
        let survey = self.inventory.survey()?;
        let again = "HDD を調べ直し、初期化の依頼からやり直してください。";
        let disk = survey.find(&i.seen.identity).ok_or_else(|| Problem::new("確認した HDD が見つかりません。", again))?;
        if let Some(why) = survey.refusal(disk).or_else(|| i.changed(disk)) {
            return Err(Problem::new(format!("書き込まずに中止しました。{why}"), again));
        }
        let register = self.inventory.register()?.unwrap_or_default();
        let mut capacities: std::collections::BTreeMap<_, _> =
            register.disks.iter().map(|(s, d)| (*s, d.identity.capacity)).collect();
        capacities.insert(i.slot, disk.identity.capacity);
        check_parity(&capacities)?;

        i.uuid = new_uuid();
        i.state = InitializationState::Formatting;
        self.save(i)?;
        disks::format(&self.env, disk, i.slot, &i.uuid)?;

        // 点検と同時に、fstab とマウントを変えない。
        let _lock = self.pool.lock()?;
        // 初期化の間に対応表が変わっていることがあるので、読み直す。
        let mut layout = self.pool.layout()?;
        let entry = LayoutEntry { uuid: i.uuid.clone(), mount: format!("{}/{}", disks_root(&self.env), i.slot) };
        disks::unmount(&self.env, &entry.mount)?;
        disks::prepare_mountpoint(&self.env, Path::new(&entry.mount))?;
        layout.entries.insert(i.slot, entry.clone());
        fstab::write(&self.env, &layout, self.pool_row()?)?;
        disks::mount_disk(&self.env, &entry)?;
        let single = StorageLayout { entries: [(i.slot, entry)].into(), ..Default::default() };
        if !disks::states(&self.env, &single)?.iter().all(|(_, st)| st.is_ready()) {
            return Err(Problem::new("初期化した HDD をマウントできたことを確認できません。", again));
        }
        match &i.purpose {
            Purpose::Build => {
                disks::write_keep_file(&self.env, i.slot)?;
                self.inventory.add(i.slot, disk, &i.uuid)?;
            }
            Purpose::Replacement(work) => {
                self.inventory.replace(i.slot, disk, &i.uuid, work)?;
            }
        }
        Ok(())
    }

    /// 構成の変更の中の初期化。確認コードは変更の確認で済んでいるので、ここでは求めない。
    /// 対応表は書かず、登録する内容を返す。`layout` は、この HDD を加えた後の構成。
    pub(super) fn format_for_change(
        &self,
        slot: DiskSlot,
        seen: &SurveyedDisk,
        mut layout: StorageLayout,
    ) -> Outcome<(RegisteredDisk, StorageLayout)> {
        let survey = self.inventory.survey()?;
        let again = "HDD の接続を確認してから、構成の変更の依頼からやり直してください。";
        let disk = survey.find(&seen.identity).ok_or_else(|| Problem::new("確認した HDD が見つかりません。", again))?;
        if let Some(why) = survey.refusal_in_place(disk) {
            return Err(Problem::new(format!("書き込まずに中止しました。{why}"), again));
        }
        if disk.found != seen.found || disk.uuids != seen.uuids {
            return Err(Problem::new("HDD の内容が、確認した後に変わったので、書き込まずに中止しました。", again));
        }
        let uuid = new_uuid();
        disks::format(&self.env, disk, slot, &uuid)?;
        let _lock = self.pool.lock()?;
        let entry = LayoutEntry { uuid: uuid.clone(), mount: format!("{}/{slot}", disks_root(&self.env)) };
        disks::unmount(&self.env, &entry.mount)?;
        disks::prepare_mountpoint(&self.env, Path::new(&entry.mount))?;
        layout.entries.insert(slot, entry.clone());
        fstab::write(&self.env, &layout, self.pool_row()?)?;
        disks::mount_disk(&self.env, &entry)?;
        let single = StorageLayout { entries: [(slot, entry)].into(), ..Default::default() };
        if !disks::states(&self.env, &single)?.iter().all(|(_, st)| st.is_ready()) {
            return Err(Problem::new("初期化した HDD をマウントできたことを確認できません。", again));
        }
        disks::write_keep_file(&self.env, slot)?;
        Ok((self.inventory.registration(disk, &uuid)?, layout))
    }

    /// 構築が済んでいれば、プールの行も書く。初期化の間は、読み取り専用のままにする。
    fn pool_row(&self) -> Outcome<Option<fstab::PoolRow>> {
        let build = self.build.current()?.filter(|b| b.is_configured());
        Ok(build.map(|b| fstab::PoolRow { minfree: b.minfree, read_only: true }))
    }

    fn complete(&self, i: &mut DiskInitialization) -> Outcome<()> {
        if i.purpose == Purpose::Build {
            self.pool.replaced_before_built(i.slot)?;
            self.build.note_registered()?;
        }
        self.close(i, InitializationState::Mounted, &Problem::new("", ""))
    }

    /// fstab を対応表の内容に戻し、HDD を切り離す。HDD が外れていて切り離せなくても、失敗として終える。
    fn roll_back(&self, i: &DiskInitialization) {
        if i.state != InitializationState::Formatting {
            return;
        }
        let restore = || -> Outcome<()> {
            let _lock = self.pool.lock()?;
            fstab::write(&self.env, &self.pool.layout()?, self.pool_row()?)?;
            let mount = format!("{}/{}", disks_root(&self.env), i.slot);
            disks::unmount(&self.env, &mount)
        };
        if let Err(p) = restore() {
            self.env.warn(format!("初期化の後始末が済んでいません：{p}"));
        }
    }

    /// 起動したとき。実行中だったものを、対応表にあるかどうかで完了か失敗にする（INV-0222）。
    pub fn recover(&self) -> Outcome<()> {
        if let Some(mut i) = self.current()? {
            if i.is_running() {
                let register = self.inventory.register()?.unwrap_or_default();
                if !i.uuid.is_empty() && register.disks.get(&i.slot).is_some_and(|d| d.uuid == i.uuid) {
                    self.complete(&mut i)?;
                } else {
                    self.roll_back(&i);
                    let why = Problem::new("初期化の途中で、電源が切れたかサービスが終わりました。", "初期化の依頼からやり直してください。");
                    self.close(&mut i, InitializationState::Failed, &why)?;
                }
            }
            // 終わりを保存した直後に電源が切れていれば、記録が残っていない。
            if !i.is_open() && self.journal.open_runs(OWNER).iter().any(|r| r.id == i.run_id) {
                self.record(&i)?;
            }
            let open = i.is_open().then_some(i.run_id);
            self.close_strays(open)?;
        } else {
            self.close_strays(None)?;
        }
        Ok(())
    }

    /// 依頼のファイルを保存する前に終わったものを、取り消しとして記録する。
    fn close_strays(&self, open: Option<String>) -> Outcome<()> {
        for run in self.journal.open_runs(OWNER) {
            if run.kind == OperationKind::Initialization && Some(&run.id) != open.as_ref() {
                self.journal.finish(OWNER, &run, OperationOutcome::Cancelled, Ending::because("途中で電源が切れたか、サービスが終わりました。"))?;
            }
        }
        Ok(())
    }
}

/// 新しいファイルシステムの UUID（バージョン 4）。初期化の前に決めて保存し、途中で電源が切れても見分けられるようにする。
fn new_uuid() -> String {
    let mut b = random_bytes(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}
