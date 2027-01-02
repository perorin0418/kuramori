//! /etc/fstab のうち、kuramori が書く部分。対応表から毎回作り直す（INV-0220）。

use crate::foundation::domain::port::{Cmd, Output};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::store;
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::domain::storage_layout::{LayoutEntry, StorageLayout};
use std::collections::BTreeMap;

pub const BEGIN: &str = "# kuramori-begin（この行から kuramori-end までは、kuramori が書き換えます）";
pub const END: &str = "# kuramori-end";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolRow {
    pub minfree: u64,
    pub read_only: bool,
}

pub fn mergerfs_options(minfree: u64, read_only: bool) -> String {
    let ro = if read_only { "ro," } else { "" };
    format!("{ro}cache.files=off,category.create=pfrd,func.getattr=newest,dropcacheonclose=false,minfreespace={minfree},fsname=pool")
}

fn block(env: &Env, layout: &StorageLayout, pool: Option<PoolRow>) -> String {
    let mut lines = vec![BEGIN.to_string()];
    for e in layout.entries.values() {
        lines.push(format!("UUID={} {} xfs defaults,noatime,nofail,x-systemd.device-timeout=60 0 0", e.uuid, e.mount));
    }
    if let Some(p) = pool {
        let branches: Vec<&str> =
            layout.entries.iter().filter(|(s, _)| s.is_data()).map(|(_, e)| e.mount.as_str()).collect();
        // 5 台のどれかがマウントされなければ、OS はプールをマウントしない（INV-0214）。
        let requires: String =
            layout.entries.values().map(|e| format!(",x-systemd.requires-mounts-for={}", e.mount)).collect();
        lines.push(format!(
            "{} {} mergerfs {},branches-mount-timeout=90,branches-mount-timeout-fail=true,nofail,x-systemd.mount-timeout=180{requires} 0 0",
            branches.join(":"),
            text(&env.paths.pool()),
            mergerfs_options(p.minfree, p.read_only)
        ));
    }
    lines.push(END.to_string());
    lines.join("\n") + "\n"
}

/// いま書かれている構成。対応表か構築の記録を読めない間、欠けを見分けるために使う。
pub fn saved(env: &Env) -> Outcome<Option<(StorageLayout, PoolRow)>> {
    let current = store::read_text(&env.paths.fstab())?.unwrap_or_default();
    let (mut entries, mut pool) = (BTreeMap::new(), None);
    let rows = current.lines().skip_while(|l| !l.starts_with("# kuramori-begin")).take_while(|l| !l.starts_with(END));
    for row in rows.filter(|l| !l.starts_with('#')) {
        let [source, mount, kind, options, ..] = row.split_whitespace().collect::<Vec<_>>()[..] else { continue };
        if kind == "mergerfs" {
            let minfree = options.split(',').find_map(|o| o.strip_prefix("minfreespace=")?.parse().ok());
            pool = minfree.map(|minfree| PoolRow { minfree, read_only: options.split(',').any(|o| o == "ro") });
        } else if let (Some(uuid), Some(slot)) = (source.strip_prefix("UUID="), mount.rsplit('/').next().and_then(DiskSlot::parse)) {
            entries.insert(slot, LayoutEntry { uuid: uuid.into(), mount: mount.into() });
        }
    }
    Ok(pool.map(|p| (StorageLayout { entries, ..Default::default() }, p)))
}

/// 人が書いた行を残し、kuramori の部分だけを入れ替える。
pub fn replace_block(current: &str, block: &str) -> String {
    let mut kept = String::new();
    let mut inside = false;
    for line in current.lines() {
        if line.starts_with("# kuramori-begin") {
            inside = true;
        } else if line.starts_with(END) {
            inside = false;
        } else if !inside {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept + block
}

/// 誤りが「デバイスが見つからない」だけか。findmnt は、nofail を付けた HDD でも、つながっていなければ誤りとする。
/// HDD が欠けたときこそ書き換えるので、これは誤りとしない。
fn only_unreachable(out: &Output) -> bool {
    let mut lines = out.stdout.lines().chain(out.stderr.lines()).filter(|l| l.contains("[E]") || l.contains(": parse error at line ")).peekable();
    lines.peek().is_some() && lines.all(|l| l.contains("[E] unreachable on boot required source:"))
}

/// 書き換えて検査する。誤りがあれば元の内容に戻す。
pub fn write(env: &Env, layout: &StorageLayout, pool: Option<PoolRow>) -> Outcome<()> {
    let path = env.paths.fstab();
    let current = store::read_text(&path)?.unwrap_or_default();
    let wanted = if layout.entries.is_empty() { String::new() } else { block(env, layout, pool) };
    let new = replace_block(&current, &wanted);
    if new == current {
        return Ok(());
    }
    store::backup(&path, &env.now())?;
    store::write_atomic(&path, new.as_bytes(), 0o644)?;
    let check = env.run(Cmd::new("findmnt", &["--verify", "--tab-file"]).arg(text(&path)));
    if let Err(detail) = match check {
        Ok(o) if o.ok() || only_unreachable(&o) => Ok(()),
        Ok(o) => Err(o.tail(20)),
        Err(p) => Err(p.to_string()),
    } {
        store::write_atomic(&path, current.as_bytes(), 0o644)?;
        return Err(Problem::new(
            format!("書き換えた /etc/fstab に誤りがあったので、元の内容に戻しました。\n{detail}"),
            "人が書いた行に誤りがないかを確認してください。",
        ));
    }
    env.must(Cmd::new("systemctl", &["daemon-reload"]))?;
    Ok(())
}
