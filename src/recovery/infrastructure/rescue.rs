//! 復元で動かす SnapRAID と、復元したファイルの見分け・所有者の設定。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::protection::application::parity_state;
use crate::protection::infrastructure::snapraid::{self, Report};
use crate::recovery::domain::recovery_run::{FileMark, Target, TargetState};
use crate::recovery::domain::shared::DiskSlot;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

/// 1 回のコマンドに渡すファイルの数。引数の長さの上限を超えないようにする。
const CHUNK: usize = 200;

pub fn at(env: &Env, disk: &str, path: &str) -> PathBuf {
    env.paths.disk(disk).join(path)
}

fn mark(env: &Env, t: &Target) -> Option<FileMark> {
    let m = fs::symlink_metadata(at(env, &t.disk, &t.path)).ok()?;
    Some(FileMark { inode: m.ino(), changed_at: (m.ctime(), m.ctime_nsec()), size: m.size() })
}

/// 書き込みが終わった直後に、対象のパスに残っているものを覚える。自分（root）が持ち主のファイルだけを、書きかけとみなす。
/// 始める前から人のファイルがあった対象は、書いていないので覚えない。
pub fn note_partials(env: &Env, targets: &mut [Target]) {
    let own = fs::metadata(env.paths.var("recovery.json")).map(|m| m.uid()).ok();
    for t in targets.iter_mut().filter(|t| t.was_written()) {
        let owner = fs::symlink_metadata(at(env, &t.disk, &t.path)).map(|m| m.uid()).ok();
        t.partial = if owner == own { mark(env, t) } else { None };
    }
}

/// 書き込む前に、対象のパスを空ける。書きかけのファイルは消し、ほかのファイルがあれば復元できないものとする。
pub fn clear_way(env: &Env, targets: &mut [Target]) -> Outcome<()> {
    for t in targets.iter_mut() {
        // 検証した後に無くなったファイルを、復元できたことにしない。
        if t.state == TargetState::Verified {
            if fs::symlink_metadata(at(env, &t.disk, &t.path)).is_ok() {
                continue;
            }
            t.state = TargetState::Pending;
        }
        let path = at(env, &t.disk, &t.path);
        if t.partial.is_some() && mark(env, t) == t.partial {
            fs::remove_file(&path)
                .map_err(|e| Problem::new(format!("書きかけのファイル {} を消せません: {e}", path.display()), "HDD の接続を確認してください。"))?;
        }
        t.partial = None;
        let taken = crate::inventory::application::inventory::Inventory::new(env.clone())
            .data_slots()
            .iter()
            .any(|d| fs::symlink_metadata(at(env, &d.name(), &t.path)).is_ok());
        t.state = if taken { TargetState::Lost("同じ名前のファイルが、後から作られています".into()) } else { TargetState::Pending };
    }
    Ok(())
}

/// 復元で新しくできるフォルダ。
pub fn missing_folders(env: &Env, targets: &[Target]) -> Vec<(String, String)> {
    let mut all = BTreeSet::new();
    for t in targets.iter().filter(|t| t.state == TargetState::Pending) {
        let mut folder = t.path.as_str();
        while let Some((parent, _)) = folder.rsplit_once('/') {
            if !at(env, &t.disk, parent).exists() {
                all.insert((t.disk.clone(), parent.to_string()));
            }
            folder = parent;
        }
    }
    all.into_iter().collect()
}

/// HDD ごとに分けた、まだ済んでいない対象の番号。
fn chunks(targets: &[Target]) -> Vec<(String, Vec<usize>)> {
    let mut by_disk: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, t) in targets.iter().enumerate().filter(|(_, t)| t.state == TargetState::Pending) {
        by_disk.entry(t.disk.clone()).or_default().push(i);
    }
    by_disk.into_iter().flat_map(|(d, all)| all.chunks(CHUNK).map(|c| (d.clone(), c.to_vec())).collect::<Vec<_>>()).collect()
}

fn command(options: &[&str], disk: &str, targets: &[Target], chosen: &[usize], what: &str) -> Vec<String> {
    let mut args = snapraid::args(options);
    args.extend(["-d".to_string(), disk.to_string()]);
    for i in chosen {
        args.extend(["-f".to_string(), snapraid::filter(&targets[*i].path)]);
    }
    args.push(what.into());
    args
}

/// 無いファイルだけを、元の HDD の元のパスに復元し、すべてを検証する（INV-0403・INV-0404）。
pub fn restore_files(env: &Env, targets: &mut [Target]) -> Outcome<()> {
    let work = chunks(targets);
    for (disk, chosen) in &work {
        // 復元できないファイルがあっても続ける。結果は、次の検証で決める。
        snapraid::run(env, &command(&["-m"], disk, targets, chosen, "fix"))?;
    }
    for disk in work.iter().map(|(d, _)| d).collect::<BTreeSet<_>>() {
        flush(env, disk)?;
    }
    for (disk, chosen) in &work {
        let report = snapraid::run(env, &command(&["-a"], disk, targets, chosen, "check"))?;
        require_complete(&report)?;
        let bad = report.damaged();
        let known = chosen.iter().any(|i| bad.contains(&(disk.clone(), targets[*i].path.clone())));
        for i in chosen {
            let t = &targets[*i];
            let here = fs::symlink_metadata(at(env, disk, &t.path)).is_ok();
            let good = here && (report.ok() || (known && !bad.contains(&(disk.clone(), t.path.clone()))));
            targets[*i].state = if good { TargetState::Verified } else { TargetState::Lost(String::new()) };
        }
    }
    Ok(())
}

/// 書いた内容を HDD に書き終える。検証はメモリに残った内容を読むので、先に終えておかないと、
/// 結果を保存した後の電源断で、検証したはずのファイルが失われる（INV-0404）。
pub fn flush(env: &Env, disk: &str) -> Outcome<()> {
    env.must(Cmd::new("sync", &["--file-system", &text(&env.paths.disk(disk))]).timeout(0)).map(|_| ())
}

/// 途中で止まった検証では、残りのファイルが正しいかを決められない。中断として扱い、すべてを未検証のまま残す（INV-0404）。
fn require_complete(checked: &Report) -> Outcome<()> {
    if checked.is_complete() {
        return Ok(());
    }
    let p = checked.failure("check");
    Err(Problem::new(format!("検証が途中で止まったので、復元できたかを確かめられません。{}", p.cause), p.next))
}

/// 直した結果と検証の結果から、復元できなかったファイルを返す。
fn leftover(fixed: &Report, checked: &Report, what: &str, of: impl Fn(&str) -> bool) -> Outcome<Vec<String>> {
    if checked.ok() {
        return Ok(vec![]);
    }
    require_complete(checked)?;
    let files: BTreeSet<String> =
        fixed.unrecoverable().into_iter().chain(checked.damaged()).filter(|(d, _)| of(d)).map(|(_, p)| p).collect();
    if files.is_empty() { Err(checked.failure(what)) } else { Ok(files.into_iter().collect()) }
}

pub fn restore_disk(env: &Env, slot: DiskSlot) -> Outcome<Vec<String>> {
    let name = slot.name();
    let fixed = snapraid::run(env, &snapraid::args(&["-d", &name, "fix"]))?;
    flush(env, &name)?;
    let checked = snapraid::run(env, &snapraid::args(&["-d", &name, "-a", "check"]))?;
    leftover(&fixed, &checked, "check", |d| d == name)
}

pub fn rebuild_parity(env: &Env, slot: DiskSlot) -> Outcome<Vec<String>> {
    let fixed = parity_state::rebuild(env, &[slot])?;
    flush(env, &slot.name())?;
    let checked = parity_state::check(env, &[slot])?;
    leftover(&fixed, &checked, "check", |_| true)
}

/// SnapRAID は所有者を保存しないので、復元したものの所有者をプールの所有者にする。
pub fn set_owner(env: &Env, owner: &str, paths: &[PathBuf]) -> Outcome<()> {
    for chunk in paths.chunks(CHUNK) {
        let mut cmd = Cmd::new("chown", &["--no-dereference", &format!("{owner}:"), "--"]);
        for p in chunk {
            cmd = cmd.arg(text(p));
        }
        env.must(cmd)?;
    }
    Ok(())
}

pub fn set_owner_of_disk(env: &Env, owner: &str, slot: DiskSlot) -> Outcome<()> {
    let disk = text(&env.paths.disk(&slot.name()));
    env.must(Cmd::new("chown", &["--recursive", "--no-dereference", &format!("{owner}:"), "--", &disk]).timeout(0)).map(|_| ())
}
