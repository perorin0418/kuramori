//! HDD の健康状態と、故障の兆候の判定（POL-0101-HEALTH）。

use crate::foundation::domain::timestamp::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignKind {
    SmartFailed,
    Reallocated,
    Pending,
    Uncorrectable,
    UsbDisconnect,
    UnderVoltage,
    IoError,
    /// 登録したときに読めていた SMART を読めなくなった。protection が加える。
    SmartLost,
}

impl SignKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::SmartFailed => "SMART の総合判定が不合格",
            Self::Reallocated => "代替処理済みセクター",
            Self::Pending => "代替処理待ちセクター",
            Self::Uncorrectable => "回復不能セクター",
            Self::UsbDisconnect => "USB の切断",
            Self::UnderVoltage => "電圧不足",
            Self::IoError => "I/O エラー",
            Self::SmartLost => "SMART を読めなくなった",
        }
    }

    /// 何を表す値かの説明。
    pub fn meaning(&self) -> &'static str {
        match self {
            Self::SmartFailed => "HDD が、自分の故障が近いと判定しています。",
            Self::Reallocated => "傷んで使えなくなり、予備の場所に置き換えた数です。",
            Self::Pending => "正しく読めず、置き換えを待っている場所の数です。",
            Self::Uncorrectable => "読み取りに失敗し、直せなかった場所の数です。",
            Self::UsbDisconnect => "HDD との接続が、使っている途中で切れました。",
            Self::UnderVoltage => "Pi に届く電力が足りなくなりました。",
            Self::IoError => "HDD の読み書きに失敗しました。",
            Self::SmartLost => "前は読めた HDD の自己診断を、読めなくなりました。",
        }
    }

    /// カーネルのログの 1 件ごとの記録か（そうでなければ、SMART の今の値）。
    pub fn is_event(&self) -> bool {
        matches!(self, Self::UsbDisconnect | Self::UnderVoltage | Self::IoError)
    }
}

/// 兆候の 1 件。`position` は、カーネルのログの位置（journalctl の cursor）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sign {
    pub kind: SignKind,
    pub value: u64,
    pub at: Timestamp,
    pub boot_id: String,
    pub position: String,
}

impl Sign {
    pub fn describe(&self) -> String {
        match self.kind {
            k if k.is_event() => format!("{}（{}）", k.label(), self.at.display()),
            SignKind::SmartFailed | SignKind::SmartLost => self.kind.label().to_string(),
            k => format!("{} {}", k.label(), self.value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Normal,
    Sign,
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskHealth {
    pub status: HealthStatus,
    pub signs: Vec<Sign>,
    pub smart_readable: bool,
}

/// SMART から読んだ値。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmartValues {
    pub failed: bool,
    pub reallocated: u64,
    pub pending: u64,
    pub uncorrectable: u64,
    /// 総合判定だけが分かり、セクターの数を読めなかった。
    pub verdict_only: bool,
}

impl DiskHealth {
    /// SMART の値（読めなければ None）と、ログの記録から判定する。
    pub fn judge(smart: Option<&SmartValues>, events: Vec<Sign>, now: Timestamp, boot_id: &str) -> Self {
        let mut signs = Vec::new();
        if let Some(s) = smart {
            for (kind, value) in [
                (SignKind::SmartFailed, u64::from(s.failed)),
                (SignKind::Reallocated, s.reallocated),
                (SignKind::Pending, s.pending),
                (SignKind::Uncorrectable, s.uncorrectable),
            ] {
                if value >= 1 {
                    signs.push(Sign { kind, value, at: now, boot_id: boot_id.to_string(), position: String::new() });
                }
            }
        }
        signs.extend(events);
        let readable = smart.is_some_and(|s| !s.verdict_only);
        let status = match (signs.is_empty(), readable) {
            (false, _) => HealthStatus::Sign,
            (true, true) => HealthStatus::Normal,
            (true, false) => HealthStatus::Unreadable,
        };
        Self { status, signs, smart_readable: readable }
    }
}
