//! sync の停止。理由が 1 つでも残っていれば、sync も scrub も始めない。

use super::shared::{DiskSlot, Sign, SignKind};
use crate::foundation::domain::problem::{Outcome, Problem};
use serde::{Deserialize, Serialize};

/// 解除の記録を残す数。recovery が、終わった復元を ID で調べるために使う。
const KEEP_RELEASED: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum HoldReason {
    /// 人がまだ確認していない故障の兆候。
    DiskSign { uuid: String, slot: DiskSlot, disk: String, signs: Vec<Sign> },
    /// 復元か交換が終わっていない。
    Recovering { work_id: String },
    /// 復元できないファイルが残っている。
    Unrecoverable { work_id: String },
    /// 構成の変更中。定時の sync と scrub をしない。
    Changing { change_id: String },
}

impl HoldReason {
    pub fn describe(&self) -> String {
        match self {
            Self::DiskSign { slot, signs, disk, .. } => {
                let signs = signs.iter().map(Sign::describe).collect::<Vec<_>>().join("、");
                format!("{slot}（{disk}）に故障の兆候があります：{signs}")
            }
            Self::Recovering { .. } => "復元か交換が終わっていません".into(),
            Self::Unrecoverable { .. } => "復元できないファイルが残っています".into(),
            Self::Changing { .. } => "構成の変更中です".into(),
        }
    }

    pub fn next(&self) -> &'static str {
        match self {
            Self::DiskSign { .. } => "画面の「状態」で兆候の内容を確認してください。同じ兆候なら、確認の後は sync を続けます。",
            Self::Recovering { .. } => "画面の「復元」か「交換」を開き、続きを行ってください。",
            Self::Unrecoverable { .. } => "画面の「復元」か「交換」で、やり直すか、受け入れるかを選んでください。",
            Self::Changing { .. } => "画面の「構成の変更」を開いて、続きを確認してください。",
        }
    }

    fn work_id(&self) -> Option<&str> {
        match self {
            Self::DiskSign { .. } | Self::Changing { .. } => None,
            Self::Recovering { work_id } | Self::Unrecoverable { work_id } => Some(work_id),
        }
    }
}

/// 復元のための停止を解除した方法。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleasedBy {
    /// 検証がすべて一致した。
    Verified,
    /// 書き込みを始める前の取り消しか、交換の取りやめ。
    Withdrawn,
    /// 復元できないファイルを、確認コードで受け入れた。
    Code,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    pub work_id: String,
    pub by: ReleasedBy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncHold {
    pub reasons: Vec<HoldReason>,
    #[serde(default)]
    pub released: Vec<Released>,
}

impl SyncHold {
    pub fn is_held(&self) -> bool {
        !self.reasons.is_empty()
    }

    pub fn of_work(&self, id: &str) -> Option<&HoldReason> {
        self.reasons.iter().find(|r| r.work_id() == Some(id))
    }

    pub fn released_by(&self, id: &str) -> Option<ReleasedBy> {
        self.released.iter().rev().find(|r| r.work_id == id).map(|r| r.by)
    }

    /// 復元か交換を始める。既に同じ ID の停止があれば変えない。
    pub fn raise_recovering(&mut self, id: &str) {
        if self.of_work(id).is_none() {
            self.reasons.push(HoldReason::Recovering { work_id: id.into() });
        }
    }

    /// 同じ HDD の兆候は、1 つの理由にまとめる。
    pub fn raise_changing(&mut self, id: &str) {
        if !self.reasons.iter().any(|r| matches!(r, HoldReason::Changing { change_id } if change_id == id)) {
            self.reasons.push(HoldReason::Changing { change_id: id.into() });
        }
    }

    /// 同じ変更が完了・中止・取り消し・開始の失敗になったときに外す。
    pub fn release_changing(&mut self, id: &str) {
        self.reasons.retain(|r| !matches!(r, HoldReason::Changing { change_id } if change_id == id));
    }

    pub fn raise_signs(&mut self, uuid: &str, slot: DiskSlot, disk: &str, found: &[Sign]) {
        let same = |a: &Sign, b: &Sign| a.kind == b.kind && a.position == b.position;
        for r in &mut self.reasons {
            if let HoldReason::DiskSign { uuid: u, signs, .. } = r
                && u == uuid
            {
                for s in found {
                    match signs.iter_mut().find(|x| same(x, s)) {
                        Some(x) if s.value > x.value => *x = s.clone(),
                        Some(_) => {}
                        None => signs.push(s.clone()),
                    }
                }
                return;
            }
        }
        if !found.is_empty() {
            self.reasons.push(HoldReason::DiskSign { uuid: uuid.into(), slot, disk: disk.into(), signs: found.to_vec() });
        }
    }

    pub fn release_signs(&mut self, which: impl Fn(SignKind) -> bool) {
        self.reasons.retain_mut(|r| match r {
            HoldReason::DiskSign { signs, .. } => {
                signs.retain(|s| !which(s.kind));
                !signs.is_empty()
            }
            _ => true,
        });
    }

    /// 復元中と、復元できないファイルありを置き換える。同じ ID の停止が無ければ始めない（INV-0311）。
    pub fn replace(&mut self, id: &str, unrecoverable: bool) -> Outcome<()> {
        let reason = self.reasons.iter_mut().find(|r| r.work_id() == Some(id)).ok_or_else(|| {
            Problem::new("この復元のための sync の停止が残っていません。", "画面を開き直して、いまの状態を確認してください。")
        })?;
        let work_id = id.to_string();
        *reason = if unrecoverable { HoldReason::Unrecoverable { work_id } } else { HoldReason::Recovering { work_id } };
        Ok(())
    }

    /// 停止を解除し、方法を同じ保存で残す（INV-0310）。既に解除していれば変えない。
    pub fn release(&mut self, id: &str, by: ReleasedBy) {
        let before = self.reasons.len();
        self.reasons.retain(|r| r.work_id() != Some(id));
        if self.reasons.len() != before {
            self.released.push(Released { work_id: id.into(), by });
            let extra = self.released.len().saturating_sub(KEEP_RELEASED);
            self.released.drain(..extra);
        }
    }

    pub fn describe(&self) -> String {
        self.reasons.iter().map(HoldReason::describe).collect::<Vec<_>>().join("。")
    }

    pub fn next(&self) -> String {
        let mut all: Vec<&str> = self.reasons.iter().map(HoldReason::next).collect();
        all.dedup();
        all.join(" ")
    }
}
