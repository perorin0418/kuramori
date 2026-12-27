//! 最後の sync から後の、削除と書き換えの一覧。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Removed,
    Updated,
}

/// 変更の 1 件。どの HDD にあったかも持つ。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Change {
    pub kind: ChangeKind,
    pub disk: String,
    pub path: String,
}

/// 変更の種類とパスの組の一覧。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet(pub BTreeSet<(ChangeKind, String)>);

impl ChangeSet {
    pub fn new(changes: &[Change]) -> Self {
        Self(changes.iter().map(|c| (c.kind, c.path.clone())).collect())
    }

    pub fn paths(&self, kind: ChangeKind) -> Vec<String> {
        self.0.iter().filter(|(k, _)| *k == kind).map(|(_, p)| p.clone()).collect()
    }

    /// 確認した一覧に無いもの（INV-0305）。書き換えとして確認したファイルの削除も、無いものとして扱う。
    pub fn missing_from(&self, confirmed: &ChangeSet) -> Vec<String> {
        self.0.difference(&confirmed.0).map(|(_, p)| p.clone()).collect()
    }

    /// 削除と書き換えが、すべてそのフォルダの中か。
    pub fn is_only_under(&self, folders: &[String]) -> bool {
        self.0.iter().all(|(_, p)| folders.iter().any(|f| p.strip_prefix(f.as_str()).is_some_and(|r| r.starts_with('/'))))
    }

    pub fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for (kind, path) in &self.0 {
            hash.update(format!("{kind:?}\0{path}\0"));
        }
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}
