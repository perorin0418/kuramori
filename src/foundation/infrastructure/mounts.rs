//! いまのマウントの一覧。

use super::env::Env;
use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub target: String,
    pub source: String,
    pub fstype: String,
    pub uuid: String,
    pub options: String,
}

impl Mount {
    pub fn is_read_only(&self) -> bool {
        self.options.split(',').any(|o| o == "ro")
    }
}

/// 一覧を得られなければ Err。「マウントされていない」とは区別する。
pub fn list(env: &Env) -> Outcome<Vec<Mount>> {
    let out = env.must(Cmd::new("findmnt", &["--json", "--list", "--output", "TARGET,SOURCE,FSTYPE,UUID,OPTIONS"]))?;
    let v: Value = serde_json::from_str(&out.stdout)
        .map_err(|e| Problem::new(format!("findmnt の出力を読めません: {e}"), "もう一度試してください。"))?;
    let text = |m: &Value, key: &str| m[key].as_str().unwrap_or_default().to_string();
    Ok(v["filesystems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| Mount {
            target: text(m, "target"),
            source: text(m, "source"),
            fstype: text(m, "fstype"),
            uuid: text(m, "uuid").to_lowercase(),
            options: text(m, "options"),
        })
        .collect())
}

/// 同じ場所に重なっていれば、いちばん上（最後）のもの。
pub fn at<'a>(mounts: &'a [Mount], target: &str) -> Option<&'a Mount> {
    mounts.iter().rev().find(|m| m.target == target)
}
