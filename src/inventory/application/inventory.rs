//! HDD を調べ、割り当て案と対応表を扱う。

use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex, text};
use crate::foundation::infrastructure::store::Lock;
use crate::foundation::infrastructure::{mounts, store};
use crate::inventory::domain::disk_health::{DiskHealth, SignKind};
use crate::inventory::domain::disk_identity::{DiskCapacity, DiskIdentity, DiskSlot};
use crate::inventory::domain::disk_register::{DiskRegister, FormerPort, RegisteredDisk};
use crate::inventory::domain::disk_survey::{DiskSurvey, Found, Mark, SurveyedDisk};
use crate::inventory::infrastructure::device_names::DeviceNames;
use crate::inventory::infrastructure::probe::{self, Block, Since};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Inventory {
    env: Env,
}

const OUTDATED: &str = "Pi の対応表が、HDD にあるコピーより古いものです（microSD をバックアップに戻したときなど）。「状態」のページに示す手順で、対応表を戻してください。";

/// 登録のたびに書く、対応表のコピーの結果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CopyReport {
    pub failed: Vec<DiskSlot>,
}

impl Inventory {
    pub fn new(env: Env) -> Self {
        Self { env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("register.json")
    }

    /// 対応表。無ければ None、壊れていれば Err。
    /// 登録してある割り当て名。対応表がまだ無ければ、最初の構築の 5 台。
    pub fn slots(&self) -> Vec<DiskSlot> {
        match self.register() {
            Ok(Some(r)) => r.slots(),
            _ => DiskSlot::INITIAL.to_vec(),
        }
    }

    pub fn data_slots(&self) -> Vec<DiskSlot> {
        self.slots().into_iter().filter(DiskSlot::is_data).collect()
    }

    pub fn register(&self) -> Outcome<Option<DiskRegister>> {
        store::load(&self.path())
    }

    /// 最後の調査の結果。
    pub fn last_survey(&self) -> Option<DiskSurvey> {
        store::load(&self.env.paths.var("survey.json")).ok().flatten()
    }

    /// 接続されている HDD を調べる。HDD には何も書き込まない。
    pub fn survey(&self) -> Outcome<DiskSurvey> {
        let env = &self.env;
        // 中を見るためのマウント先は 1 つなので、2 つの調査を同時に行わない。
        let _lock = Lock::wait(&env.paths.run("survey.lock"))?;
        let blocks = probe::blocks(env)?;
        let boot = probe::boot_id(env);
        DeviceNames::note(env, &boot, &blocks)?;
        // 読めないときに「兆候なし」と示さないよう、調査を失敗にする。
        let log = probe::kernel_log(env, &Since::ThisBoot)?;
        let register = self.register();
        let os_known = blocks.iter().any(|b| b.all_mounts().iter().any(|m| m == "/"));
        let candidates: Vec<&Block> = blocks.iter().filter(|b| !b.holds_os()).collect();

        let mut copies: Vec<DiskRegister> = Vec::new();
        let mut disks: Vec<(SurveyedDisk, RegisterCopy)> = Vec::new();
        for b in &candidates {
            let port = probe::port(env, &b.name);
            let (found, copy) = self.look(b);
            if let RegisterCopy::Read(c) = &copy {
                copies.push(c.clone());
            }
            let smart = probe::smart(env, &b.path);
            let smart_unknown = smart.is_err();
            let smart = smart.ok().flatten();
            let events = probe::events_for(&log, &port, |_, name| name == b.name);
            disks.push((
                SurveyedDisk {
                    identity: DiskIdentity {
                        model: b.model.clone(),
                        serial: b.serial.clone(),
                        capacity: DiskCapacity(b.size),
                        by_id: probe::by_id(env, &b.name),
                        port: port.clone(),
                    },
                    device: b.path.clone(),
                    speed_mbps: probe::speed(env, &port),
                    found,
                    mounted_at: b.all_mounts(),
                    uuids: b.filesystems().iter().map(|f| f.uuid.clone()).filter(|u| !u.is_empty()).collect(),
                    health: DiskHealth::judge(smart.as_ref(), events, env.now(), &boot),
                    serial_clash: b.serial.is_empty() || candidates.iter().filter(|o| o.serial == b.serial).count() > 1,
                    mark: None,
                    has_register_copy: false,
                    smart_unknown,
                },
                copy,
            ));
        }

        let current = register.as_ref().ok().and_then(|r| r.as_ref());
        // microSD を古いバックアップに戻すと、対応表よりコピーが新しくなる。そのコピーにある HDD は、いまも使っている。
        let old: Vec<&DiskRegister> = copies.iter().filter(|c| current.is_none_or(|r| !r.shares_uuid(c) || c.is_newer_than(r))).collect();
        for (disk, copy) in &mut disks {
            disk.mark = mark(disk, copy, current, &old);
            disk.has_register_copy = matches!(copy, RegisterCopy::Read(c) if !copies.iter().any(|o| o.is_newer_than(c)));
        }
        let mut disks: Vec<SurveyedDisk> = disks.into_iter().map(|(d, _)| d).collect();
        // 登録済みの HDD とシリアルが同じものが接続されていなくても、取り違えのおそれは残る。
        if let Some(r) = current {
            for d in &mut disks {
                let same = |x: &RegisteredDisk| x.identity.serial == d.identity.serial && !d.uuids.contains(&x.uuid);
                d.serial_clash |= r.disks.values().any(same);
            }
        }
        let blocked = match (&register, os_known) {
            (Err(p), _) => Some(p.to_string()),
            _ if current.is_some_and(|r| copies.iter().any(|c| c.is_newer_than(r))) => Some(OUTDATED.to_string()),
            (_, false) => Some("どのディスクに OS が入っているかを判定できないので、初期化の対象を選べません。".to_string()),
            _ => None,
        };
        let survey = DiskSurvey { id: random_hex(8), at: env.now(), disks, blocked };
        store::save(&env.paths.var("survey.json"), &survey)?;
        Ok(survey)
    }

    fn look(&self, b: &Block) -> (Found, RegisterCopy) {
        let env = &self.env;
        let filesystems = b.filesystems();
        let signature = probe::has_signature(env, &b.path);
        let any = !b.parts.is_empty() || !filesystems.is_empty() || signature != Some(false);
        let mut found = Found {
            any,
            readable: !any || !filesystems.is_empty() && !b.has_unknown_part(),
            folders: vec![],
            used_bytes: 0,
            filesystems: filesystems.iter().map(|f| f.fstype.clone()).collect(),
        };
        if b.has_unknown_part() {
            found.filesystems.push("種類の分からない区画".into());
        }
        let mut copy = RegisterCopy::None;
        for part in filesystems {
            match probe::look_inside(env, part) {
                Some(c) => {
                    found.folders.extend(c.folders);
                    found.used_bytes += c.used_bytes;
                    if let (Some(text), false) = (c.register_copy, matches!(copy, RegisterCopy::Read(_))) {
                        copy = serde_json::from_str(&text).map_or(RegisterCopy::Broken, RegisterCopy::Read);
                    }
                }
                None => found.readable = false,
            }
        }
        (found, copy)
    }

    /// 健康状態を、いま調べ直す。`after` は割り当て名ごとの起点（ログの位置）。接続されていない HDD は返さない。
    pub fn health(&self, after: &BTreeMap<DiskSlot, String>) -> Outcome<BTreeMap<DiskSlot, DiskHealth>> {
        let env = &self.env;
        let register = self.register()?.unwrap_or_default();
        let blocks = probe::blocks(env)?;
        let boot = probe::boot_id(env);
        let names = DeviceNames::note(env, &boot, &blocks)?;
        let mut logs: BTreeMap<String, Vec<probe::KernelLine>> = BTreeMap::new();
        let mut result = BTreeMap::new();
        for (slot, disk) in &register.disks {
            let position = after.get(slot).unwrap_or(&disk.log_position).clone();
            if !logs.contains_key(&position) {
                let since = if position.is_empty() { Since::All } else { Since::After(position.clone()) };
                logs.insert(position.clone(), probe::kernel_log(env, &since)?);
            }
            let here = blocks.iter().find(|b| b.filesystems().iter().any(|f| f.uuid == disk.uuid));
            let port = here.map(|b| probe::port(env, &b.name)).filter(|p| !p.is_empty()).unwrap_or(disk.identity.port.clone());
            let mut events = probe::events_for(&logs[&position], &port, |boot, name| names.may_be(boot, name, disk));
            if port != disk.identity.port {
                let before = probe::events_for(&logs[&position], &disk.identity.port, |_, _| false);
                events.extend(before.into_iter().filter(|e| e.kind == SignKind::UsbDisconnect));
            }
            for f in &disk.former_ports {
                // ログの順に並んでいるので、登録し直したところまでを見る。
                let lines = &logs[&position];
                let Some(end) = lines.iter().position(|l| l.position == f.until) else { continue };
                let known: Vec<String> = events.iter().map(|e| e.position.clone()).collect();
                let before = probe::events_for(&lines[..=end], &f.port, |_, _| false);
                events.extend(before.into_iter().filter(|e| e.kind == SignKind::UsbDisconnect && !known.contains(&e.position)));
            }
            let smart = match here {
                Some(b) => probe::smart(env, &b.path)?,
                None => None,
            };
            result.insert(*slot, DiskHealth::judge(smart.as_ref(), events, env.now(), &boot));
        }
        Ok(result)
    }

    /// いまの、ログの最後の位置。
    pub fn log_position(&self) -> Outcome<String> {
        probe::last_position(&self.env)
    }

    fn entry(&self, disk: &SurveyedDisk, uuid: &str) -> Outcome<RegisteredDisk> {
        Ok(RegisteredDisk {
            identity: disk.identity.clone(),
            uuid: uuid.to_lowercase(),
            registered_at: self.env.now(),
            log_position: probe::last_position(&self.env)?,
            // 調べられなかっただけなら、読めるはずの HDD とする。後で読めなければ、停止して知らせる。
            smart_readable: disk.health.smart_readable || disk.smart_unknown,
            former_ports: vec![],
        })
    }

    pub fn add(&self, slot: DiskSlot, disk: &SurveyedDisk, uuid: &str) -> Outcome<CopyReport> {
        let mut register = self.register()?.unwrap_or_default();
        register.register(slot, self.entry(disk, uuid)?)?;
        self.save(&register)
    }

    pub fn replace(&self, slot: DiskSlot, disk: &SurveyedDisk, uuid: &str, replacement_id: &str) -> Outcome<CopyReport> {
        let mut register = self.register()?.unwrap_or_default();
        register.replace(slot, self.entry(disk, uuid)?, replacement_id)?;
        self.save(&register)
    }

    /// 登録する内容。初期化の直後に作り、構成の変更の終わりに対応表に書く。
    pub fn registration(&self, disk: &SurveyedDisk, uuid: &str) -> Outcome<RegisteredDisk> {
        self.entry(disk, uuid)
    }

    pub fn apply_change(
        &self,
        remove: Option<DiskSlot>,
        rename: Option<(DiskSlot, DiskSlot)>,
        insert: Option<(DiskSlot, RegisteredDisk)>,
        change_id: &str,
    ) -> Outcome<CopyReport> {
        let mut register = self.register()?.unwrap_or_default();
        register.apply_change(remove, rename, insert, change_id)?;
        self.save(&register)
    }

    pub fn unregister(&self, slot: DiskSlot) -> Outcome<CopyReport> {
        let mut register = self.register()?.unwrap_or_default();
        register.unregister(slot);
        self.save(&register)
    }

    /// 接続し直した HDD の接続位置を、調査の結果に合わせ、コピーも書き直す（REQ-0001-07）。
    /// HDD に書き込むので、調査では行わず、人が選んだときに行う。割り当て名と UUID は変えない。
    pub fn update_ports(&self, survey: &DiskSurvey) -> Outcome<CopyReport> {
        let mut register = self.register()?.ok_or_else(|| Problem::new("対応表がまだありません。", "先に構築を進めてください。"))?;
        let until = probe::last_position(&self.env)?;
        for disk in register.disks.values_mut() {
            if let Some(now) = survey.disks.iter().find(|d| d.uuids.contains(&disk.uuid)) {
                if now.identity.port != disk.identity.port {
                    disk.former_ports.push(FormerPort { port: disk.identity.port.clone(), until: until.clone() });
                }
                disk.identity.port = now.identity.port.clone();
                disk.identity.by_id = now.identity.by_id.clone();
            }
        }
        self.save(&register)
    }

    /// 対応表のコピーが無いか古い、マウントされているデータ用の HDD。
    pub fn stale_copies(&self) -> Outcome<Vec<DiskSlot>> {
        let Some(register) = self.register()? else { return Ok(vec![]) };
        let mounted = mounts::list(&self.env)?;
        let stale = |slot: &DiskSlot| {
            let folder = self.env.paths.disk(&slot.name());
            register.disks.contains_key(slot)
                && mounts::at(&mounted, &text(&folder)).is_some()
                && !store::load::<DiskRegister>(&folder.join(probe::REGISTER_COPY)).is_ok_and(|c| c.as_ref() == Some(&register))
        };
        Ok(register.data_slots().into_iter().filter(stale).collect())
    }

    /// マウントされているデータ用の HDD のうち、Pi の対応表より新しいコピーがあるもの。その中でいちばん新しいコピーのパスを返す。
    /// microSD を古いバックアップに戻すと、こうなる。
    pub fn newer_copy(&self) -> Outcome<Option<PathBuf>> {
        let Some(register) = self.register()? else { return Ok(None) };
        let mounted = mounts::list(&self.env)?;
        let slots = register.data_slots();
        let copies = slots.iter().filter_map(|slot| {
            let folder = self.env.paths.disk(&slot.name());
            mounts::at(&mounted, &text(&folder))?;
            let path = folder.join(probe::REGISTER_COPY);
            // 読めないコピーは比べられない。書き直す対象として、stale_copies が示す。
            let copy = store::load::<DiskRegister>(&path).ok().flatten()?;
            copy.is_newer_than(&register).then_some((path, copy))
        });
        Ok(copies.reduce(|a, b| if b.1.is_newer_than(&a.1) { b } else { a }).map(|(path, _)| path))
    }

    /// 対応表のコピーを、マウントされているデータ用の HDD すべてに書き直す。
    pub fn rewrite_copies(&self) -> Outcome<CopyReport> {
        match self.register()? {
            Some(register) => self.save(&register),
            None => Ok(CopyReport::default()),
        }
    }

    /// 接続位置が変わった割り当て名（前の位置、いまの位置）。
    pub fn moved_ports(&self, survey: &DiskSurvey) -> Vec<(DiskSlot, String, String)> {
        let register = self.register().ok().flatten().unwrap_or_default();
        register
            .disks
            .iter()
            .filter_map(|(slot, d)| {
                let now = survey.disks.iter().find(|s| s.uuids.contains(&d.uuid))?;
                (now.identity.port != d.identity.port).then(|| (*slot, d.identity.port.clone(), now.identity.port.clone()))
            })
            .collect()
    }

    /// 対応表を保存し、マウントされているデータ用の HDD すべてにコピーする（INV-0108）。
    fn save(&self, register: &DiskRegister) -> Outcome<CopyReport> {
        // 古い対応表で、正しいコピーを上書きしない。
        if self.newer_copy()?.is_some() {
            return Err(Problem::new(OUTDATED, "示された手順のとおりに対応表を戻してから、やり直してください。"));
        }
        store::save(&self.path(), register)?;
        let mut report = CopyReport::default();
        let mounted_now = mounts::list(&self.env).unwrap_or_default();
        for slot in register.data_slots().iter() {
            let folder = self.env.paths.disk(&slot.name());
            let mounted = mounts::at(&mounted_now, &text(&folder)).is_some();
            if !mounted || store::save_mode(&folder.join(probe::REGISTER_COPY), register, 0o644).is_err() {
                report.failed.push(*slot);
            }
        }
        if !report.failed.is_empty() {
            let names: Vec<String> = report.failed.iter().map(|s| s.name()).collect();
            self.env.warn(format!("対応表のコピーを書けなかった HDD：{}", names.join("、")));
        }
        Ok(report)
    }
}

/// HDD に見つかった、対応表のコピー。
enum RegisterCopy {
    None,
    /// あるが、内容を読み取れない。
    Broken,
    Read(DiskRegister),
}

fn mark(d: &SurveyedDisk, copy: &RegisterCopy, current: Option<&DiskRegister>, old: &[&DiskRegister]) -> Option<Mark> {
    if let Some(r) = current {
        if let Some(slot) = d.uuids.iter().find_map(|u| r.slot_of_uuid(u)) {
            return Some(Mark::InUse(slot));
        }
        if let Some(slot) = r.slot_of_identity(&d.identity) {
            return Some(Mark::LooksLike(slot));
        }
        if let Some(gone) = d.uuids.iter().find_map(|u| r.removed_with_uuid(u)) {
            return Some(Mark::Removed { slot: gone.slot, replacement_id: gone.replacement_id.clone() });
        }
    }
    let copy = match copy {
        RegisterCopy::Read(c) => Some(c),
        // どの NAS のものか分からないので、初期化の対象にしない。
        RegisterCopy::Broken => return Some(Mark::OldNas),
        RegisterCopy::None => None,
    };
    if old.iter().any(|c| Some(*c) == copy || d.uuids.iter().any(|u| c.slot_of_uuid(u).is_some())) {
        return Some(Mark::OldNas);
    }
    copy.and_then(|c| d.uuids.iter().find_map(|u| c.slot_of_uuid(u)))
        .map(|slot| Mark::Removed { slot, replacement_id: String::new() })
}
