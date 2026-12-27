//! scrub の 1 回の実行。ファイルを変えずに、データとパリティが壊れていないかを点検する。

use super::sync_run::RunState;

/// 1 回に点検する割合（%）と、前の点検からの日数（POL-0301-SCHEDULE）。
pub const PERCENT: u32 = 8;
pub const OLDER_THAN_DAYS: u32 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrubRun {
    pub state: RunState,
}
