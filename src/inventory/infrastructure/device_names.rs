//! 起動ごとの sdb などの名前と、その名前だった HDD の対応。
//! 名前は再起動で変わるので、前の起動のログにある I/O エラーを、HDD に結び付けるために残す。

use super::probe::Block;
use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store::{self, Lock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 残しておく起動の数。
const KEPT: usize = 50;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Boot {
    id: String,
    /// 名前ごとの、ファイルシステムの UUID。UUID の無いディスクは空の集合にする。
    names: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceNames(Vec<Boot>);

impl DeviceNames {
    /// いまの名前を加えて保存し、これまでの対応を返す。
    pub fn note(env: &Env, boot_id: &str, blocks: &[Block]) -> Outcome<Self> {
        let _lock = Lock::wait(&env.paths.run("device-names.lock"))?;
        let path = env.paths.var("device-names.json");
        // 読めなければ空にする。対応の分からない I/O エラーは、すべての HDD の兆候になる。
        let mut all: Self = store::load(&path).ok().flatten().unwrap_or_default();
        let before = all.clone();
        if !all.0.iter().any(|b| b.id == boot_id) {
            all.0.push(Boot { id: boot_id.to_string(), names: BTreeMap::new() });
        }
        let now = all.0.iter_mut().find(|b| b.id == boot_id).expect("いま加えた起動");
        for b in blocks {
            now.names.entry(b.name.clone()).or_default().extend(b.filesystems().iter().map(|f| f.uuid.clone()).filter(|u| !u.is_empty()));
        }
        let extra = all.0.len().saturating_sub(KEPT);
        all.0.drain(..extra);
        if all != before {
            store::save(&path, &all)?;
        }
        Ok(all)
    }

    /// その起動で、その名前が、この UUID の HDD だった可能性があるか。記録が無ければ、可能性があるとする。
    pub fn may_be(&self, boot_id: &str, name: &str, uuid: &str) -> bool {
        self.0.iter().find(|b| b.id == boot_id).and_then(|b| b.names.get(name)).is_none_or(|uuids| uuids.contains(uuid))
    }
}
