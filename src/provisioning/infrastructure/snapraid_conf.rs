//! /etc/snapraid.conf。対応表から作る。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::store;
use crate::inventory::infrastructure::probe::REGISTER_COPY;
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::domain::storage_layout::StorageLayout;

pub fn render(env: &Env, layout: &StorageLayout) -> String {
    let at = |slot: &DiskSlot| layout.entries.get(slot).map(|e| e.mount.clone()).unwrap_or_default();
    let mut lines = vec![
        "# kuramori が対応表から作ったファイルです。手で書き換えても、次に作り直すと消えます。".to_string(),
        format!("parity {}/snapraid.parity", at(&DiskSlot::Parity1)),
        format!("content {}", text(&env.paths.at("/var/lib/snapraid/snapraid.content"))),
        format!("content {}/.snapraid.content", at(&DiskSlot::D1)),
        format!("content {}/.snapraid.content", at(&DiskSlot::D2)),
    ];
    lines.extend(DiskSlot::DATA.iter().map(|s| format!("data {s} {}/", at(s))));
    lines.push(format!("exclude /{REGISTER_COPY}"));
    for pattern in ["*.unrecoverable", "*.partial", "/lost+found/", ".Trash-*/", ".DS_Store", "Thumbs.db"] {
        lines.push(format!("exclude {pattern}"));
    }
    lines.push("autosave 500".into());
    lines.join("\n") + "\n"
}

pub fn write(env: &Env, layout: &StorageLayout) -> Outcome<()> {
    let path = env.paths.snapraid_conf();
    let new = render(env, layout);
    if store::read_text(&path)?.as_deref() != Some(new.as_str()) {
        store::backup(&path, &env.now())?;
        store::write_atomic(&path, new.as_bytes(), 0o644)?;
    }
    let folder = env.paths.at("/var/lib/snapraid");
    std::fs::create_dir_all(&folder).map_err(|e| store::broken(&folder, &e.to_string()))
}
