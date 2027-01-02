//! 共有から消したファイルを移すフォルダと、自動で消すまでの日数。

use crate::foundation::domain::timestamp::Timestamp;
use crate::provisioning::domain::shared::TRASH_FOLDER;
use serde::{Deserialize, Serialize};

/// 共有の直下のフォルダの名前。
pub const FOLDER: &str = TRASH_FOLDER;

/// 移してから消すまでの秒数（30 日）。
pub const KEEP_SECONDS: i64 = 30 * 24 * 3600;

/// 共有の直下のごみ箱。
pub struct TrashBin;

impl TrashBin {
    /// 共有の直下のフォルダの名前。
    pub const FOLDER: &str = FOLDER;
}

/// ごみ箱の中の 1 つのファイル。同じファイルかを見分ける値と、初めて見た日時。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashedFile {
    pub inode: u64,
    pub size: u64,
    pub modified: i64,
    pub first_seen: Timestamp,
    /// ほかの HDD から移したファイルだけが持つ。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried: Option<Carried>,
}

/// データ用の取り外しで引き継いだ、移した日時と、コピーを置いた日時。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    pub moved: Timestamp,
    pub copied: Timestamp,
}

impl TrashedFile {
    pub fn is_same(&self, inode: u64, size: u64, modified: i64) -> bool {
        (self.inode, self.size, self.modified) == (inode, size, modified)
    }

    /// このファイルを移した日時。コピーの後に移し直していなければ、元の日時を使う。
    pub fn moved_at(&self, meta: &Timestamp) -> Timestamp {
        match &self.carried {
            Some(c) if meta.millis_since(&c.copied) <= 0 => c.moved,
            _ if meta.millis_since(&self.first_seen) > 0 => *meta,
            _ => self.first_seen,
        }
    }

    /// 消してよいか。`moved` は、アクセス時刻と属性の変更時刻の新しい方（INV-0711）。
    /// `basis` より後に移したファイルは、パリティに入っていないことがある。
    pub fn is_due(&self, moved: &Timestamp, now: &Timestamp, basis: &Timestamp) -> bool {
        let moved = self.moved_at(moved);
        now.millis_since(&moved) > KEEP_SECONDS * 1000 && basis.millis_since(&moved) > 0
    }
}
