//! 復元とパリティの再作成。

use super::shared::DiskSlot;
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// パリティの再作成。書き込む先は、交換したパリティ用だけとする。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityRebuild {
    pub uuid: String,
    #[serde(default = "first_parity")]
    pub slot: DiskSlot,
}

fn first_parity() -> DiskSlot {
    DiskSlot::PARITY1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// 削除したファイル。
    Files,
    /// 交換した HDD の、すべてのファイル。
    Disk { slot: DiskSlot, uuid: String },
    Parity(ParityRebuild),
}

impl Scope {
    /// 交換した HDD。
    pub fn slot(&self) -> Option<DiskSlot> {
        match self {
            Self::Files => None,
            Self::Disk { slot, .. } => Some(*slot),
            Self::Parity(p) => Some(p.slot),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryState {
    Requested,
    Confirmed,
    Running,
    Interrupted,
    /// もう一度の確認を待っている。
    Reconfirmed,
    Incomplete,
    Verified,
    Accepted,
    Cancelled,
    Superseded,
}

impl RecoveryState {
    pub fn is_open(&self) -> bool {
        !matches!(self, Self::Verified | Self::Accepted | Self::Cancelled | Self::Superseded)
    }
}

/// ファイルの見分け。復元が書きかけたものかを、これで決める（INV-0403）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMark {
    pub inode: u64,
    pub changed_at: (i64, i64),
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    /// まだ検証が済んでいない。
    Pending,
    Verified,
    Lost(String),
}

/// 復元するファイルの 1 個。書き込む先は、そのファイルがあった HDD だけとする。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub disk: String,
    pub path: String,
    pub state: TargetState,
    /// 中断したときに残っていた、復元が書きかけたファイル。
    pub partial: Option<FileMark>,
}

impl Target {
    pub fn new(disk: &str, path: &str) -> Self {
        Self { disk: disk.into(), path: path.into(), state: TargetState::Pending, partial: None }
    }

    /// 復元が、このパスに書いたことがあり得るか。
    pub fn was_written(&self) -> bool {
        match &self.state {
            TargetState::Verified => false,
            TargetState::Pending => true,
            TargetState::Lost(why) => why.is_empty(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryRun {
    pub id: String,
    /// 停止の ID。交換の中の復元では、交換の ID を使う（INV-0411）。
    pub work_id: String,
    pub run_id: String,
    pub scope: Scope,
    pub state: RecoveryState,
    pub targets: Vec<Target>,
    /// ファイルの一覧で表せない、復元できないもの（あきらめた HDD の全体など）。
    pub lost: Vec<String>,
    /// 復元で新しくできるフォルダ（HDD の名前とパス）。終わったら所有者を設定する。
    pub new_folders: Vec<(String, String)>,
    pub confirmation_id: String,
    pub accept_id: String,
    /// 依頼したときに、直近に成功していた sync。
    pub synced_run: String,
    pub synced_at: Option<Timestamp>,
    /// 一度でも書き込みを始めたか。
    pub started: bool,
    /// 停止の解除まで済んだか。
    pub settled: bool,
    /// 検証を最後まで終えたか。
    #[serde(default)]
    pub checked: bool,
    #[serde(default)]
    pub ended_at: Option<Timestamp>,
    /// 動作の試験の復元か。
    pub for_trial: bool,
    pub reason: String,
    pub next: String,
}

impl RecoveryRun {
    pub fn is_open(&self) -> bool {
        self.state.is_open()
    }

    /// 復元できないものの一覧。検証していないものも含める（INV-0405）。
    pub fn unrecovered(&self) -> Vec<String> {
        let files = self.targets.iter().filter_map(|t| match &t.state {
            TargetState::Verified => None,
            TargetState::Pending => Some(t.path.clone()),
            TargetState::Lost(why) if why.is_empty() => Some(t.path.clone()),
            TargetState::Lost(why) => Some(format!("{}（{why}）", t.path)),
        });
        files.chain(self.lost.iter().cloned()).collect()
    }

    pub fn verified_count(&self) -> usize {
        self.targets.iter().filter(|t| t.state == TargetState::Verified).count()
    }

    /// 確認の照合用の値。対象が 1 つでも変われば、別の値になる。
    pub fn key(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(format!("{:?}", self.scope));
        for t in &self.targets {
            hash.update(format!("{}\0{}\0", t.disk, t.path));
        }
        let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        format!("{}:{digest}", self.id)
    }

    /// 受け入れの照合用の値。
    pub fn loss_key(&self) -> String {
        let mut hash = Sha256::new();
        self.unrecovered().iter().for_each(|p| hash.update(format!("{p}\0")));
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn title(&self) -> String {
        match &self.scope {
            Scope::Files => format!("削除したファイル {} 件の復元", self.targets.len()),
            Scope::Disk { slot, .. } => format!("交換した {slot} への復元"),
            Scope::Parity(p) => format!("{} のパリティの再作成", p.slot),
        }
    }
}
