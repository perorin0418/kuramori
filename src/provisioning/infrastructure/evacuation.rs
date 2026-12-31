//! 取り外すデータ用の HDD のファイルを、残りのデータ用にコピーする。元は、新しい構成の sync が成功するまで消さない。
//! 書き込む前に移動の一覧に記録し、一時の名前で書いて、一致を確かめてから名前を付ける。

use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::provisioning::domain::shared::{CarriedFile, TRASH_FOLDER};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, FileTimes};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, chown, lchown, symlink};
use std::path::{Path, PathBuf};

/// 書きかけのファイルの名前の後ろに付ける文字列。
pub const SUFFIX: &str = ".kuramori-moving";

/// 移さないもの（HDD ごとの管理用のファイル）。
fn is_own(name: &str) -> bool {
    name.starts_with(".kuramori-") || name.starts_with(".snapraid.content") || name == "lost+found"
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// HDD の最上位からの相対パス。
    pub path: String,
    /// コピー先の HDD のマウント先。
    pub to: PathBuf,
}

/// 移したファイルとシンボリックリンク（フォルダは含めない）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEvacuation {
    /// この一覧を作った構成の変更。前の変更の残りは、移動の完了の判定と元の削除に使わない。
    #[serde(default)]
    pub change: String,
    pub from: PathBuf,
    pub entries: Vec<Entry>,
}

fn manifest_path(env: &Env) -> PathBuf {
    env.paths.var("change-moves.json")
}

pub fn manifest(env: &Env) -> Outcome<Option<FileEvacuation>> {
    store::load(&manifest_path(env))
}

/// その変更の移動の一覧。
pub fn manifest_of(env: &Env, change: &str) -> Outcome<Option<FileEvacuation>> {
    Ok(manifest(env)?.filter(|m| m.change == change))
}

pub fn forget(env: &Env) -> Outcome<()> {
    store::remove(&manifest_path(env))
}

fn leftovers_path(env: &Env) -> PathBuf {
    env.paths.var("change-leftovers.json")
}

/// 中止で消せずに残したコピー。
pub fn leftovers(env: &Env) -> Outcome<Vec<FileEvacuation>> {
    Ok(store::load(&leftovers_path(env))?.unwrap_or_default())
}

fn removed_path(env: &Env) -> PathBuf {
    env.paths.var("change-removed.json")
}

/// その変更の中止で消したコピー（割り当て名とパス）。
pub fn removed_copies(env: &Env, change: &str) -> Outcome<BTreeSet<(String, String)>> {
    let all: Vec<(String, String, String)> = store::load(&removed_path(env))?.unwrap_or_default();
    Ok(all.into_iter().filter(|(c, _, _)| c == change).map(|(_, slot, path)| (slot, path)).collect())
}

/// 中止が終わった変更の消去記録を捨てる。ほかの変更の記録は残す。
pub fn forget_removed(env: &Env, change: &str) -> Outcome<()> {
    let mut all: Vec<(String, String, String)> = store::load(&removed_path(env))?.unwrap_or_default();
    all.retain(|(c, _, _)| c != change);
    if all.is_empty() { store::remove(&removed_path(env)) } else { store::save(&removed_path(env), &all) }
}

fn io(path: &Path, e: std::io::Error) -> Problem {
    Problem::new(format!("{} を扱えません: {e}", path.display()), "HDD の接続を確認してください。")
}

/// 移すファイルの相対パスと大きさ（同じ実体を指すハードリンクは 1 回だけ）。
pub fn files(from: &Path) -> Outcome<Vec<(String, u64)>> {
    let mut seen = BTreeSet::new();
    let mut found = vec![];
    for path in walk(from)? {
        let meta = fs::symlink_metadata(from.join(&path)).map_err(|e| io(from, e))?;
        if meta.is_file() && seen.insert((meta.dev(), meta.ino())) {
            found.push((path.to_string_lossy().into_owned(), meta.len()));
        }
    }
    Ok(found)
}

/// 一時の名前と同じ形のファイルがあれば、そのパス。
pub fn temporary_named(from: &Path) -> Outcome<Option<PathBuf>> {
    Ok(walk(from)?.into_iter().find(|p| p.to_string_lossy().ends_with(SUFFIX)).map(|p| from.join(p)))
}

/// 相対パスの一覧。親のフォルダが先に並ぶ。
fn walk(root: &Path) -> Outcome<Vec<PathBuf>> {
    let mut found = vec![];
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let at = root.join(&rel);
        let mut names: Vec<_> = fs::read_dir(&at).map_err(|e| io(&at, e))?.collect::<Result<_, _>>().map_err(|e| io(&at, e))?;
        names.sort_by_key(|e| e.file_name());
        for entry in names {
            if rel.as_os_str().is_empty() && is_own(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let child = rel.join(entry.file_name());
            if entry.file_type().map_err(|e| io(&at, e))?.is_dir() {
                stack.push(child.clone());
            }
            found.push(child);
        }
    }
    found.sort();
    Ok(found)
}

/// コピー先の候補（マウント先と、使ってよい空き）。
pub struct Target {
    pub mount: PathBuf,
    pub free: u64,
}

/// `from` の中身を `targets` にコピーする。途中で止まった後は、記録を読んで残りを続ける。
/// `stop` が true を返したら、そこで止めて失敗にする。
pub fn copy(env: &Env, change: &str, from: &Path, mut targets: Vec<Target>, stop: &dyn Fn() -> bool) -> Outcome<()> {
    let mine = |m: &FileEvacuation| m.change == change && m.from == from;
    if let Some(before) = manifest(env)?.filter(|m| !mine(m)) {
        keep_leftovers(env, before)?;
        forget(env)?;
    }
    let mut manifest = manifest(env)?.unwrap_or_else(|| FileEvacuation { change: change.into(), from: from.to_path_buf(), entries: vec![] });
    let done: BTreeMap<String, PathBuf> = manifest.entries.iter().map(|e| (e.path.clone(), e.to.clone())).collect();
    let mut links: BTreeMap<(u64, u64), PathBuf> = BTreeMap::new();
    let mut folders = vec![];
    for rel in walk(from)? {
        if stop() {
            return Err(Problem::new("中止の指示があったので、ファイルの移動を止めました。", ""));
        }
        let source = from.join(&rel);
        let meta = fs::symlink_metadata(&source).map_err(|e| io(&source, e))?;
        let name = rel.to_string_lossy().into_owned();
        if meta.is_dir() {
            folders.push((rel, meta));
            continue;
        }
        let file = meta.is_file();
        let identity = (meta.dev(), meta.ino());
        if let Some(mount) = done.get(&name) {
            let dest = mount.join(&rel);
            if exists(&dest) {
                links.insert(identity, dest);
                continue;
            }
        }
        // 同じ実体を指すハードリンクは、コピー先でもハードリンクにする。
        let linked = links.get(&identity).filter(|_| meta.nlink() > 1).cloned();
        let size = if file && linked.is_none() { meta.len() } else { 0 };
        let mount = match &linked {
            Some(first) => targets.iter().find(|t| first.starts_with(&t.mount)).map(|t| t.mount.clone()),
            None => done.get(&name).cloned().or_else(|| {
                targets
                    .iter()
                    .filter(|t| t.free >= size && !exists(&t.mount.join(&rel)))
                    .max_by_key(|t| t.free)
                    .map(|t| t.mount.clone())
            }),
        }
        .ok_or_else(|| Problem::new(format!("{name} を置ける空きのある HDD がありません。"), "ファイルを削除するか、データ用の HDD か SSD を追加してください。"))?;
        if let Some(t) = targets.iter_mut().find(|t| t.mount == mount) {
            t.free = t.free.saturating_sub(size);
        }
        let dest = mount.join(&rel);
        if exists(&dest) {
            return Err(Problem::new(format!("コピー先に {name} が既にあるので、上書きせずに止めました。"), "一方のファイルを別の名前にしてください。"));
        }
        parents(from, &mount, &rel)?;
        if !done.contains_key(&name) {
            manifest.entries.push(Entry { path: name, to: mount.clone() });
            store::save(&manifest_path(env), &manifest)?;
        }
        let temporary = PathBuf::from(format!("{}{SUFFIX}", dest.display()));
        let _ = fs::remove_file(&temporary);
        if let Some(first) = linked {
            fs::hard_link(&first, &dest).map_err(|e| io(&dest, e))?;
        } else if file {
            fs::copy(&source, &temporary).map_err(|e| io(&dest, e))?;
            let written = File::options().write(true).open(&temporary);
            // 読み取り専用のファイルは、書き込みで開けないので、所有者と権限はコピーで引き継ぐ。
            if let Ok(f) = &written {
                f.sync_all().map_err(|e| io(&dest, e))?;
            }
            env.exec.copied(&temporary);
            if !same_content(&source, &temporary)? {
                return Err(Problem::new(format!("{} のコピーが元と一致しません。", rel.display()), "HDD の状態を確認してください。"));
            }
            let _ = chown(&temporary, Some(meta.uid()), Some(meta.gid()));
            stamp(&temporary, &meta)?;
            fs::rename(&temporary, &dest).map_err(|e| io(&dest, e))?;
            if rel.starts_with(TRASH_FOLDER) {
                carry(env, from, &mount, &rel, &meta, &dest)?;
            }
            links.insert(identity, dest);
        } else {
            let target = fs::read_link(&source).map_err(|e| io(&source, e))?;
            symlink(target, &dest).map_err(|e| io(&dest, e))?;
            let _ = lchown(&dest, Some(meta.uid()), Some(meta.gid()));
        }
    }
    // 空のフォルダも移し、属性は中身を置いた後に合わせる。
    for (rel, meta) in folders.into_iter().rev() {
        let holders: Vec<PathBuf> =
            targets.iter().map(|t| t.mount.clone()).filter(|m| m.join(&rel).is_dir()).collect();
        let holders = if holders.is_empty() {
            let Some(best) = targets.iter().max_by_key(|t| t.free) else { continue };
            parents(from, &best.mount, &rel)?;
            make_folder(&best.mount.join(&rel), &meta)?;
            vec![best.mount.clone()]
        } else {
            holders
        };
        for mount in holders {
            stamp(&mount.join(&rel), &meta)?;
        }
    }
    Ok(())
}

/// ごみ箱のファイルは、移した日時を引き継げるように記録する。
fn carry(env: &Env, from: &Path, to: &Path, rel: &Path, source: &fs::Metadata, dest: &Path) -> Outcome<()> {
    let store_path = env.paths.var("trash-carry.json");
    let mut all: Vec<CarriedFile> = store::load(&store_path)?.unwrap_or_default();
    let slot = |mount: &Path| mount.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let path = rel.to_string_lossy().into_owned();
    let written = fs::symlink_metadata(dest).map_err(|e| io(dest, e))?;
    let mut source_moved = source.atime().max(source.ctime());
    // まだ引き継いでいないコピーを、もう一度移すときは、元の日時を保つ。
    if let Some(before) = all.iter().find(|c| c.to == slot(from) && c.path == path && c.inode == source.ino() && source_moved <= c.copied) {
        source_moved = before.source_moved;
    }
    all.retain(|c| !(c.path == path && (c.to == slot(from) || c.to == slot(to))));
    all.push(CarriedFile {
        path,
        from: slot(from),
        to: slot(to),
        inode: written.ino(),
        size: written.size(),
        modified: written.mtime(),
        source_moved,
        copied: written.atime().max(written.ctime()),
    });
    store::save(&store_path, &all)
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn make_folder(path: &Path, meta: &fs::Metadata) -> Outcome<()> {
    if !path.is_dir() {
        fs::create_dir(path).map_err(|e| io(path, e))?;
        let _ = chown(path, Some(meta.uid()), Some(meta.gid()));
        fs::set_permissions(path, meta.permissions()).map_err(|e| io(path, e))?;
    }
    Ok(())
}

/// コピー先に、元と同じ属性の親のフォルダを作る。
fn parents(from: &Path, mount: &Path, rel: &Path) -> Outcome<()> {
    let mut chain: Vec<&Path> = rel.ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()).collect();
    chain.reverse();
    for folder in chain {
        let meta = fs::metadata(from.join(folder)).map_err(|e| io(from, e))?;
        make_folder(&mount.join(folder), &meta)?;
    }
    Ok(())
}

/// 更新日時を元に合わせる。
fn stamp(path: &Path, meta: &fs::Metadata) -> Outcome<()> {
    let modified = meta.modified().map_err(|e| io(path, e))?;
    File::open(path).and_then(|f| f.set_times(FileTimes::new().set_modified(modified))).map_err(|e| io(path, e))
}

fn same_content(a: &Path, b: &Path) -> Outcome<bool> {
    let mut one = File::open(a).map_err(|e| io(a, e))?;
    let mut two = File::open(b).map_err(|e| io(b, e))?;
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = one.read(&mut x).map_err(|e| io(a, e))?;
        if n == 0 {
            return Ok(two.read(&mut y).map_err(|e| io(b, e))? == 0);
        }
        if two.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// 移したファイルの元を消す。コピー先が無いものは消さない。
pub fn remove_originals(env: &Env, change: &str) -> Outcome<()> {
    let Some(manifest) = manifest_of(env, change)? else { return Ok(()) };
    for e in &manifest.entries {
        let source = manifest.from.join(&e.path);
        if exists(&e.to.join(&e.path)) && exists(&source) {
            fs::remove_file(&source).map_err(|x| io(&source, x))?;
        }
    }
    forget(env)
}

/// 中止したときに、コピーしたものと書きかけを消す。元が読めて内容が一致するコピーだけを消し、
/// ほかは残りの一覧に記録して、後でもう一度調べる。
pub fn remove_copies(env: &Env, mounted: &dyn Fn(&Path) -> bool) -> Outcome<()> {
    if let Some(current) = manifest(env)? {
        keep_leftovers(env, current)?;
        forget(env)?;
    }
    let mut removed: Vec<(String, String, String)> = store::load(&removed_path(env))?.unwrap_or_default();
    let mut all = leftovers(env)?;
    for moves in &mut all {
        let mut left = vec![];
        for e in std::mem::take(&mut moves.entries) {
            if !mounted(&e.to) {
                left.push(e);
                continue;
            }
            let copy = e.to.join(&e.path);
            let temporary = PathBuf::from(format!("{}{SUFFIX}", copy.display()));
            // 同じ名前のフォルダは、書きかけではないので消さない。
            if exists(&temporary) && !temporary.is_dir() {
                fs::remove_file(&temporary).map_err(|x| io(&temporary, x))?;
            }
            let Ok(meta) = fs::symlink_metadata(&copy) else { continue };
            if meta.is_dir() {
                continue;
            }
            if !(mounted(&moves.from) && identical(&moves.from.join(&e.path), &copy)) {
                left.push(e);
                continue;
            }
            // 消した記録を先に残す。電源が切れても、削除の件数から除ける。
            let slot = e.to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let record = (moves.change.clone(), slot, e.path.clone());
            if !removed.contains(&record) {
                removed.push(record);
            }
            store::save(&removed_path(env), &removed)?;
            fs::remove_file(&copy).map_err(|x| io(&copy, x))?;
        }
        moves.entries = left;
    }
    all.retain(|m| !m.entries.is_empty());
    save_leftovers(env, &all)
}

fn keep_leftovers(env: &Env, moves: FileEvacuation) -> Outcome<()> {
    let mut all = leftovers(env)?;
    all.retain(|m| m.change != moves.change || m.from != moves.from);
    if !moves.entries.is_empty() {
        all.push(moves);
    }
    save_leftovers(env, &all)
}

fn save_leftovers(env: &Env, all: &[FileEvacuation]) -> Outcome<()> {
    if all.is_empty() { store::remove(&leftovers_path(env)) } else { store::save(&leftovers_path(env), &all) }
}

fn identical(source: &Path, copy: &Path) -> bool {
    let (Ok(a), Ok(b)) = (fs::symlink_metadata(source), fs::symlink_metadata(copy)) else { return false };
    if a.is_symlink() || b.is_symlink() {
        return matches!((fs::read_link(source), fs::read_link(copy)), (Ok(x), Ok(y)) if x == y);
    }
    a.is_file() && b.is_file() && same_content(source, copy).unwrap_or(false)
}
