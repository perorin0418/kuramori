//! 故障の兆候の監視（POL-0302-HEALTH-GATE）。

use super::hold::Hold;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, random_hex};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::inventory::application::inventory::Inventory;
use crate::protection::domain::acknowledged_sign::AcknowledgedSign;
use crate::protection::domain::shared::{DiskSlot, Sign, SignKind};
use crate::protection::domain::sync_hold::HoldReason;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 調べた結果。画面に示すものと、確認済みにするものを、同じ ID で結び付ける（INV-0317）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    pub at: Timestamp,
    pub disks: Vec<ObservedDisk>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedDisk {
    pub uuid: String,
    pub slot: DiskSlot,
    pub disk: String,
    pub signs: Vec<Sign>,
    pub smart_readable: bool,
}

/// 画面に出す、1 台の HDD の注意。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caution {
    pub slot: DiskSlot,
    pub disk: String,
    pub text: String,
    /// 兆候が何を表すか。兆候でない注意では空。
    pub meaning: &'static str,
    /// 人がまだ確認していない。sync は停止している。
    pub needs_check: bool,
    /// 交換で外した HDD の兆候。
    pub removed_disk: bool,
}

type Book = BTreeMap<String, AcknowledgedSign>;

#[derive(Clone)]
pub struct Health {
    env: Env,
    inventory: Inventory,
    hold: Hold,
}

impl Health {
    pub fn new(env: Env) -> Self {
        Self { inventory: Inventory::new(env.clone()), hold: Hold::new(env.clone()), env }
    }

    fn book_path(&self) -> PathBuf {
        self.env.paths.var("signs.json")
    }

    fn observation_path(&self) -> PathBuf {
        self.env.paths.var("health.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("health.lock"))
    }

    fn book(&self) -> Outcome<Book> {
        Ok(store::load(&self.book_path())?.unwrap_or_default())
    }

    pub fn last(&self) -> Option<Observation> {
        store::load(&self.observation_path()).ok().flatten()
    }

    /// いま調べ直す。未確認の兆候があれば、停止の理由に加える。未確認のものがあれば true。
    pub fn check(&self) -> Outcome<bool> {
        let _lock = self.lock()?;
        let register = self.inventory.register()?.unwrap_or_default();
        let mut book = self.book()?;
        let known = book.clone();
        let after = register
            .disks
            .iter()
            .map(|(slot, d)| (*slot, book.get(&d.uuid).map_or(&d.log_position, |a| &a.position).clone()))
            .collect();
        let health = self.inventory.health(&after)?;
        let now = self.env.now();
        let mut disks = vec![];
        let mut new = vec![];
        for (slot, h) in &health {
            let d = &register.disks[slot];
            // 起点は UUID ごとに 1 回だけ保存する。登録したときに既にあった兆候は、確認済みにしない。
            let entry = book
                .entry(d.uuid.clone())
                .or_insert_with(|| AcknowledgedSign::baseline(d.smart_readable, d.log_position.clone()));
            if h.smart_readable {
                entry.note_readable();
            }
            let lost = Sign { kind: SignKind::SmartLost, value: 1, at: now, boot_id: String::new(), position: String::new() };
            let signs = entry.signs(h, lost);
            let unseen: Vec<Sign> = signs.iter().filter(|s| entry.is_new(s)).cloned().collect();
            if !unseen.is_empty() {
                new.push((d.uuid.clone(), *slot, d.identity.describe(), unseen));
            }
            disks.push(ObservedDisk {
                uuid: d.uuid.clone(),
                slot: *slot,
                disk: d.identity.describe(),
                signs,
                smart_readable: h.smart_readable,
            });
        }
        // 停止を先に保存する。間で電源が切れても、兆候を見つけたまま sync しない。
        self.hold.raise_signs(&new)?;
        if book != known {
            store::save(&self.book_path(), &book)?;
        }
        store::save(&self.observation_path(), &Observation { id: random_hex(8), at: now, disks })?;
        Ok(!new.is_empty())
    }

    /// 人が、画面に示した兆候を確認した。示したものだけを確認済みにして、兆候の停止を解除する。
    pub fn acknowledge(&self, observation_id: &str) -> Outcome<()> {
        self.acknowledge_kinds(observation_id, |_| true)
    }

    /// HDD が戻ったことを人が確認した。外したことによる USB の切断だけを確認済みにし、ほかの兆候の停止は残す。
    /// 構築が済むまでは調べた結果が無いので、確認するものも無い。
    pub fn acknowledge_disconnects(&self, observation_id: &str) -> Outcome<()> {
        if self.last().is_none() {
            return Ok(());
        }
        self.acknowledge_kinds(observation_id, |k| k == SignKind::UsbDisconnect)
    }

    fn shown(&self, observation_id: &str) -> Outcome<Observation> {
        self.last().filter(|o| o.id == observation_id).ok_or_else(|| {
            Problem::new("画面を開いた後に、HDD を調べ直しています。", "画面を開き直して、新しい内容を確認してください。")
        })
    }

    /// 画面に示した内容が、いまも最新か。
    pub fn check_shown(&self, observation_id: &str) -> Outcome<()> {
        if self.last().is_none() { Ok(()) } else { self.shown(observation_id).map(|_| ()) }
    }

    fn acknowledge_kinds(&self, observation_id: &str, which: impl Fn(SignKind) -> bool) -> Outcome<()> {
        let _lock = self.lock()?;
        let shown = self.shown(observation_id)?;
        let mut book = self.book()?;
        for d in &shown.disks {
            if let Some(entry) = book.get_mut(&d.uuid) {
                d.signs.iter().filter(|s| which(s.kind)).for_each(|s| entry.acknowledge(s));
            }
        }
        for r in self.hold.load()?.reasons {
            if let HoldReason::DiskSign { uuid, signs, .. } = r
                && let Some(entry) = book.get_mut(&uuid)
            {
                signs.iter().filter(|s| which(s.kind)).for_each(|s| entry.acknowledge(s));
            }
        }
        store::save(&self.book_path(), &book)?;
        self.hold.release_signs(which)
    }

    /// 画面に出し続ける注意。
    pub fn cautions(&self) -> Outcome<Vec<Caution>> {
        let register = self.inventory.register()?.unwrap_or_default();
        let book = self.book()?;
        let mut all = vec![];
        for r in self.hold.load()?.reasons {
            if let HoldReason::DiskSign { uuid, slot, disk, signs } = r {
                let removed_disk = register.slot_of_uuid(&uuid).is_none();
                let caution = |s: &Sign| Caution { slot, disk: disk.clone(), text: s.describe(), meaning: s.kind.meaning(), needs_check: true, removed_disk };
                all.extend(signs.iter().map(caution));
            }
        }
        for d in self.last().into_iter().flat_map(|o| o.disks).filter(|d| register.slot_of_uuid(&d.uuid).is_some()) {
            let entry = book.get(&d.uuid).cloned().unwrap_or_default();
            let known = |text: String, meaning| Caution { slot: d.slot, disk: d.disk.clone(), text, meaning, needs_check: false, removed_disk: false };
            all.extend(d.signs.iter().filter(|s| !entry.is_new(s)).map(|s| known(s.describe(), s.kind.meaning())));
            if !d.smart_readable && !d.signs.iter().any(|s| s.kind == SignKind::SmartLost) {
                all.push(known("SMART を読めないので、故障の兆候に気づきにくい HDD です".into(), ""));
            }
        }
        Ok(all)
    }

    /// 故障の兆候がある HDD か。交換を受け付けるかどうかに使う。
    pub fn has_sign(&self, slot: DiskSlot) -> Outcome<bool> {
        let register = self.inventory.register()?.unwrap_or_default();
        let Some(uuid) = register.disks.get(&slot).map(|d| d.uuid.clone()) else { return Ok(false) };
        let held = self.hold.load()?.reasons.iter().any(|r| matches!(r, HoldReason::DiskSign { uuid: u, .. } if *u == uuid));
        Ok(held || self.last().is_some_and(|o| o.disks.iter().any(|d| d.uuid == uuid && !d.signs.is_empty())))
    }
}
