//! ごみ箱（FEAT-0015）の試験。

use crate::share::{PASSWORD, real, shared};
use crate::smb::Share;
use crate::sync::{at, synced};
use crate::web::Browser;
use crate::world::{GB, World, fail};
use kuramori::foundation::domain::port::Cmd;
use kuramori::foundation::domain::timestamp::Timestamp;
use kuramori::foundation::infrastructure::env::text;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::purge::TrashPurge;
use kuramori::protection::domain::sync_run::RunState;
use kuramori::protection::infrastructure::snapraid;
use kuramori::sharing::application::trash::Trash;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

fn client(share: &Share, commands: &str) -> i32 {
    share.with(|s| s.client(PASSWORD, commands)).code
}

/// 共有の pool の中のファイルとフォルダ。
fn listing(share: &Share) -> Vec<String> {
    let root = share.with(|s| s.pool());
    let mut out = vec![];
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for e in fs::read_dir(folder).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                folders.push(e.path());
            } else {
                out.push(e.path().strip_prefix(&root).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    println!("実際: ファイル={out:?}");
    out
}

fn put(share: &Share, path: &str, data: &str) -> PathBuf {
    let file = share.with(|s| s.pool()).join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, data).unwrap();
    file
}

#[test]
fn ac_0015_01_moves_keeping_folders() {
    let (_w, share) = real();
    let file = put(&share, "写真/2026/a.jpg", "naka");
    let before = fs::metadata(&file).unwrap().mtime();
    assert_eq!(client(&share, "del 写真/2026/a.jpg"), 0);
    let moved = share.with(|s| s.pool()).join("ごみ箱/写真/2026/a.jpg");
    assert_eq!(fs::read_to_string(&moved).unwrap(), "naka");
    assert_eq!(fs::metadata(&moved).unwrap().mtime(), before);
    assert_eq!(listing(&share), ["ごみ箱/写真/2026/a.jpg"]);
}

#[test]
fn ac_0015_02_keeps_both_versions() {
    let (_w, share) = real();
    for data in ["mae", "ato"] {
        put(&share, "a.txt", data);
        assert_eq!(client(&share, "del a.txt"), 0);
    }
    assert_eq!(listing(&share).len(), 2);
}

#[test]
fn ac_0015_03_can_be_moved_back() {
    let (_w, share) = real();
    put(&share, "docs/a.txt", "naka");
    assert_eq!(client(&share, "del docs/a.txt; rename ごみ箱/docs/a.txt docs/a.txt"), 0);
    assert_eq!(listing(&share), ["docs/a.txt"]);
    assert_eq!(client(&share, "get docs/a.txt /tmp/got"), 0);
}

#[test]
fn ac_0015_04_delete_inside_is_final() {
    let (_w, share) = real();
    put(&share, "ごみ箱/a.txt", "x");
    assert_eq!(client(&share, "del ごみ箱/a.txt"), 0);
    assert_eq!(listing(&share), Vec::<String>::new());
}

/// AC-0015-33-NESTED：下の階層の ごみ箱 という名前のフォルダの中の削除は、完全に消える。
#[test]
fn ac_0015_33_nested_trash_name_is_final() {
    let (_w, share) = real();
    put(&share, "写真/ごみ箱/a.jpg", "x");
    assert_eq!(client(&share, "del 写真/ごみ箱/a.jpg"), 0);
    let left = listing(&share);
    println!("実際: 残ったファイル={left:?}");
    assert!(left.is_empty());
}

#[test]
fn ac_0015_30_every_file_goes_to_the_trash() {
    let (w, share) = real();
    put(&share, "big.bin", &"x".repeat(20_000_000));
    put(&share, ".DS_Store", "x");
    assert_eq!(client(&share, "del big.bin; del .DS_Store"), 0);
    assert_eq!(listing(&share), ["ごみ箱/.DS_Store", "ごみ箱/big.bin"]);
    let excluded = fs::read_to_string(w.paths().snapraid_conf()).unwrap();
    let excluded: Vec<&str> = excluded.lines().filter(|l| l.starts_with("exclude")).collect();
    println!("実際: 除外={excluded:?}");
    assert!(excluded.iter().all(|l| !l.contains("ごみ箱")));
    w.disk_write("d1", "ごみ箱/kept.bin", "x");
    assert!(w.sync().is_success());
    let status = w.snapraid("sync");
    let content = fs::read(w.paths().at("/var/lib/snapraid/snapraid.content")).unwrap();
    assert!(status >= 1 && content.windows(8).any(|x| x == b"kept.bin"));
}

/// d1 のごみ箱にファイルを置く。
fn trashed(w: &World, name: &str) -> PathBuf {
    w.disk_write("d1", &format!("ごみ箱/{name}"), name);
    w.paths().disk("d1").join("ごみ箱").join(name)
}

/// いまを、ファイルの実際の日時より十分に後にする。ごみ箱へ移した日時が、初めて見た日時になる。
fn later(w: &World) {
    w.advance(400 * DAY);
}

fn record(w: &World) {
    Trash::new(w.env()).purge(None).unwrap();
}

fn purge(w: &World) -> Vec<String> {
    let done = TrashPurge::new(w.env()).run().unwrap();
    println!("実際: 消した={:?}、失敗={:?}", done.deleted, done.failed);
    done.deleted
}

/// 30 日を過ぎた 1 件がごみ箱にあり、直近の sync が成功している環境。
fn due() -> (World, PathBuf) {
    let w = shared();
    later(&w);
    let file = trashed(&w, "old.txt");
    record(&w);
    w.advance(721 * HOUR);
    assert!(w.sync().is_success());
    (w, file)
}

/// データ用の 4 台の空きを、指定の量にする。
fn fill(w: &World, free: [u64; 4]) {
    for (s, free) in ["d1", "d2", "d3", "d4"].into_iter().zip(free) {
        let size = w.disk(&w.name_of(s)).size;
        w.with(|x| x.used.insert(s.into(), size - free));
    }
}

/// 構築で「残す空き」を決め直した状態にする。
fn configure_minfree(w: &World, gb: u64) {
    let fstab = w.paths().fstab();
    let text = fs::read_to_string(&fstab).unwrap();
    assert!(text.contains("minfreespace=50000000000"));
    fs::write(&fstab, text.replace("minfreespace=50000000000", &format!("minfreespace={}", gb * GB))).unwrap();
}

const WARNING: &str = "を下回っています";
/// 画面の上の警告だけに出る文。
const WARNING_RESULT: &str = "この状態で共有から削除したファイルは、ごみ箱に残らず、すぐに完全に消えることがあります";

fn explanation(gb: u64) -> String {
    format!("どれも {gb} GB（構築で決めた「残す空き」）を下回っていると、ごみ箱に残らず完全に消えることがあります")
}

/// AC-0015-05-LOWSPACE, AC-0015-06-ENOUGH
#[test]
fn ac_0015_05_06_warns_on_low_space() {
    let w = shared();
    fill(&w, [10 * GB; 4]);
    let b = Browser::new(&w);
    let warning = "どれも 50 GB を下回っています";
    for path in ["/share", "/"] {
        let page = b.see(path);
        assert!(page.contains(warning) && page.contains(WARNING_RESULT));
    }
    fill(&w, [10 * GB, 10 * GB, 50 * GB, 10 * GB]);
    let page = Browser::new(&w).see("/share");
    println!("実際: {page}");
    assert!(!page.contains(WARNING) && page.contains(&explanation(50)));
}

/// AC-0015-35-CONFIGUREDLOW, AC-0015-36-CONFIGUREDENOUGH
#[test]
fn ac_0015_35_36_uses_the_configured_minimum() {
    for (minfree, free, warns) in [(100, 60, true), (20, 30, false)] {
        let w = shared();
        configure_minfree(&w, minfree);
        fill(&w, [free * GB; 4]);
        let page = Browser::new(&w).see("/share");
        println!("実際: 残す空き={minfree} GB、空き={free} GB、{page}");
        assert_eq!(page.contains(&format!("どれも {minfree} GB を下回っています")), warns);
        assert_eq!(page.contains(WARNING), warns);
        assert_eq!(page.contains(WARNING_RESULT), warns);
        assert!(page.contains(&explanation(minfree)));
    }
}

#[test]
fn ac_0015_07_existing_folder() {
    let w = crate::share::ready();
    w.pool_write("ごみ箱/daiji.txt", "x").unwrap();
    let e = crate::share::set_password(&w, PASSWORD).unwrap_err();
    println!("実際: {e}");
    assert!(e.contains("名前を変えるか、中を空に"));
    assert!(w.pool_hash("ごみ箱/daiji.txt").is_some());
    assert!(!kuramori::sharing::application::sharing::Sharing::new(w.env()).state().unwrap().enabled);
}

#[test]
fn ac_0015_08_after_720_hours() {
    let w = shared();
    later(&w);
    let files = ["jikan721", "jikan720", "jikan719"].map(|name| {
        let file = trashed(&w, name);
        record(&w);
        w.advance(HOUR);
        file
    });
    w.advance(718 * HOUR);
    assert!(w.sync().is_success());
    purge(&w);
    let left = files.map(|f| f.exists());
    println!("実際: 残った={left:?}");
    assert_eq!(left, [false, true, true]);
}

#[test]
fn ac_0015_09_old_files_moved_today() {
    let w = shared();
    w.disk_write("d1", "album/a.jpg", "x");
    let file = w.paths().disk("d1").join("album/a.jpg");
    let year_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(365 * DAY as u64);
    let times = fs::FileTimes::new().set_accessed(year_ago).set_modified(year_ago);
    fs::File::options().write(true).open(&file).unwrap().set_times(times).unwrap();
    fs::create_dir_all(w.paths().disk("d1").join("ごみ箱")).unwrap();
    fs::rename(file.parent().unwrap(), w.paths().disk("d1").join("ごみ箱/album")).unwrap();
    w.sync_pool();
    later(&w);
    assert!(w.sync().is_success());
    assert_eq!(purge(&w), Vec::<String>::new());
}

#[test]
fn ac_0015_10_same_path_other_file() {
    let w = shared();
    later(&w);
    let file = trashed(&w, "a.txt");
    record(&w);
    w.advance(40 * DAY);
    fs::rename(&file, w.paths().disk("d1").join("a.txt")).unwrap();
    w.disk_write("d1", "ごみ箱/a.txt", "別の中身");
    assert!(w.sync().is_success());
    assert_eq!(purge(&w), Vec::<String>::new());
    assert!(file.exists());
}

#[test]
fn ac_0015_11_only_before_the_basis() {
    let w = shared();
    later(&w);
    let older = trashed(&w, "older");
    record(&w);
    let start: Timestamp = w.state().now;
    w.advance(2 * HOUR);
    let newer = trashed(&w, "newer");
    record(&w);
    w.advance(800 * HOUR);
    Trash::new(w.env()).purge(Some(&start.plus_seconds(HOUR))).unwrap();
    println!("実際: 古い方={}、新しい方={}", older.exists(), newer.exists());
    assert!(!older.exists() && newer.exists());
}

#[test]
fn ac_0015_12_read_only_pool() {
    let (w, file) = due();
    let basis = w.state().now;
    crate::share::degrade(&w);
    Trash::new(w.env()).purge(Some(&basis)).unwrap();
    assert!(file.exists());
}

#[test]
fn ac_0015_13_gate() {
    // 直近の sync が見送り。
    let w = synced(110);
    crate::share::enable(&w);
    later(&w);
    let file = trashed(&w, "old.txt");
    record(&w);
    w.advance(721 * HOUR);
    // この成功だけなら消える。
    assert!(w.sync().is_success());
    (0..101).for_each(|i| fs::remove_file(at(&w, i)).unwrap());
    let state = w.sync();
    assert!(matches!(state, RunState::Skipped(_)));
    assert!(purge(&w).is_empty() && file.exists());

    // 失敗。
    let (w, file) = due();
    w.on(" sync", 1, |_| Some(fail(1, "error")));
    assert!(!w.sync().is_success());
    assert!(purge(&w).is_empty() && file.exists());

    // 未完了（途中で電源が切れた）。
    let (w, file) = due();
    w.cut_power_at(" sync");
    w.until_power_cut(|| w.sync());
    assert!(purge(&w).is_empty() && file.exists());

    // 停止の理由がある。
    let (w, file) = due();
    w.hold().raise_recovering("work").unwrap();
    assert!(purge(&w).is_empty() && file.exists());

    // 1 台が欠けている。
    let (w, file) = due();
    w.unplug(&w.name_of("d3"));
    assert!(purge(&w).is_empty() && file.exists());

    // どれにも当たらなければ消える。
    let (w, file) = due();
    assert_eq!(purge(&w).len(), 1);
    assert!(!file.exists());
}

#[test]
fn ac_0015_14_stale_sync() {
    let (w, file) = due();
    w.advance(48 * HOUR + 1);
    assert!(purge(&w).is_empty() && file.exists());

    let (w, file) = due();
    w.advance(HOUR);
    w.hold().raise_recovering("work").unwrap();
    w.hold().release("work", true).unwrap();
    assert!(purge(&w).is_empty() && file.exists());
}

#[test]
fn ac_0015_15_new_sign_stops_it() {
    let (w, file) = due();
    w.edit(&w.name_of("d2"), |d| d.smart.reallocated = 5);
    assert!(purge(&w).is_empty() && file.exists());
    let held = w.hold().load().unwrap().is_held();
    let notices = w.journal().notifications().unwrap();
    let told = notices.iter().any(|n| n.record.kind == OperationKind::TrashPurge);
    println!("実際: 停止={held}、通知={told}");
    assert!(held && told);
}

#[test]
fn ac_0015_16_while_snapraid_runs() {
    let (w, file) = due();
    let running = snapraid::attempt(&w.env()).unwrap().unwrap();
    assert!(purge(&w).is_empty() && file.exists());
    drop(running);
    assert_eq!(purge(&w).len(), 1);
}

#[test]
fn ac_0015_26_others_wait_for_it() {
    let (w, _file) = due();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let log = seen.clone();
    w.on("smartctl", 1, move |w| {
        log.lock().unwrap().push(snapraid::attempt(&w.env()).unwrap().is_some());
        None
    });
    assert_eq!(purge(&w).len(), 1);
    let seen = seen.lock().unwrap().clone();
    println!("実際: 削除の途中で実行権を取れた={seen:?}");
    assert_eq!(seen, [false]);
}

/// synced の環境で、`files` 番目までを、同じ HDD のごみ箱へ移す。
fn move_to_trash(w: &World, range: std::ops::Range<usize>) {
    for i in range {
        let from = at(w, i);
        let disk = w.paths().disk(["d1", "d2", "d3", "d4"][i % 4]);
        let to = disk.join("ごみ箱").join(from.strip_prefix(&disk).unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(from, to).unwrap();
    }
    w.sync_pool();
}

/// AC-0015-17-COUNT, AC-0015-18-PASS
#[test]
fn ac_0015_17_18_moved_files_count_as_removed() {
    let w = synced(110);
    move_to_trash(&w, 0..101);
    let state = w.sync();
    let skipped = w.runner().skipped_changes().unwrap();
    let paths = skipped.changes.paths(kuramori::protection::domain::change_set::ChangeKind::Removed);
    println!("実際: 削除={} 件、先頭={}", paths.len(), paths[0]);
    assert!(matches!(state, RunState::Skipped(_)) && paths.len() == 101);
    assert!(paths.iter().all(|p| p.starts_with("photos/")));
    w.pass().request(&skipped.id).unwrap();
    let state = w.pass().confirm(&w.code()).unwrap().run().state;
    println!("実際: 通す sync={}", state.outcome().label());
    assert!(state.is_success());
}

#[test]
fn ac_0015_19_removed_from_the_trash() {
    let w = synced(110);
    move_to_trash(&w, 0..101);
    w.sync();
    w.pass().request(&w.runner().skipped_changes().unwrap().id).unwrap();
    assert!(w.pass().confirm(&w.code()).unwrap().run().state.is_success());
    for d in ["d1", "d2", "d3", "d4"] {
        fs::remove_dir_all(w.paths().disk(d).join("ごみ箱")).unwrap();
    }
    w.sync_pool();
    assert!(w.sync().is_success());
    assert!(w.runner().skipped_changes().is_none());
}

#[test]
fn ac_0015_20_moved_and_deleted_counts_once() {
    let w = synced(110);
    move_to_trash(&w, 0..101);
    for d in ["d1", "d2", "d3", "d4"] {
        fs::remove_dir_all(w.paths().disk(d).join("ごみ箱")).unwrap();
    }
    w.sync_pool();
    w.sync();
    let skipped = w.runner().skipped_changes().unwrap();
    let paths = skipped.changes.paths(kuramori::protection::domain::change_set::ChangeKind::Removed);
    println!("実際: 削除={} 件", paths.len());
    assert_eq!(paths.len(), 101);
}

#[test]
fn ac_0015_21_records_only_deletions() {
    let (w, _file) = due();
    assert_eq!(purge(&w).len(), 1);
    assert!(purge(&w).is_empty());
    let records = w.records(OperationKind::TrashPurge);
    println!("実際: 履歴={:?}", records.iter().map(|r| &r.reason).collect::<Vec<_>>());
    assert!(records.len() == 1 && records[0].reason.contains("1 件"));
}

#[test]
fn ac_0015_22_unknown_dates() {
    let (w, old) = due();
    // 読めないファイルは、先に記録しておく。読めれば、30 日を過ぎて消えるはずのもの。
    let hidden = trashed(&w, "yomenai/b.txt");
    record(&w);
    later(&w);
    assert!(w.sync().is_success());
    let fresh = trashed(&w, "kiroku-nashi");
    let folder = hidden.parent().unwrap().to_path_buf();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o600)).unwrap();
    purge(&w);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    println!("実際: 記録なし={}、読めない={}", fresh.exists(), hidden.exists());
    assert!(!old.exists() && fresh.exists() && hidden.exists());
}

fn records(w: &World) -> String {
    fs::read_to_string(w.paths().var("trash.json")).unwrap()
}

#[test]
fn ac_0015_23_records_while_held() {
    let w = shared();
    later(&w);
    w.hold().raise_recovering("work").unwrap();
    let file = trashed(&w, "tomete.txt");
    assert!(purge(&w).is_empty() && file.exists());
    println!("実際: 記録={}", records(&w));
    assert!(records(&w).contains("tomete.txt"));
}

#[test]
fn ac_0015_24_forgets_missing_files() {
    let w = shared();
    let file = trashed(&w, "kieru.txt");
    record(&w);
    assert!(records(&w).contains("kieru.txt"));
    fs::remove_file(file).unwrap();
    w.sync_pool();
    record(&w);
    assert!(!records(&w).contains("kieru.txt"));
}

#[test]
fn ac_0015_25_removes_empty_folders() {
    let w = shared();
    later(&w);
    let file = trashed(&w, "album/2026/a.jpg");
    record(&w);
    w.advance(721 * HOUR);
    assert!(w.sync().is_success());
    purge(&w);
    let trash = w.paths().disk("d1").join("ごみ箱");
    println!("実際: ファイル={}、album={}", file.exists(), trash.join("album").exists());
    assert!(!file.exists() && !trash.join("album").exists() && trash.exists());
}

#[test]
fn ac_0015_27_no_last_sync() {
    for broken in [None, Some("こわれている")] {
        let (w, file) = due();
        let record = w.paths().var("last-sync.json");
        match broken {
            None => fs::remove_file(&record).unwrap(),
            Some(text) => fs::write(&record, text).unwrap(),
        }
        assert!(purge(&w).is_empty() && file.exists());
    }
}

#[test]
fn ac_0015_28_records_survive_restart() {
    let w = shared();
    assert!(w.sync().is_success());
    w.hold().raise_recovering("work").unwrap();
    w.hold().release("work", true).unwrap();
    let before = (w.runner().last_run().unwrap(), w.hold().released_at().unwrap().unwrap());
    w.start_service();
    let after = (w.runner().last_run().unwrap(), w.hold().released_at().unwrap().unwrap());
    println!("実際: {after:?}");
    assert_eq!(before, after);
}

#[test]
fn ac_0015_29_failed_deletion() {
    let (w, file) = due();
    let folder = file.parent().unwrap().to_path_buf();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let done = TrashPurge::new(w.env()).run().unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    let records = w.records(OperationKind::TrashPurge);
    let notices = w.journal().notifications().unwrap();
    println!("実際: 失敗={:?}", done.failed);
    assert!(file.exists() && records.len() == 1 && records[0].outcome == OperationOutcome::Failed);
    assert!(notices.iter().any(|n| n.record.id == records[0].id));
}


/// ENV-0009-SNAPRAID-MOVE：同じ HDD の中の移動は、移動元と移動先を持つ行で出る。
#[test]
fn env_0009_snapraid_reports_moves() {
    let w = synced(8);
    move_to_trash(&w, 0..1);
    let log = w.paths().run("diff.log");
    let done = w.env().run(Cmd::new("snapraid", &["-c", &text(&w.paths().snapraid_conf()), "-l", &text(&log), "diff"])).unwrap();
    let lines = fs::read_to_string(&log).unwrap();
    let moved: Vec<&str> = lines.lines().filter(|l| l.starts_with("scan:") && l.contains("ごみ箱")).collect();
    println!("実際: 終了コード={}、移動の行={moved:?}", done.code);
    assert_eq!(moved.len(), 1);
    let fields: Vec<&str> = moved[0].split(':').collect();
    assert!(matches!((fields[1], fields.len()), ("relocate", 6) | ("move", 5)));
    assert!(!lines.lines().any(|l| l.starts_with("scan:remove:")));
}

/// ごみ箱と名前の先頭が同じだけのものも、ごみ箱へ移る。
#[test]
fn ac_0015_01_names_beginning_like_the_trash() {
    let (_w, share) = real();
    put(&share, "ごみ箱メモ.txt", "x");
    put(&share, "ごみ箱2/a.jpg", "y");
    assert_eq!(client(&share, "del ごみ箱メモ.txt"), 0);
    assert_eq!(client(&share, "del ごみ箱2/a.jpg"), 0);
    assert_eq!(listing(&share), ["ごみ箱/ごみ箱2/a.jpg", "ごみ箱/ごみ箱メモ.txt"]);
}

/// ごみ箱に入った後で、開いた日時が新しくなったファイルは、まだ残す（INV-0711）。
#[test]
fn purge_keeps_recently_accessed_files() {
    let (w, old) = due();
    let touched = trashed(&w, "hiraita.txt");
    record(&w);
    later(&w);
    assert!(w.sync().is_success());
    // 仮想の時計は実時刻より 800 日先なので、実時刻も同じだけ先にする。
    let now = std::time::SystemTime::now() + std::time::Duration::from_secs(800 * DAY as u64);
    fs::File::options().write(true).open(&touched).unwrap().set_times(fs::FileTimes::new().set_accessed(now)).unwrap();
    purge(&w);
    println!("実際: 開いていない={}、開いた={}", old.exists(), touched.exists());
    assert!(!old.exists() && touched.exists());
}

/// 自動削除は、消して空になったフォルダだけを消す。ほかの空のフォルダは残す。
#[test]
fn purge_keeps_other_empty_folders() {
    let (w, old) = due();
    let empty = w.paths().disk("d1").join("ごみ箱/karappo");
    fs::create_dir_all(&empty).unwrap();
    purge(&w);
    println!("実際: 古いファイル={}、空のフォルダ={}", old.exists(), empty.exists());
    assert!(!old.exists() && empty.exists());
}

/// 同じ失敗が続いても、履歴に残る（REQ-0015-07）。
#[test]
fn purge_failure_is_recorded() {
    let (w, _old) = due();
    fs::write(w.paths().var("trash.json"), "{ 途中まで").unwrap();
    let result = TrashPurge::new(w.env()).run();
    let records = w.records(OperationKind::TrashPurge);
    println!("実際: 成功={}、履歴={:?}", result.is_ok(), records.iter().map(|r| r.outcome).collect::<Vec<_>>());
    assert!(result.is_err() && records.last().is_some_and(|r| r.outcome == OperationOutcome::Failed));
}

fn syncs(w: &World) -> usize {
    w.commands().iter().filter(|c| c.starts_with("snapraid") && c.ends_with(" sync")).count()
}

/// AC-0015-32-RESYNC：消した回は続けて sync をし、消すものが無い回はしない。
#[test]
fn ac_0015_32_sync_after_deletion() {
    let (w, old) = due();
    w.clear_log();
    purge(&w);
    let after_deletion = syncs(&w);
    // 削除より後の sync なので、消したファイルはもうパリティに残っていない。
    assert!(snapraid::diff(&w.env()).unwrap().changes.is_empty());
    purge(&w);
    let after_nothing = syncs(&w);
    println!("実際: ファイル={}、消した回の後={after_deletion} 回、何も無い回の後={after_nothing} 回", old.exists());
    assert_eq!((after_deletion, after_nothing), (1, 1));
}

/// ごみ箱の中で消したファイルは、件数の上限には数えないが、復元の一覧には出る。
#[test]
fn emptied_files_can_still_be_restored() {
    let w = synced(8);
    move_to_trash(&w, 0..1);
    assert!(w.sync().is_success());
    let trash = w.paths().disk("d1").join("ごみ箱");
    fs::remove_file(trash.join("photos/0000.jpg")).unwrap();
    let counted = snapraid::diff_for_sync(&w.env()).unwrap().changes;
    let restorable = w.restore().search().map(|_| snapraid::diff(&w.env()).unwrap().changes).unwrap();
    println!("実際: 数える={counted:?}、復元の候補={restorable:?}");
    assert!(counted.is_empty() && restorable.iter().any(|c| c.path.starts_with("ごみ箱/")));
}

/// AC-0015-34-HELDRECORD：点検で停止を始めた回は、消さずに、見送りを 1 件残す。
#[test]
fn ac_0015_34_held_run_is_recorded() {
    let (w, file) = due();
    w.edit(&w.name_of("d2"), |d| d.smart.reallocated = 1);
    let deleted = purge(&w);
    let outcomes: Vec<_> = w.records(OperationKind::TrashPurge).into_iter().map(|r| r.outcome).collect();
    println!("実際: 削除={deleted:?}、ファイル={}、履歴={outcomes:?}", file.exists());
    assert!(deleted.is_empty() && file.exists());
    assert_eq!(outcomes, [OperationOutcome::Held]);
}
