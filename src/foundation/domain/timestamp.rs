//! 時差つきの RFC 3339 の日時。

use chrono::{DateTime, Duration, FixedOffset, SubsecRound};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Timestamp(DateTime<FixedOffset>);

impl Timestamp {
    pub fn new(at: DateTime<FixedOffset>) -> Self {
        Self(at.trunc_subsecs(3))
    }

    pub fn parse(text: &str) -> Option<Self> {
        DateTime::parse_from_rfc3339(text).ok().map(Self)
    }

    /// 1970 年からのマイクロ秒（journalctl の日時）から作る。
    pub fn from_micros(micros: i64, like: &Timestamp) -> Option<Self> {
        DateTime::from_timestamp_micros(micros).map(|d| Self::new(d.with_timezone(like.0.offset())))
    }

    pub fn plus_seconds(&self, seconds: i64) -> Self {
        Self(self.0 + Duration::seconds(seconds))
    }

    /// `earlier` からの経過秒数。`earlier` の方が後なら負になる。
    pub fn seconds_since(&self, earlier: &Timestamp) -> i64 {
        (self.0 - earlier.0).num_seconds()
    }

    pub fn millis_since(&self, earlier: &Timestamp) -> i64 {
        (self.0 - earlier.0).num_milliseconds()
    }

    /// 画面に出す形（2026-12-27 03:00）。
    pub fn display(&self) -> String {
        self.0.format("%Y-%m-%d %H:%M").to_string()
    }

    /// 日付だけ（2026-12-27）。
    pub fn date(&self) -> String {
        self.0.format("%Y-%m-%d").to_string()
    }

    /// ファイル名に使う形（20261227-030000）。
    pub fn compact(&self) -> String {
        self.0.format("%Y%m%d-%H%M%S").to_string()
    }
}

impl TryFrom<String> for Timestamp {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text).ok_or_else(|| format!("日時の形が違います: {text}"))
    }
}

impl From<Timestamp> for String {
    fn from(t: Timestamp) -> String {
        t.0.to_rfc3339()
    }
}
