//! 試験でよく使う操作。

use crate::world::World;
use kuramori::confirmation::application::confirmation::Confirmation;
use kuramori::foundation::domain::problem::{Outcome, Problem};
use kuramori::inventory::application::inventory::Inventory;
use kuramori::inventory::domain::disk_identity::DiskSlot;
use kuramori::inventory::domain::disk_survey::DiskSurvey;
use kuramori::journal::application::journal::Journal;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome, OperationRecord};
use kuramori::provisioning::application::build::Build;
use kuramori::provisioning::application::initialize::Initialize;
use kuramori::provisioning::application::pool::Pool;
use kuramori::provisioning::domain::disk_initialization::Purpose;

pub fn slot(name: &str) -> DiskSlot {
    DiskSlot::parse(name).unwrap()
}

impl World {
    pub fn inventory(&self) -> Inventory {
        Inventory::new(self.env())
    }
    pub fn journal(&self) -> Journal {
        Journal::new(self.env())
    }
    pub fn confirmation(&self) -> Confirmation {
        Confirmation::new(self.env())
    }
    pub fn build(&self) -> Build {
        Build::new(self.env())
    }
    pub fn init(&self) -> Initialize {
        Initialize::new(self.env())
    }
    pub fn pool(&self) -> Pool {
        Pool::new(self.env())
    }

    pub fn survey(&self) -> DiskSurvey {
        self.inventory().survey().unwrap()
    }

    /// 端末に出る確認コード。
    pub fn code(&self) -> String {
        self.confirmation().for_terminal().unwrap().expect("待っている依頼がある").1
    }

    /// 画面のフォームで HDD を指す値。
    pub fn key(&self, name: &str) -> String {
        let port = self.disk(name).port;
        self.survey().disks.iter().find(|d| d.identity.port == port).unwrap_or_else(|| panic!("{name} が調査に無い")).identity.key()
    }

    pub fn records(&self, kind: OperationKind) -> Vec<OperationRecord> {
        self.journal().history().records.into_iter().filter(|r| r.kind == kind).collect()
    }

    pub fn outcomes(&self, kind: OperationKind) -> Vec<OperationOutcome> {
        self.records(kind).into_iter().map(|r| r.outcome).collect()
    }

    /// 1 台を、確認コードとシリアルまで入れて初期化する。
    pub fn initialize(&self, slot_name: &str, disk: &str, purpose: Purpose) -> Outcome<()> {
        let i = self.init().request(slot(slot_name), &self.key(disk), purpose)?;
        if i.needs_acknowledgement() {
            self.init().acknowledge(&i.id)?;
        }
        self.init().confirm(&i.id, &self.code(), &self.disk(disk).serial)?;
        self.init().run(&i.id)
    }

    /// 割り当てから初期化まで済ませる。
    pub fn initialized(&self) {
        let survey = self.survey();
        self.build().assign(&survey.propose().unwrap().0).unwrap();
        self.build().set_options("alice", 50_000_000_000).unwrap();
        for s in DiskSlot::ALL {
            let port = self.build().current().unwrap().unwrap().assigned[&s].port.clone();
            let name = self.state().disks.iter().find(|d| d.port == port).unwrap().name.clone();
            self.initialize(s.name(), &name, Purpose::Build).unwrap();
        }
    }

    pub fn pooled(&self) {
        self.initialized();
        self.build().mount_pool().unwrap();
    }

    pub fn built() -> World {
        let w = World::with_disks();
        w.pooled();
        w.build().configure().unwrap();
        w
    }
}

pub fn text_of<T: std::fmt::Debug>(r: Outcome<T>) -> String {
    r.err().map(|p: Problem| p.to_string()).unwrap_or_else(|| "受け付けた".into())
}
