//! パリティ。HDD が 1 台故障したときに、中身を計算し直すためのデータ。

/// SnapRAID で、パリティを対象に選ぶときの名前。`-a` の検証はパリティを読まないので、名前で選んで検証する。
pub struct Parity;

impl Parity {
    /// レベル 1 は `parity`、レベル n は `n-parity`。
    pub fn name(level: u32) -> String {
        match level {
            1 => "parity".to_string(),
            n => format!("{n}-parity"),
        }
    }
}
