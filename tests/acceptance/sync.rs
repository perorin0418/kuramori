use crate::steps::{body, slot, text_of};
use crate::world::{World, fail};
use kuramori::entry::startup::Ticker;
use kuramori::foundation::infrastructure::store::fix_commands;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::limits::LimitChange;
use kuramori::protection::domain::change_limit::ChangeLimit;
use kuramori::protection::domain::sync_run::{RunState, SyncSkip};
use kuramori::protection::infrastructure::snapraid;
use std::fs;
use std::time::Duration;

/// d1〜d4 に `n` 個のファイルを順に置き、sync まで済ませた環境。
pub fn synced(n: usize) -> World {
    let w = World::built();
    for i in 0..n {
        let at = w.paths().disk(["d1", "d2", "d3", "d4"][i % 4]).join(format!("photos/{i:04}.jpg"));
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, body(i)).unwrap();
    }
    assert!(w.sync().is_success());
    w
}

/// ファイルの実体のあるパス。
pub fn at(w: &World, i: usize) -> std::path::PathBuf {
    w.paths().disk(["d1", "d2", "d3", "d4"][i % 4]).join(format!("photos/{i:04}.jpg"))
}

pub fn delete(w: &World, range: std::ops::Range<usize>) {
    range.for_each(|i| fs::remove_file(at(w, i)).unwrap());
    w.sync_pool();
}

fn copy_same_time(from: &std::path::Path, to: &std::path::Path) {
    fs::copy(from, to).unwrap();
    let time = fs::metadata(from).unwrap().modified().unwrap();
    fs::File::options().write(true).open(to).unwrap().set_modified(time).unwrap();
}

fn removed_count(s: &RunState) -> usize {
    match s {
        RunState::Skipped(SyncSkip::TooMany { removed, .. }) => removed.len(),
        _ => 0,
    }
}

/// 見送りになった一覧を、確認コードで 1 回だけ通す。
pub fn pass_once(w: &World) -> RunState {
    w.pass().request(&w.runner().skipped_changes().unwrap().id).unwrap();
    let state = w.pass().confirm(&w.code()).unwrap().run().state;
    println!("実際: 1 回だけ通した sync={}、理由={}", state.outcome().label(), state.reason());
    state
}

#[test]
fn ac_0008_01_timers() {
    let unit = |n: &str| fs::read_to_string(format!("{}/packaging/systemd/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (sync, scrub) = (unit("kuramori-sync.timer"), unit("kuramori-scrub.timer"));
    println!("実際: sync={sync}\n実際: scrub={scrub}");
    assert!(sync.contains("OnCalendar=*-*-* 03:00:00\n") && scrub.contains("OnCalendar=Sun *-*-* 12:00:00\n"));
    assert!([sync, scrub].iter().all(|u| u.contains("Persistent=true\n")));
    assert!(unit("kuramori-sync.service").contains("ExecStart=/usr/bin/kuramori sync\n"));
    assert!(unit("kuramori-scrub.service").contains("ExecStart=/usr/bin/kuramori scrub\n"));
}

#[test]
fn ac_0008_02_missing_disk() {
    let w = synced(4);
    w.unplug(&w.name_of("d3"));
    w.clear_log();
    let (a, b) = (w.sync(), w.runner().scrub(false).state);
    println!("実際: scrub={}、プール={}", b.reason(), w.pool_mode());
    for s in [a, b] {
        assert_eq!(s.outcome(), OperationOutcome::Skipped);
        assert!(s.reason().contains("d3"));
    }
    assert_eq!((w.snapraid("sync"), w.snapraid("scrub"), w.pool_mode()), (0, 0, "ro"));
}

#[test]
fn ac_0008_03_wrong_uuid() {
    let w = synced(4);
    let content = w.root().join("var/lib/snapraid/snapraid.content");
    let before = fs::read(&content).unwrap();
    // d3 の場所にマウントされている HDD の UUID だけを変える。
    w.swap_uuid("d3");
    let s = w.sync();
    println!("実際: content が同じ={}", before == fs::read(&content).unwrap());
    assert_eq!(s.outcome(), OperationOutcome::Skipped);
    assert_eq!(before, fs::read(&content).unwrap());
}

#[test]
fn ac_0008_04_held() {
    let w = synced(4);
    w.hold().raise_recovering("R").unwrap();
    let (a, b) = (w.sync(), w.runner().scrub(false).state);
    println!("実際: scrub={}", b.reason());
    for s in [a, b] {
        assert_eq!(s.outcome(), OperationOutcome::Held);
        assert!(s.reason().contains("復元か交換が終わっていません"));
    }
}

#[test]
fn ac_0008_05_late_hold() {
    let w = synced(4);
    w.clear_log();
    w.on(" diff", 1, |w| {
        w.hold().raise_recovering("R").unwrap();
        None
    });
    let s = w.sync();
    assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Held, 0));
}

#[test]
fn ac_0008_06_exit_codes() {
    let w = synced(4);
    let code = |w: &World| kuramori::entry::command::run(&w.env(), &["sync".to_string()], 0);
    let ok = code(&w);
    w.on(" diff", 1, |_| Some(fail(1, "x")));
    let failed = code(&w);
    w.hold().raise_recovering("R").unwrap();
    let held = code(&w);
    w.hold().release("R", true).unwrap();
    w.unplug(&w.name_of("d3"));
    let skipped = code(&w);
    println!("実際: 成功={ok}、失敗={failed}、停止={held}、見送り={skipped}");
    assert!(ok == 0 && failed != 0 && held != 0 && skipped != 0);
}

#[test]
fn ac_0008_07_exactly_at_limit() {
    let w = synced(640);
    delete(&w, 0..100);
    (100..600).for_each(|i| fs::write(at(&w, i), format!("changed {i}")).unwrap());
    assert!(w.sync().is_success());
}

#[test]
fn ac_0008_08_over_limit() {
    let w = synced(120);
    delete(&w, 0..101);
    let s = w.sync();
    let r = w.records(OperationKind::Sync).pop().unwrap();
    println!("実際: 件数={}、履歴の一覧={} 件", removed_count(&s), r.files.len());
    assert_eq!((s.outcome(), removed_count(&s), r.files.len()), (OperationOutcome::Skipped, 101, 101));
    assert!(r.reason.contains("101") && r.files.contains(&"photos/0100.jpg".to_string()));
}

#[test]
fn ac_0008_09_too_many_updates() {
    let w = synced(520);
    (0..501).for_each(|i| fs::write(at(&w, i), format!("changed {i}")).unwrap());
    assert_eq!(w.sync().outcome(), OperationOutcome::Skipped);
}

#[test]
fn ac_0008_10_unreadable_count() {
    let w = synced(4);
    w.clear_log();
    w.fake_snapraid("diff", 2, "summary:exit:diff\n");
    let s = w.sync();
    assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Failed, 0));
}

/// 移動は、代役のログで試す。試験の場所の一時フォルダには UUID が無く、SnapRAID が移動と判定しないため。
#[test]
fn ac_0008_11_moved_files() {
    let w = synced(4);
    let moves: String = (0..200).map(|i| format!("scan:move:d1:old/{i}:new/{i}\n")).collect();
    w.fake_snapraid("diff", 2, &format!("{moves}summary:moved:200\nsummary:removed:0\nsummary:updated:0\nsummary:exit:diff\n"));
    assert!(w.sync().is_success());
}

#[test]
fn ac_0008_12_pass_once() {
    let w = synced(300);
    delete(&w, 0..150);
    assert_eq!(w.sync().outcome(), OperationOutcome::Skipped);
    assert!(pass_once(&w).is_success());
    delete(&w, 150..251);
    assert_eq!(w.sync().outcome(), OperationOutcome::Skipped);
}

#[test]
fn ac_0008_13_pass_with_fewer() {
    let w = synced(200);
    let kept = w.root().join("kept.jpg");
    copy_same_time(&at(&w, 0), &kept);
    delete(&w, 0..150);
    w.sync();
    copy_same_time(&kept, &at(&w, 0));
    assert!(pass_once(&w).is_success());
}

#[test]
fn ac_0008_14_pass_with_more() {
    let w = synced(200);
    delete(&w, 0..150);
    w.sync();
    delete(&w, 150..151);
    w.clear_log();
    let s = pass_once(&w);
    println!("実際: 一覧に無いもの={:?}", s.files());
    assert_eq!((s.files(), w.snapraid("sync")), (vec!["photos/0150.jpg".to_string()], 0));
}

#[test]
fn ac_0008_15_pass_other_kind() {
    let w = synced(200);
    delete(&w, 0..150);
    fs::write(at(&w, 160), "changed").unwrap();
    w.sync();
    delete(&w, 160..161);
    w.clear_log();
    let s = pass_once(&w);
    assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Skipped, 0));
}

#[test]
fn ac_0008_16_pass_with_missing_disk() {
    let w = synced(200);
    delete(&w, 0..150);
    w.sync();
    w.pass().request(&w.runner().skipped_changes().unwrap().id).unwrap();
    w.unplug(&w.name_of("d3"));
    let s = w.pass().confirm(&w.code()).unwrap().run().state;
    println!("実際: sync={}", s.reason());
    assert!(matches!(s, RunState::Skipped(SyncSkip::Missing(_))));
}

#[test]
fn ac_0008_17_raise_needs_code() {
    let w = World::built();
    let r = w.limits().change(ChangeLimit { max_removed: 101, max_updated: 500 }).unwrap();
    println!("実際: 応答={r:?}、いまの上限={:?}", w.limits().current().unwrap());
    assert!(matches!(r, LimitChange::NeedsConfirmation(_)));
    assert_eq!(w.limits().current().unwrap().max_removed, 100);
}

#[test]
fn ac_0008_18_lower_without_code() {
    let w = synced(8);
    assert_eq!(w.limits().change(ChangeLimit { max_removed: 0, max_updated: 500 }).unwrap(), LimitChange::Saved);
    delete(&w, 0..1);
    assert_eq!(w.sync().outcome(), OperationOutcome::Skipped);
}

#[test]
fn ac_0008_19_bad_limits() {
    for bad in ["-1", "1.5", "", "abc", "１０", "99999999999999999999"] {
        let e = text_of(ChangeLimit::parse(bad, "500"));
        println!("実際: {bad:?}={e}");
        assert!(e.contains("0 以上の整数"));
    }
    assert_eq!(World::built().limits().current().unwrap().max_removed, 100);
}

#[test]
fn ac_0008_20_one_at_a_time() {
    let w = synced(4);
    w.clear_log();
    let scrub = snapraid::attempt(&w.env()).unwrap().unwrap();
    let other = w.clone();
    let waiting = std::thread::spawn(move || other.sync());
    std::thread::sleep(Duration::from_millis(300));
    let during = w.snapraid("sync");
    drop(scrub);
    let s = waiting.join().unwrap();
    println!("実際: scrub の間の snapraid sync={during} 回、終わった後={} 回", w.snapraid("sync"));
    assert!(during == 0 && s.is_success() && w.snapraid("sync") == 1);
}

#[test]
fn ac_0008_21_killed() {
    let w = synced(4);
    delete(&w, 0..1);
    w.cut_power_at(" sync");
    w.until_killed(|| w.sync());
    assert!(w.sync().is_success());
    let r = w.outcomes(OperationKind::Sync);
    println!("実際: 記録={r:?}");
    assert_eq!(r, [OperationOutcome::Succeeded, OperationOutcome::Failed, OperationOutcome::Succeeded]);
}

#[test]
fn ac_0008_22_no_force() {
    let w = synced(4);
    w.on(" sync", 1, |_| Some(fail(1, "All the files previously present in disk 'd1' are now missing!\nyou can use 'snapraid --force-empty sync'")));
    let s = w.sync();
    println!("実際: 次の操作={}", s.next());
    assert_eq!(s.outcome(), OperationOutcome::Failed);
    assert_eq!(w.ran("--force"), 0);
    assert!(s.next().contains("sudo snapraid diff"));
}

/// ENV-0002-SNAPRAID：アプリが頼っている、本物の SnapRAID の動き。
#[test]
fn env_0002_snapraid_behaves_as_expected() {
    let w = synced(8);
    let run = |args: &[&str]| snapraid::run(&w.env(), &snapraid::args(args)).unwrap();
    let same = run(&["diff"]).output.code;
    fs::write(at(&w, 1), "changed").unwrap();
    let changed = run(&["diff"]).output.code;
    println!("実際: diff の終了コード 変更なし={same}、変更あり={changed}");
    assert_eq!((same, changed), (0, 2));

    // 同じ位置の 2 台を失うと復元できず、check が失敗する。
    let w = synced(8);
    let run = |args: &[&str]| snapraid::run(&w.env(), &snapraid::args(args)).unwrap();
    fs::write(at(&w, 2), "changed").unwrap();
    fs::write(at(&w, 3), "changed").unwrap();
    fs::remove_file(at(&w, 1)).unwrap();
    run(&["-m", "fix"]);
    let check = run(&["-a", "-d", "d2", "check"]).output.code;
    println!("実際: 復元できないファイルが残ったときの check の終了コード={check}");
    assert_ne!(check, 0);

    // ある HDD のファイルがすべて無くなると、何も書かずに中止する。
    let w = synced(8);
    let run = |args: &[&str]| snapraid::run(&w.env(), &snapraid::args(args)).unwrap();
    let written = [
        w.paths().disk("parity1").join("snapraid.parity"),
        w.paths().at("/var/lib/snapraid/snapraid.content"),
        w.paths().disk("d1").join(".snapraid.content"),
    ];
    let before: Vec<Vec<u8>> = written.iter().map(|p| fs::read(p).unwrap()).collect();
    for e in fs::read_dir(w.paths().disk("d3")).unwrap().flatten() {
        let _ = if e.path().is_dir() { fs::remove_dir_all(e.path()) } else { fs::remove_file(e.path()) };
    }
    let sync = run(&["sync"]);
    println!("実際: 空の HDD があるときの sync の終了コード={}、出力の最後={}", sync.output.code, sync.output.tail(3));
    assert!(!sync.ok() && sync.output.tail(20).contains("--force-empty"));
    assert!(written.iter().zip(&before).all(|(p, b)| fs::read(p).unwrap() == *b));
}

#[test]
fn ac_0008_23_scrub_arguments() {
    let w = synced(4);
    let s = w.runner().scrub(false).state;
    let line = w.commands().into_iter().find(|c| c.ends_with(" scrub")).unwrap();
    println!("実際: scrub={}、コマンド={line}", s.outcome().label());
    assert!(s.is_success() && line.ends_with("-p 8 -o 10 scrub"));
}

/// 1 個のファイルを、大きさと更新日時を変えずに破損させる。
pub fn corrupt(w: &World, i: usize) {
    let path = at(w, i);
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    let mut data = fs::read(&path).unwrap();
    data[10] ^= 0xff;
    fs::write(&path, data).unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
}

#[test]
fn ac_0008_24_corruption() {
    let w = synced(8);
    corrupt(&w, 5);
    let broken = fs::read(at(&w, 5)).unwrap();
    let s = w.runner().scrub(true).state;
    println!("実際: scrub={}、ファイル={:?}、次の操作={}", s.outcome().label(), s.files(), s.next());
    assert_eq!((s.outcome(), s.files()), (OperationOutcome::Failed, vec!["d2: photos/0005.jpg".to_string()]));
    assert!(s.next().contains("sudo snapraid -e fix") && s.next().contains("sudo kuramori scrub"));
    assert_eq!(broken, fs::read(at(&w, 5)).unwrap());
}

/// 示した手順で直すと、次の scrub が成功する（合議から引き継いだ確認）。
#[test]
fn corruption_steps_fix_the_file() {
    let w = synced(8);
    let good = fs::read(at(&w, 5)).unwrap();
    corrupt(&w, 5);
    w.runner().scrub(true);
    snapraid::run(&w.env(), &snapraid::args(&["-e", "fix"])).unwrap();
    let s = w.runner().scrub(false).state;
    println!("実際: 直した後の scrub={}", s.outcome().label());
    assert!(s.is_success() && good == fs::read(at(&w, 5)).unwrap());
}

#[test]
fn ac_0008_25_late_missing() {
    let w = synced(200);
    w.clear_log();
    let d3 = w.name_of("d3");
    w.on(" diff", 1, move |w| {
        w.unplug(&d3);
        None
    });
    let s = w.sync();
    assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Skipped, 0));
    assert!(s.reason().contains("d3"));
}

#[test]
fn ac_0008_26_missing_while_syncing() {
    let w = synced(4);
    let last = w.journal().history().unwrap().protected_since().unwrap().clone();
    w.advance(3600);
    delete(&w, 0..1);
    w.clear_log();
    let d3 = w.name_of("d3");
    w.on(" sync", 1, move |w| {
        w.unplug(&d3);
        Some(fail(1, "Error reading file"))
    });
    let s = w.sync();
    println!("実際: 最後の成功={}、snapraid sync={} 回", w.journal().history().unwrap().protected_since().unwrap().at.display(), w.snapraid("sync"));
    assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Failed, 1));
    assert_eq!(&last, w.journal().history().unwrap().protected_since().unwrap());
}

#[test]
fn ac_0008_27_broken_state_files() {
    for name in ["hold.json", "register.json", "config.toml"] {
        let w = synced(4);
        let path = if name == "config.toml" { w.paths().etc(name) } else { w.paths().var(name) };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ broken").unwrap();
        w.clear_log();
        for s in [w.sync(), w.runner().scrub(false).state] {
            println!("実際: {name}={}、次の操作={}", s.reason(), s.next());
            assert_eq!(s.outcome(), OperationOutcome::Failed);
            assert!(s.reason().contains(name) && s.next().contains("sudo mv"));
        }
        assert_eq!((w.snapraid("sync"), w.snapraid("scrub")), (0, 0));
    }
}

#[test]
fn ac_0008_28_cannot_check() {
    for command in ["findmnt", "smartctl", "journalctl"] {
        let w = synced(4);
        w.clear_log();
        w.on(command, 99, move |_| Some(if command == "smartctl" { Err("smartctl: not found".into()) } else { fail(1, "error") }));
        let s = w.sync();
        println!("実際: {command}={}", s.reason());
        assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Failed, 0));
    }
}

#[test]
fn ac_0008_29_pass_same_count() {
    let w = synced(200);
    let kept = w.root().join("kept.jpg");
    copy_same_time(&at(&w, 0), &kept);
    delete(&w, 0..150);
    w.sync();
    copy_same_time(&kept, &at(&w, 0));
    delete(&w, 150..151);
    let s = pass_once(&w);
    println!("実際: 一覧に無いもの={:?}", s.files());
    assert_eq!(s.files(), ["photos/0150.jpg"]);
}

#[test]
fn ac_0008_30_pass_waits() {
    let w = synced(200);
    delete(&w, 0..150);
    w.sync();
    let scrub = snapraid::attempt(&w.env()).unwrap().unwrap();
    w.pass().request(&w.runner().skipped_changes().unwrap().id).unwrap();
    let mut t = Ticker::default();
    t.tick(&w.env());
    let during = w.pass().current().unwrap().unwrap().confirmation_id;
    drop(scrub);
    t.tick(&w.env());
    let after = w.pass().current().unwrap().unwrap().confirmation_id;
    println!("実際: scrub の間の確認={during:?}、終わった後にできた={}", !after.is_empty());
    assert!(during.is_empty() && !after.is_empty());
}

#[test]
fn ac_0008_31_pass_runs_now() {
    let w = synced(200);
    delete(&w, 0..150);
    w.sync();
    let now = w.state().now;
    w.clear_log();
    assert!(pass_once(&w).is_success());
    println!("実際: snapraid sync={} 回、時計は進んでいない={}", w.snapraid("sync"), now == w.state().now);
    assert!(w.snapraid("sync") == 1 && now == w.state().now);
}

#[test]
fn ac_0008_32_raise_exact_value() {
    let w = World::built();
    let wanted = ChangeLimit { max_removed: 200, max_updated: 500 };
    let LimitChange::NeedsConfirmation(r) = w.limits().change(wanted).unwrap() else { panic!() };
    w.confirmation().confirm(&r.confirmation_id, &w.code(), true).unwrap();
    let e = text_of(w.limits().raise(&r.confirmation_id, ChangeLimit { max_removed: 300, max_updated: 500 }));
    let ok = w.limits().raise(&r.confirmation_id, wanted);
    println!("実際: 300 件={e}、200 件={}、いまの上限={:?}", text_of(ok), w.limits().current().unwrap());
    assert!(e.contains("違います"));
    assert_eq!(w.limits().current().unwrap(), wanted);
}

#[test]
fn ac_0008_33_fixed_hold_file() {
    let w = synced(4);
    let path = w.paths().var("hold.json");
    fs::write(&path, "{ broken").unwrap();
    w.shell(&fix_commands(&path));
    assert!(w.sync().is_success());
}

#[test]
fn ac_0008_34_scrub_started_while_waiting() {
    let w = synced(200);
    delete(&w, 0..150);
    w.sync();
    w.pass().request(&w.runner().skipped_changes().unwrap().id).unwrap();
    let code = w.code();
    w.clear_log();
    let _scrub = snapraid::attempt(&w.env()).unwrap().unwrap();
    let e = text_of(w.pass().confirm(&code).map(|_| ()));
    println!("実際: 結果={e}");
    assert!(e.contains("依頼し直して") && w.snapraid("sync") == 0);
    assert!(w.pass().current().unwrap().is_none() && w.confirmation().waiting().unwrap().is_none());
}

#[test]
fn ac_0012_19_killed_sync_is_recorded_once() {
    let w = synced(4);
    w.cut_power_at(" diff");
    w.until_power_cut(|| w.sync());
    w.start_service();
    w.start_service();
    let r = w.outcomes(OperationKind::Sync);
    println!("実際: 記録={r:?}");
    assert_eq!(r, [OperationOutcome::Succeeded, OperationOutcome::Failed]);
    assert!(w.pool().states().unwrap().iter().all(|(s, _)| *s != slot("d1") || w.is_mounted(&w.mount_point("d1"))));
}
