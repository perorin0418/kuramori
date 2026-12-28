//! 1 台の HDD の初期化。確認した 1 台だけを消去する。

use super::shared::DiskSlot;
use crate::inventory::domain::disk_survey::SurveyedDisk;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitializationState {
    Requested,
    Acknowledged,
    Confirmed,
    Formatting,
    Mounted,
    Failed,
    Cancelled,
}

/// 何のための初期化か。構築が済んだ後は、交換のためのものだけを受け付ける。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Build,
    Replacement(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskInitialization {
    pub id: String,
    pub run_id: String,
    pub slot: DiskSlot,
    pub purpose: Purpose,
    /// 人が見た調査の結果。実行のときに、これと比べる。
    pub seen: SurveyedDisk,
    pub state: InitializationState,
    pub confirmation_id: String,
    pub uuid: String,
    pub reason: String,
    pub next: String,
}

/// 用語集の「初期化」。
pub type Initialization = DiskInitialization;

impl DiskInitialization {
    pub fn is_open(&self) -> bool {
        use InitializationState::*;
        matches!(self.state, Requested | Acknowledged | Confirmed | Formatting)
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, InitializationState::Confirmed | InitializationState::Formatting)
    }

    pub fn needs_acknowledgement(&self) -> bool {
        self.state == InitializationState::Requested && !self.seen.is_blank()
    }

    /// 確認の照合用の値。人が見た調査の結果だけから作る。
    pub fn key(&self) -> String {
        serde_json::to_string(&(self.slot, &self.purpose, &self.seen.identity, &self.seen.found)).expect("JSON にできる型")
    }

    pub fn display(&self) -> String {
        format!("{} に割り当てる HDD（{}）。中身：{}", self.slot, self.seen.identity.describe(), describe_found(&self.seen))
    }

    /// 前後の空白と、大文字・小文字の違いは無視する。シリアルを読めない HDD では求めない。
    pub fn serial_matches(&self, input: &str) -> bool {
        !self.seen.has_serial() || self.seen.identity.serial.trim().eq_ignore_ascii_case(input.trim())
    }

    /// 書き込む直前の調査の結果が、人が見たものと同じか。違えば理由を返す。
    pub fn changed(&self, now: &SurveyedDisk) -> Option<String> {
        if now.identity != self.seen.identity {
            return Some("HDD の識別情報が、確認したものと違います。".into());
        }
        (now.found != self.seen.found || now.uuids != self.seen.uuids)
            .then(|| "HDD の内容が、確認した後に変わりました。".into())
    }
}

pub fn describe_found(disk: &SurveyedDisk) -> String {
    let f = &disk.found;
    if disk.is_blank() {
        return "データはありません".into();
    }
    if !f.readable && f.folders.is_empty() {
        return "データがあるか、中を読めません".into();
    }
    let names = if f.folders.is_empty() { "ファイルなし".to_string() } else { f.folders.join("、") };
    let rest = if f.readable { "" } else { "。ほかに、中を読めない部分があります" };
    format!("{}（使用 {}）{rest}", names, super::shared::DiskCapacity::from_bytes(f.used_bytes))
}
