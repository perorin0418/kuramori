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

    /// `describe` の文を、項目の名前と値に分ける。文の形を知るのはこのファイルだけにする。
    pub fn description_fields(text: &str) -> impl Iterator<Item = (&str, &str)> {
        text.split('・').map(|part| part.split_once(' ').unwrap_or(("", part)))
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

/// 割り当て名。データ用は d1 から、パリティ用は parity1（レベル 1）から parity6 まで。
/// 並び順は、データ用を番号順、続けてパリティ用をレベル順。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiskSlot {
    Data(u32),
    Parity(u8),
}

/// SnapRAID が使えるパリティのレベルの数。
pub const MAX_PARITY: u8 = 6;

impl DiskSlot {
    pub const D1: DiskSlot = DiskSlot::Data(1);
    pub const D2: DiskSlot = DiskSlot::Data(2);
    pub const D3: DiskSlot = DiskSlot::Data(3);
    pub const D4: DiskSlot = DiskSlot::Data(4);
    pub const PARITY1: DiskSlot = DiskSlot::Parity(1);

    /// 最初の構築で割り当てる名前（データ用 4 台とパリティ用 1 台）。
    pub const INITIAL: [DiskSlot; 5] = [Self::D1, Self::D2, Self::D3, Self::D4, Self::PARITY1];

    pub fn name(&self) -> String {
        match self {
            Self::Data(n) => format!("d{n}"),
            Self::Parity(n) => format!("parity{n}"),
        }
    }

    /// `name()` の逆。先頭が 0 の番号や範囲外の番号は受け付けない。
    pub fn parse(text: &str) -> Option<Self> {
        let number = |rest: &str| {
            (rest.bytes().all(|b| b.is_ascii_digit()) && !rest.starts_with('0'))
                .then(|| rest.parse::<u32>().ok())
                .flatten()
        };
        if let Some(rest) = text.strip_prefix("parity") {
            let n = number(rest)?;
            return (n <= u32::from(MAX_PARITY)).then_some(Self::Parity(n as u8));
        }
        number(text.strip_prefix('d')?).map(Self::Data)
    }

    pub fn is_parity(&self) -> bool {
        matches!(self, Self::Parity(_))
    }

    pub fn is_data(&self) -> bool {
        !self.is_parity()
    }

    /// 番号（データ用は d の後ろ、パリティ用はレベル）。
    pub fn number(&self) -> u32 {
        match self {
            Self::Data(n) => *n,
            Self::Parity(n) => u32::from(*n),
        }
    }
}

impl fmt::Display for DiskSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.name())
    }
}

impl Serialize for DiskSlot {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}

impl<'de> Deserialize<'de> for DiskSlot {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom(format!("割り当て名が不正です: {text}")))
    }
}

#[cfg(test)]
mod description_tests {
    use super::*;

    #[test]
    fn description_fields_follow_describe() {
        let id = DiskIdentity { model: "WD Blue".into(), serial: "WX11".into(), capacity: DiskCapacity(1), port: "2-1".into(), by_id: "x".into() };
        let text = id.describe();
        let fields: Vec<_> = DiskIdentity::description_fields(&text).collect();
        assert_eq!(fields.iter().map(|f| f.0).collect::<Vec<_>>(), ["型番", "シリアル", "容量", "接続位置"]);
        assert_eq!((fields[0].1, fields[1].1), ("WD Blue", "WX11"));
    }
}
