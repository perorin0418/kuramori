//! 動作の試験。7 項目がすべて合格したときだけ、タイマーを有効にする。

use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialItem {
    Spread,
    Sync,
    Restore,
    Limit,
    Unmount,
    Reboot,
    Selinux,
}

impl TrialItem {
    pub const ALL: [TrialItem; 7] =
        [Self::Spread, Self::Sync, Self::Restore, Self::Limit, Self::Unmount, Self::Reboot, Self::Selinux];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Spread => "ファイルが複数の HDD に分かれて保存される",
            Self::Sync => "sync が成功し、2 回目は変更なしになる",
            Self::Restore => "削除したファイルを復元できる",
            Self::Limit => "件数の上限を超えると、sync しない",
            Self::Unmount => "HDD が 1 台外れていると、sync しない",
            Self::Reboot => "再起動の後に、自動でマウントされる",
            Self::Selinux => "OS の保護機能（SELinux）に止められない",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialResult {
    pub item: TrialItem,
    pub passed: bool,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    #[default]
    Untested,
    Testing,
    AwaitingReboot,
    Enabled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialFile {
    /// プールの中のパス。先頭に / を付けない。
    pub path: String,
    pub hash: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectionSetup {
    pub state: SetupState,
    pub results: Vec<TrialResult>,
    pub started_at: Option<Timestamp>,
    pub run_id: String,
    /// 試験用のフォルダ。前の試験で消し切れなかったものも含む。
    pub folders: Vec<String>,
    /// recovery に復元を頼んでいるファイル。
    pub restoring: Option<TrialFile>,
    /// 了承したときの起動の ID。
    pub approved_boot: Option<String>,
    pub waiting_boot: String,
    /// 試験を始める前からあった、SELinux の拒否。
    #[serde(default)]
    pub known_denials: Vec<String>,
    /// 不合格か、続けられなかった理由。
    pub failure: String,
    pub next: String,
}

impl ProtectionSetup {
    pub fn start(&mut self, now: Timestamp, run_id: String, folder: String, known_denials: Vec<String>) {
        let mut folders = std::mem::take(&mut self.folders);
        folders.push(folder);
        *self = Self { state: SetupState::Testing, started_at: Some(now), run_id, folders, known_denials, ..Self::default() };
    }

    pub fn pass(&mut self, item: TrialItem) {
        self.results.push(TrialResult { item, passed: true, reason: String::new() });
    }

    pub fn fail(&mut self, item: Option<TrialItem>, reason: String, next: String) {
        if let Some(item) = item {
            self.results.push(TrialResult { item, passed: false, reason: reason.clone() });
        }
        self.state = SetupState::Untested;
        self.restoring = None;
        self.failure = reason;
        self.next = next;
    }

    /// 再起動の了承を待つ。
    pub fn await_reboot(&mut self, boot_id: String) {
        self.state = SetupState::AwaitingReboot;
        self.waiting_boot = boot_id;
    }

    /// 了承した再起動の後に、自動でマウントされた。
    pub fn resume(&mut self) {
        self.state = SetupState::Testing;
        self.pass(TrialItem::Reboot);
    }

    /// タイマーを有効にした。7 項目の合格がそろっていなければ、変えずに false を返す（INV-0301）。
    pub fn enable(&mut self) -> bool {
        if self.state != SetupState::Testing || !self.all_passed() {
            return false;
        }
        self.state = SetupState::Enabled;
        self.folders.clear();
        true
    }

    pub fn next_item(&self) -> Option<TrialItem> {
        TrialItem::ALL.get(self.results.len()).copied()
    }

    pub fn all_passed(&self) -> bool {
        self.results.len() == TrialItem::ALL.len() && self.results.iter().all(|r| r.passed)
    }

    pub fn is_open(&self) -> bool {
        matches!(self.state, SetupState::Testing | SetupState::AwaitingReboot)
    }
}
