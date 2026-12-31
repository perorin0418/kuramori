//! /etc/snapraid.conf。対応表から作る。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::store;
use crate::inventory::infrastructure::probe::REGISTER_COPY;
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::domain::storage_layout::{MOVING_PATTERN, StorageLayout};

/// 取り外すデータ用の代わりに指す、空のフォルダ。
const EMPTIED: &str = "/var/lib/kuramori/emptied-disk";

/// 中止を待つ間、追加しようとしたデータ用の代わりに指す、番兵ファイルの写しを置くフォルダ。
const KEPT: &str = "/var/lib/kuramori/kept-disk";

pub fn kept_folder(env: &Env) -> std::path::PathBuf {
    env.paths.at(KEPT)
}

pub fn render(env: &Env, layout: &StorageLayout) -> String {
    let at = |slot: &DiskSlot| layout.entries.get(slot).map(|e| e.mount.clone()).unwrap_or_default();
    let mut lines = vec![
        "# kuramori が対応表から作ったファイルです。手で書き換えても、次に作り直すと消えます。".to_string(),
    ];
    // レベル 1 は parity、レベル n は n-parity。ファイル名はレベルによらず同じにして、番号の付け替えをマウント先の変更だけで済ませる。
    for slot in layout.entries.keys().filter(|s| s.is_parity()) {
        let key = match slot.number() {
            1 => "parity".to_string(),
            n => format!("{n}-parity"),
        };
        lines.push(format!("{key} {}/snapraid.parity", at(slot)));
    }
    lines.push(format!("content {}", text(&env.paths.at("/var/lib/snapraid/snapraid.content"))));
    lines.extend(layout.content_slots().iter().map(|s| format!("content {}/.snapraid.content", at(s))));
    let emptied = text(&env.paths.at(if layout.kept { KEPT } else { EMPTIED }));
    for slot in layout.entries.keys().filter(|s| s.is_data()) {
        let path = if Some(*slot) == layout.emptied { emptied.clone() } else { at(slot) };
        lines.push(format!("data {slot} {path}/"));
    }
    lines.push(format!("exclude /{REGISTER_COPY}"));
    for pattern in ["*.unrecoverable", "*.partial", "/lost+found/", ".Trash-*/", ".DS_Store", "Thumbs.db"] {
        lines.push(format!("exclude {pattern}"));
    }
    if layout.evacuating {
        lines.push(format!("exclude {MOVING_PATTERN}"));
    }
    lines.push("autosave 500".into());
    lines.join("\n") + "\n"
}

pub fn write(env: &Env, layout: &StorageLayout) -> Outcome<()> {
    let path = env.paths.snapraid_conf();
    let new = render(env, layout);
    let folder = env.paths.at("/var/lib/snapraid");
    std::fs::create_dir_all(&folder).map_err(|e| store::broken(&folder, &e.to_string()))?;
    if layout.emptied.is_some() && !layout.kept {
        let empty = env.paths.at(EMPTIED);
        std::fs::create_dir_all(&empty).map_err(|e| store::broken(&empty, &e.to_string()))?;
    }
    let current = store::read_text(&path)?;
    if current.as_deref() == Some(new.as_str()) {
        return Ok(());
    }
    store::backup(&path, &env.now())?;
    store::write_atomic(&path, new.as_bytes(), 0o644)?;
    let Err(detail) = check(env, &text(&path)) else { return Ok(()) };
    match current {
        Some(before) => store::write_atomic(&path, before.as_bytes(), 0o644)?,
        None => store::remove(&path)?,
    }
    Err(Problem::new(
        format!("書き換えた /etc/snapraid.conf に誤りがあったので、元の内容に戻しました。\n{detail}"),
        "上の内容を控えて、kuramori の配布元に報告してください。",
    ))
}

/// SnapRAID に読ませて検査する。誤りには、設定ファイルのパスが付く。ほかの理由の失敗は、設定の誤りとしない。
fn check(env: &Env, path: &str) -> Result<(), String> {
    let out = env.run(Cmd::new("snapraid", &["-c", path, "status"])).map_err(|p| p.to_string())?;
    if !out.ok() && format!("{}{}", out.stdout, out.stderr).contains(path) { Err(out.tail(5)) } else { Ok(()) }
}
