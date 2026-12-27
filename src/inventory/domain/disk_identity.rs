//! HDD の識別情報・割り当て名・容量。

use serde::{Deserialize, Serialize};
use std::fmt;

/// 型番・シリアル・容量・接続位置・by-id の名前の組。全項目の完全一致で比べる。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskIdentity {
    pub model: String,
    pub serial: String,
    pub capacity: DiskCapacity,
    pub port: String,
    pub by_id: String,
}

impl DiskIdentity {
    /// 画面のフォームで HDD を指すための、短い値。
    pub fn key(&self) -> String {
        use sha2::{Digest, Sha256};
        let text = serde_json::to_string(self).expect("JSON にできる型");
        Sha256::digest(text.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    pub fn describe(&self) -> String {
        format!(
            "型番 {}・シリアル {}・容量 {}・接続位置 {}",
            or_unknown(&self.model),
            or_unknown(&self.serial),
            self.capacity,
            or_unknown(&self.port)
        )
    }
}

fn or_unknown(text: &str) -> &str {
    if text.is_empty() { "不明" } else { text }
}

/// バイトの整数。端数は無い。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DiskCapacity(pub u64);

impl DiskCapacity {
    pub fn from_bytes(bytes: u64) -> Self {
        Self(bytes)
    }
}

impl fmt::Display for DiskCapacity {
    /// 画面に出す形（3.6 TB）。比較には使わない。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0 as f64;
        match self.0 {
            1_000_000_000_000.. => write!(f, "{:.1} TB", b / 1e12),
            1_000_000_000.. => write!(f, "{:.0} GB", b / 1e9),
            1_000_000.. => write!(f, "{:.0} MB", b / 1e6),
            1_000.. => write!(f, "{:.0} KB", b / 1e3),
            n => write!(f, "{n} バイト"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskSlot {
    D1,
    D2,
    D3,
    D4,
    Parity1,
}

impl DiskSlot {
    pub const ALL: [DiskSlot; 5] = [Self::D1, Self::D2, Self::D3, Self::D4, Self::Parity1];
    pub const DATA: [DiskSlot; 4] = [Self::D1, Self::D2, Self::D3, Self::D4];

    pub fn name(&self) -> &'static str {
        match self {
            Self::D1 => "d1",
            Self::D2 => "d2",
            Self::D3 => "d3",
            Self::D4 => "d4",
            Self::Parity1 => "parity1",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == text)
    }

    pub fn is_parity(&self) -> bool {
        *self == Self::Parity1
    }
}

impl fmt::Display for DiskSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
