//! HDD の調査の結果と、割り当て案。

use super::disk_health::DiskHealth;
use super::disk_identity::{DiskCapacity, DiskIdentity, DiskSlot};
use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// HDD の中に見つかったもの。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// パーティション・ファイルシステム・データのどれかがある。
    pub any: bool,
    /// 中を読めた。何も無い HDD は true。
    pub readable: bool,
    pub folders: Vec<String>,
    pub used_bytes: u64,
    pub filesystems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// いまの対応表に登録されている。
    InUse(DiskSlot),
    /// UUID は違うが、登録された HDD と識別情報の全項目が同じ（シリアルが重複する HDD を、同じ端子に接続した）。
    LooksLike(DiskSlot),
    /// 対応表の無い Pi に接続された、前の NAS の HDD。
    OldNas,
    /// 以前に交換や取り外しで外した HDD。
    Removed { slot: DiskSlot, replacement_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurveyedDisk {
    pub identity: DiskIdentity,
    /// /dev/sdb など。再起動で変わるので、この調査の直後にだけ使う。
    pub device: String,
    pub speed_mbps: Option<u32>,
    pub found: Found,
    pub mounted_at: Vec<String>,
    pub uuids: Vec<String>,
    pub health: DiskHealth,
    /// シリアルが空か、ほかの HDD と同じ。
    pub serial_clash: bool,
    pub mark: Option<Mark>,
    /// 読み取れる対応表のコピーがある。
    #[serde(default)]
    /// 読み取れる対応表のコピーがあり、同じ NAS のコピーの中でいちばん新しいか。
    pub has_register_copy: bool,
    /// smartctl を起動できなかったか、時間切れになった。SMART を読める HDD かは、まだ分からない。
    #[serde(default)]
    pub smart_unknown: bool,
}

impl SurveyedDisk {
    pub fn is_slow(&self) -> bool {
        self.speed_mbps.is_some_and(|s| s < 5000)
    }

    /// 中を読めて、何も見つからなかった HDD か（INV-0208）。
    pub fn is_blank(&self) -> bool {
        !self.found.any && self.found.readable
    }

    pub fn has_serial(&self) -> bool {
        !self.identity.serial.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSurvey {
    pub id: String,
    pub at: Timestamp,
    pub disks: Vec<SurveyedDisk>,
    /// 初期化の対象を 1 台も選べない理由（OS のディスクを判定できない、対応表を読めない）。
    pub blocked: Option<String>,
}

impl DiskSurvey {
    /// 初期化の対象にできない理由。できるなら None。
    pub fn refusal(&self, disk: &SurveyedDisk) -> Option<String> {
        self.refusal_of(disk, self.disks.len() == 1)
    }

    /// 構成の変更で初期化の対象にできない理由。使用中の HDD は接続したまま、型番と容量で区別できない
    /// 未使用の HDD が無ければ、接続位置と容量で 1 台に特定する（INV-0X82DCTM-NEW-DISK-ID）。
    pub fn refusal_in_place(&self, disk: &SurveyedDisk) -> Option<String> {
        let twin = self.disks.iter().any(|d| {
            d.device != disk.device
                && d.serial_clash
                && !matches!(d.mark, Some(Mark::InUse(_)))
                && d.identity.model == disk.identity.model
                && d.identity.capacity == disk.identity.capacity
        });
        self.refusal_of(disk, !twin)
    }

    fn refusal_of(&self, disk: &SurveyedDisk, identifiable: bool) -> Option<String> {
        if let Some(reason) = &self.blocked {
            return Some(reason.clone());
        }
        match &disk.mark {
            Some(Mark::InUse(slot)) => return Some(format!("{slot} で使っている HDD です。")),
            Some(Mark::LooksLike(slot)) => {
                return Some(format!(
                    "{slot} の HDD と、型番・シリアル・容量・接続位置がすべて同じで、見分けられません。別の USB 端子に接続して調べ直してください。"
                ));
            }
            Some(Mark::OldNas) => return Some("この NAS で使っていた HDD です。設定を戻す手順に従ってください。".into()),
            _ => {}
        }
        if let Some(at) = disk.mounted_at.first() {
            return Some(format!("{at} にマウントされています。"));
        }
        if disk.serial_clash && !identifiable {
            return Some(
                "シリアルが空か、ほかの HDD と同じなので、取り違えるおそれがあります。OS のディスクのほかに、この 1 台だけを接続して調べ直してください。"
                    .into(),
            );
        }
        None
    }

    pub fn find(&self, identity: &DiskIdentity) -> Option<&SurveyedDisk> {
        self.disks.iter().find(|d| d.identity == *identity)
    }

    /// 割り当て案（INV-0105）。HDD がちょうど 5 台のときだけ作る。
    pub fn propose(&self) -> Result<SlotProposal, String> {
        if let Some(reason) = &self.blocked {
            return Err(reason.clone());
        }
        if self.disks.len() != DiskSlot::INITIAL.len() {
            return Err(format!("割り当て案を作るには、HDD がちょうど 5 台必要です。いまは {} 台です。", self.disks.len()));
        }
        if self.disks.iter().any(|d| d.mark == Some(Mark::OldNas)) {
            return Err("この NAS で使っていた HDD があるので、割り当て案を作れません。".into());
        }
        let mut usable: Vec<&DiskIdentity> = self.disks.iter().map(|d| &d.identity).collect();
        usable.sort_by(|a, b| b.capacity.cmp(&a.capacity).then_with(|| (&a.serial, &a.port).cmp(&(&b.serial, &b.port))));
        let slots = [DiskSlot::PARITY1, DiskSlot::D1, DiskSlot::D2, DiskSlot::D3, DiskSlot::D4];
        Ok(SlotProposal(slots.into_iter().zip(usable.into_iter().cloned()).collect()))
    }
}

/// どの HDD をどの割り当て名にするかの案。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotProposal(pub BTreeMap<DiskSlot, DiskIdentity>);

/// パリティ用の容量が、どれもデータ用のどの HDD の容量以上でもあるか（バイトで比べる）。
pub fn parity_is_largest(capacities: &BTreeMap<DiskSlot, DiskCapacity>) -> bool {
    let largest_data = capacities.iter().filter(|(s, _)| s.is_data()).map(|(_, c)| *c).max();
    largest_data.is_none_or(|data| capacities.iter().filter(|(s, _)| s.is_parity()).all(|(_, c)| *c >= data))
}
