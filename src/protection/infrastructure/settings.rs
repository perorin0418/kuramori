//! 件数の上限の保存先（/etc/kuramori/config.toml）。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::protection::domain::change_limit::ChangeLimit;

/// 読めなければ Err。最初の値に戻して続けることはしない。
pub fn load(env: &Env) -> Outcome<ChangeLimit> {
    let path = env.paths.etc("config.toml");
    match store::read_text(&path)? {
        None => Ok(ChangeLimit::default()),
        Some(t) => toml::from_str(&t).map_err(|e| store::broken(&path, e.message())),
    }
}

pub fn save(env: &Env, limit: &ChangeLimit) -> Outcome<()> {
    let body = toml::to_string_pretty(limit).expect("TOML にできる型");
    let text = format!("# kuramori の設定。件数の上限は、画面の「設定」で変えてください。\n{body}");
    store::write_atomic(&env.paths.etc("config.toml"), text.as_bytes(), 0o644)
}
