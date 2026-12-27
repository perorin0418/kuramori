//! 人が確認した兆候と、兆候を数え始める起点。UUID ごとに持つ（INV-0316）。

use super::shared::{DiskHealth, Sign, SignKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcknowledgedSign {
    /// 起点を保存したときに、SMART を読めたか。
    pub smart_readable: bool,
    /// このログの位置より後の記録を数える。
    pub position: String,
    /// 確認した SMART の値。
    pub values: BTreeMap<SignKind, u64>,
    /// 確認したログの記録の位置。日時ではなく位置で覚えるので、時計が戻っても、新しい記録を見逃さない。
    pub events: BTreeSet<String>,
}

impl AcknowledgedSign {
    pub fn baseline(smart_readable: bool, position: String) -> Self {
        Self { smart_readable, position, ..Self::default() }
    }

    /// 見つかった兆候を、読めなくなったことも含めて並べる。
    pub fn signs(&self, health: &DiskHealth, lost: Sign) -> Vec<Sign> {
        let mut signs = health.signs.clone();
        if self.smart_readable && !health.smart_readable {
            signs.push(lost);
        }
        signs
    }

    /// 人が確認していないか、確認した後に悪化した兆候か（POL-0303-WORSE）。
    pub fn is_new(&self, sign: &Sign) -> bool {
        if sign.kind.is_event() {
            !self.events.contains(&sign.position)
        } else {
            self.values.get(&sign.kind).is_none_or(|v| sign.value > *v)
        }
    }

    pub fn acknowledge(&mut self, sign: &Sign) {
        if sign.kind.is_event() {
            self.events.insert(sign.position.clone());
        } else {
            let v = self.values.entry(sign.kind).or_default();
            *v = sign.value.max(*v);
        }
    }

    /// SMART がまた読めるようになったら、次に読めなくなったときに、もう一度停止する。
    pub fn note_readable(&mut self) {
        self.values.remove(&SignKind::SmartLost);
    }
}
