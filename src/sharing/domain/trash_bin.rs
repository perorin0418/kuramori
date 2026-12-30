//! 共有から消したファイルを移すフォルダと、自動で消すまでの日数。

use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

/// 共有の直下のフォルダの名前。
pub const FOLDER: &str = "ごみ箱";

/// 移してから消すまでの秒数（30 日）。
pub const KEEP_SECONDS: i64 = 30 * 24 * 3600;

/// 空きがこれを下回ると、ごみ箱へ移せず完全に消えることがある。
pub const LOW_SPACE: u64 = 50_000_000_000;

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
}

impl TrashedFile {
    pub fn is_same(&self, inode: u64, size: u64, modified: i64) -> bool {
        (self.inode, self.size, self.modified) == (inode, size, modified)
    }

    /// 消してよいか。`moved` は、アクセス時刻と属性の変更時刻の新しい方（INV-0711）。
    /// `basis` より後に移したファイルは、パリティに入っていないことがある。
    pub fn is_due(&self, moved: &Timestamp, now: &Timestamp, basis: &Timestamp) -> bool {
        let moved = if moved.millis_since(&self.first_seen) > 0 { moved } else { &self.first_seen };
        now.millis_since(moved) > KEEP_SECONDS * 1000 && basis.millis_since(moved) > 0
    }
}
