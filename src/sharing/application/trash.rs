//! ごみ箱の中で初めて見た日時の記録と、古いファイルの削除。

use super::sharing::{OWNER, Sharing};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::journal::application::journal::{Ending, Journal, OpenRun};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::shared::CarriedFile;
use crate::provisioning::domain::storage_layout::StorageLayout;
use crate::provisioning::domain::storage_pool::PoolState;
use crate::sharing::domain::trash_bin::{Carried, FOLDER, TrashedFile};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// 1 回の実行で消したもの。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Purged {
    pub deleted: Vec<String>,
    pub failed: Vec<String>,
    /// ファイルを消した後の、記録か保存の失敗。
    pub trouble: Option<Problem>,
}

type Records = BTreeMap<String, TrashedFile>;

/// 1 台の HDD のごみ箱を調べるときの条件。
struct Walk<'a> {
    now: Timestamp,
    /// 消してよいなら、「これより前に移したファイルだけ」を表す日時。
    basis: Option<&'a Timestamp>,
    uuid: &'a str,
    old: &'a Records,
    /// ほかの HDD から移してきて、まだ日時を引き継いでいないファイル。キーは old と同じ形。
    carried: &'a BTreeMap<String, (CarriedFile, Carried)>,
    applied: Vec<String>,
    new: Records,
    done: Purged,
    /// 最初の 1 件を消す前に呼ぶ。
    before_delete: &'a mut dyn FnMut() -> Outcome<()>,
}

impl Walk<'_> {
    fn folder(&mut self, folder: &Path, relative: &str) {
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.done.failed.push(format!("{relative}: {e}"));
                // 読めないフォルダの記録は、残しておく。
                let prefix = format!("{}/{relative}/", self.uuid);
                self.new.extend(self.old.iter().filter(|(k, _)| k.starts_with(&prefix)).map(|(k, v)| (k.clone(), v.clone())));
                return;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = format!("{relative}/{}", entry.file_name().to_string_lossy());
            let key = format!("{}/{name}", self.uuid);
            let Ok(meta) = fs::symlink_metadata(&path) else {
                if let Some(kept) = self.old.get(&key) {
                    self.new.insert(key, kept.clone());
                }
                continue;
            };
            if meta.is_dir() {
                let deleted = self.done.deleted.len();
                self.folder(&path, &name);
                // 中身を消して空になったフォルダだけを消す。空でなければ、消せずに残る。
                // ほかの空のフォルダは消さない。Samba が移し先に作った直後に消すと、移せずに完全に消える。
                if self.done.deleted.len() > deleted {
                    let _ = fs::remove_dir(&path);
                }
                continue;
            }
            let mut record = self
                .old
                .get(&key)
                .filter(|r| r.is_same(meta.ino(), meta.size(), meta.mtime()))
                .cloned()
                .unwrap_or_else(|| TrashedFile {
                    inode: meta.ino(),
                    size: meta.size(),
                    modified: meta.mtime(),
                    first_seen: self.now,
                    carried: None,
                });
            if let Some((c, dates)) = self.carried.get(&key)
                && record.is_same(c.inode, c.size, c.modified) {
                    record.carried = Some(dates.clone());
                    self.applied.push(key.clone());
                }
            let moved = Timestamp::from_micros(meta.atime().max(meta.ctime()).saturating_mul(1_000_000), &self.now);
            let due = self.basis.is_some_and(|basis| moved.is_some_and(|m| record.is_due(&m, &self.now, basis)));
            if due {
                let removed = (self.before_delete)().map_err(|p| p.to_string()).and_then(|()| fs::remove_file(&path).map_err(|e| e.to_string()));
                match removed {
                    Ok(()) => {
                        self.done.deleted.push(name);
                        continue;
                    }
                    Err(e) => self.done.failed.push(format!("{name}: {e}")),
                }
            }
            self.new.insert(key, record);
        }
    }
}

#[derive(Clone)]
pub struct Trash {
    env: Env,
    pool: Pool,
    sharing: Sharing,
    journal: Journal,
}

impl Trash {
    pub fn new(env: Env) -> Self {
        Self { pool: Pool::new(env.clone()), sharing: Sharing::new(env.clone()), journal: Journal::new(env.clone()), env }
    }

    /// 初めて見た日時を記録し、`basis` があれば、30 日を過ぎたファイルを消す。
    /// ファイルは、プール（mergerfs）の番号が再起動で変わることがあるので、HDD ごとに調べる。
    pub fn purge(&self, basis: Option<&Timestamp>) -> Outcome<Purged> {
        if !self.sharing.state()?.enabled {
            return Ok(Purged::default());
        }
        let _lock = store::Lock::wait(&self.env.paths.run("trash.lock"))?;
        let path = self.env.paths.var("trash.json");
        let old: Records = store::load(&path)?.unwrap_or_default();
        let writable = self.pool.state()? == PoolState::ReadWrite;
        let (layout, states) = (self.pool.layout()?, self.pool.states()?);
        let carry_path = self.env.paths.var("trash-carry.json");
        let pending: Vec<CarriedFile> = store::load(&carry_path)?.unwrap_or_default();
        // 構成の変更の間は、移している途中なので、日時をまだ引き継がず、無くなったファイルの記録も捨てない。
        let changing = self.pool.is_changing_layout()?;
        let carried = if changing { BTreeMap::new() } else { self.carried(&pending, &old, &layout) };
        let mut applied = vec![];
        let mut records = old.clone();
        let mut done = Purged::default();
        let mut run = None;
        let mut begin = || -> Outcome<()> {
            if run.is_none() {
                run = Some(self.journal.begin(OWNER, OperationKind::TrashPurge, FOLDER, "")?);
            }
            Ok(())
        };
        for slot in self.pool.data_slots() {
            let ready = states.iter().any(|(s, st)| *s == slot && st.is_ready());
            let Some(entry) = layout.entries.get(&slot).filter(|_| ready) else { continue };
            let mut walk = Walk {
                now: self.env.now(),
                basis: basis.filter(|_| writable),
                uuid: &entry.uuid,
                old: &old,
                carried: &carried,
                applied: vec![],
                new: Records::new(),
                done: Purged::default(),
                before_delete: &mut begin,
            };
            walk.folder(&self.env.paths.disk(&slot.name()).join(FOLDER), FOLDER);
            let prefix = format!("{}/", entry.uuid);
            records.retain(|k, _| !k.starts_with(&prefix));
            records.extend(walk.new);
            applied.extend(walk.applied);
            done.deleted.extend(walk.done.deleted);
            done.failed.extend(walk.done.failed);
        }
        if changing {
            for (k, v) in &old {
                records.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        // 消した後の保存に失敗しても、何を消したかは残るように、先に記録する。
        // 交換した HDD の記録は捨てる。
        records.retain(|k, _| layout.entries.values().any(|e| k.starts_with(&format!("{}/", e.uuid))));
        if let Err(p) = self.record(run, &done).and_then(|()| store::save(&path, &records)) {
            if done.deleted.is_empty() {
                return Err(p);
            }
            done.trouble = Some(p);
        } else if !changing && !pending.is_empty() {
            // 元の HDD の記録はここで捨てるので、引き継ぐ日時が確定したものは、移した日時として残す。
            let left: Vec<CarriedFile> = pending
                .iter()
                .filter_map(|c| {
                    let (_, e) = layout.entries.iter().find(|(s, _)| s.name() == c.to)?;
                    let key = format!("{}/{}", e.uuid, c.path);
                    let mut left = c.clone();
                    if let Some((_, dates)) = carried.get(&key) {
                        left.source_moved = dates.moved.millis_since(&Timestamp::from_micros(0, &dates.moved).unwrap_or(dates.moved)) / 1000;
                    }
                    (!applied.contains(&key)).then_some(left)
                })
                .collect();
            store::save(&carry_path, &left)?;
        }
        Ok(done)
    }

    /// 引き継ぐ日時。元の HDD の記録があれば、そこで初めて見た日時も使う。
    fn carried(&self, pending: &[CarriedFile], old: &Records, layout: &StorageLayout) -> BTreeMap<String, (CarriedFile, Carried)> {
        let now = self.env.now();
        let at = |seconds: i64| Timestamp::from_micros(seconds.saturating_mul(1_000_000), &now).unwrap_or(now);
        let mut found = BTreeMap::new();
        for c in pending {
            let Some((_, to)) = layout.entries.iter().find(|(s, _)| s.name() == c.to) else { continue };
            // 外した HDD の UUID は対応表に残らないので、同じパスの記録を、今の構成に無い UUID から探す。
            let source = old.iter().find(|(k, _)| {
                k.split_once('/').is_some_and(|(uuid, path)| path == c.path && !layout.entries.values().any(|e| e.uuid == uuid))
            });
            let moved = source.map(|(_, r)| r.moved_at(&at(c.source_moved))).unwrap_or_else(|| at(c.source_moved));
            found.insert(format!("{}/{}", to.uuid, c.path), (c.clone(), Carried { moved, copied: at(c.copied) }));
        }
        found
    }

    /// 消したか、失敗した回だけを、1 件残す。
    fn record(&self, run: Option<OpenRun>, done: &Purged) -> Outcome<()> {
        if done.deleted.is_empty() && done.failed.is_empty() {
            return Ok(());
        }
        let run = match run {
            Some(run) => run,
            None => self.journal.begin(OWNER, OperationKind::TrashPurge, FOLDER, "")?,
        };
        let deleted = format!("30 日を過ぎたファイル {} 件を消しました。", done.deleted.len());
        let (outcome, ending) = if done.failed.is_empty() {
            (OperationOutcome::Succeeded, Ending::because(deleted).files(done.deleted.clone()))
        } else {
            let why = format!("{deleted}{} 件は消せませんでした。", done.failed.len());
            let next = "画面の「状態」で HDD を確認してください。次の回に、もう一度消します。";
            (OperationOutcome::Failed, Ending::because(why).next(next).files(done.failed.clone()))
        };
        self.journal.finish(OWNER, &run, outcome, ending)
    }

    /// データ用の HDD のどれも、空きが残す空きを下回っていれば、その値。
    /// このとき mergerfs はごみ箱に新しいフォルダを作れず、移せないファイルは完全に消える。
    pub fn low_space(&self) -> Outcome<Option<u64>> {
        let minfree = self.pool.access()?.minfree;
        let mut free = vec![];
        for slot in self.pool.data_slots() {
            if let Some((size, used)) = self.pool.usage(slot)? {
                free.push(size.saturating_sub(used));
            }
        }
        Ok((!free.is_empty() && free.iter().all(|f| *f < minfree)).then_some(minfree))
    }
}
