//! 構成の変更の受入基準のうち、状態が悪いときや、途中の失敗の扱い。

use crate::layout_change::*;
use crate::replace::{begin_missing, initialize, restore};
use crate::steps::{body, slot, text_of};
use crate::world::{GB, TB, World, fail};
use kuramori::confirmation::domain::confirmed_operation::{ConfirmedOperation, GuardedOperation};
use kuramori::journal::domain::operation_record::OperationKind;
use kuramori::protection::application::change_guard::resume_change;
use kuramori::protection::domain::sync_hold::HoldReason;
use kuramori::protection::domain::sync_run::RunState;
use kuramori::provisioning::domain::layout_change::{ChangeKind, ChangeState};

fn sick(w: &World, slot: &str, reallocated: u64) {
    w.edit(&w.name_of(slot), |d| d.smart.reallocated = reallocated);
}

fn holds(w: &World) -> Vec<String> {
    w.hold().load().unwrap().reasons.iter().map(HoldReason::describe).collect()
}

/// 新しいパリティを計算する（最後の）sync を失敗させる。
fn break_sync(w: &World, part: &str) {
    w.on(part, 1, |_| Some(fail(1, "snapraid: error")));
}

fn aborted(w: &World) {
    report(w, "中止の後");
    assert_eq!(now(w).state, ChangeState::Aborted);
    assert_eq!(w.pool_mode(), "rw");
}

fn add(w: &World, kind: ChangeKind, size: u64) -> String {
    plug(w, "sdf", "NEW1", size);
    confirmed(w, kind, None, Some("sdf"))
}

fn run(w: &World, id: &str) -> String {
    let result = text_of(change(w).run(id));
    report(w, "実行");
    println!("実際: 結果={result}");
    result
}

fn recovered(w: &World, slot: &str, new: &str, size: u64, before: &[(String, String)]) -> bool {
    begin_missing(w, slot, new, size);
    initialize(w, new);
    restore(w);
    let after = w.disk_hashes(slot);
    println!("実際: {slot} の復元の後のファイル={}/{}", after.len(), before.len());
    after == before
}

/// AC-0X84KF51-04
#[test]
fn ac_0x84kf51_04_sync_running() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let _busy = kuramori::protection::infrastructure::snapraid::attempt(&w.env()).unwrap().unwrap();
    let why = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    println!("実際: 停止の理由={:?}", holds(&w));
    assert!(why.contains("sync"));
    assert!(!holds(&w).iter().any(|h| h.contains("構成")));
}

/// AC-0X84KF51-05
#[test]
fn ac_0x84kf51_05_unrecoverable() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    w.hold().raise_recovering("w1").unwrap();
    w.hold().replace_with_unrecoverable("w1").unwrap();
    let why = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    assert!(why.contains("復元できない"));
    assert_eq!(w.disk("sdf").writes, 0);
}

/// AC-0X84KF51-09
#[test]
fn ac_0x84kf51_09_signs() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    sick(&w, "d1", 3);
    let c = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    let shown = waiting_display(&w);
    change(&w).confirm(&c.id, &w.code(), "NEW1", false).unwrap();
    let result = run(&w, &c.id);
    println!("実際: 表示={shown}");
    assert!(shown.contains("d1") && shown.contains("兆候"));
    assert_eq!(now(&w).state, ChangeState::Completed, "{result}");
}

/// AC-0X84KF51-10、AC-0X84KF51-11
#[test]
fn ac_0x84kf51_10_11_worse_signs() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        sick(w, "d3", 5);
        None
    });
    run(&w, &id);
    let shown = waiting_display(&w);
    let stopped = now(&w).state;
    let again = run(&w, &id);
    let blank = text_of(change(&w).confirm(&id, "", "NEW1", false));
    println!("実際: 表示={shown}、状態={}、コードなし={blank}、{}", stopped.label(), again);
    assert_eq!(stopped, ChangeState::Reconfirming);
    assert!(shown.contains("d3"));
    assert_ne!(blank, "受け付けた");
    assert_eq!(now(&w).state, ChangeState::Reconfirming);
    change(&w).confirm(&id, &w.code(), "NEW1", false).unwrap();
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF51-42
#[test]
fn ac_0x84kf51_42_code_expired() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        sick(w, "d3", 5);
        None
    });
    run(&w, &id);
    let shown = waiting_display(&w);
    w.advance(601);
    let expired = w.confirmation().waiting().unwrap().is_none();
    run(&w, &id);
    let again = waiting_display(&w);
    println!("実際: 期限切れ={expired}、出し直した表示={again}、状態={}", now(&w).state.label());
    assert!(expired);
    assert_eq!(again, shown);
    change(&w).confirm(&id, &w.code(), "NEW1", false).unwrap();
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF51-46
#[test]
fn ac_0x84kf51_46_code_after_other_confirmation() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        sick(w, "d3", 5);
        let other = ConfirmedOperation { operation: GuardedOperation::LayoutChange, key: "other".into(), display: "ほかの確認".into() };
        w.confirmation().request(other).unwrap();
        None
    });
    let refused = run(&w, &id);
    let state = now(&w).state;
    w.advance(601);
    run(&w, &id);
    let again = waiting_display(&w);
    println!("実際: 結果={refused}、状態={}、出し直した表示={again}", state.label());
    assert_ne!(refused, "受け付けた");
    assert_eq!(state, ChangeState::Reconfirming);
    assert!(again.contains("d3") && again.contains("状態が悪くなりました"), "{again}");
    change(&w).confirm(&id, &w.code(), "NEW1", false).unwrap();
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF51-43
#[test]
fn ac_0x84kf51_43_data_gone_before_code() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let id = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap().id;
    w.unplug("sdc");
    let result = text_of(change(&w).confirm(&id, &w.code(), "NEW1", false));
    println!("実際: 結果={result}、書き込み={}", w.disk("sdf").writes);
    assert!(result.contains("欠けて") && result.contains("交換"), "{result}");
    assert_eq!(w.disk("sdf").writes, 0);
    assert!(w.confirmation().waiting().unwrap().is_none());
    let outcomes: Vec<_> = w.records(OperationKind::LayoutChange).iter().map(|r| r.outcome.label()).collect();
    println!("実際: 履歴={outcomes:?}");
    assert!(outcomes.contains(&"取り消し"), "{outcomes:?}");
}

/// AC-0X84KF51-47
#[test]
fn ac_0x84kf51_47_worse_again_after_reissue() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        sick(w, "d3", 5);
        None
    });
    run(&w, &id);
    let stopped_at = now(&w).resume_to;
    w.advance(601);
    sick(&w, "d3", 50);
    run(&w, &id);
    change(&w).confirm(&id, &w.code(), "NEW1", false).unwrap();
    run(&w, &id);
    let c = now(&w);
    let shown = waiting_display(&w);
    println!("実際: 状態={}、止まった段階={:?}、表示={shown}", c.state.label(), c.resume_to);
    assert_eq!(c.state, ChangeState::Reconfirming);
    assert_eq!(c.resume_to, stopped_at);
    assert!(shown.contains("50"), "{shown}");
}

/// AC-0X84KF51-44
#[test]
fn ac_0x84kf51_44_code_after_wrong_inputs() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        sick(w, "d3", 5);
        None
    });
    run(&w, &id);
    let code = w.code();
    let wrong = if code == "00000000" { "11111111" } else { "00000000" };
    for _ in 0..5 {
        let _ = change(&w).confirm(&id, wrong, "NEW1", false);
    }
    let cancelled = w.confirmation().waiting().unwrap().is_none();
    run(&w, &id);
    println!("実際: 取り消し={cancelled}、状態={}", now(&w).state.label());
    assert!(cancelled);
    change(&w).confirm(&id, &w.code(), "NEW1", false).unwrap();
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF51-14
#[test]
fn ac_0x84kf51_14_no_second_code() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    run(&w, &id);
    let waiting = w.confirmation().waiting().unwrap();
    println!("実際: 待っている確認={}、初期化の書き込み={}", waiting.is_some(), w.disk("sdf").writes);
    assert!(waiting.is_none());
    assert!(w.disk("sdf").writes > 0);
}

/// AC-0X84KF51-18
#[test]
fn ac_0x84kf51_18_write_failure() {
    let w = World::built();
    let before = files(&w, 8);
    let originals: Vec<(String, String)> = w.disk_hashes("d1").into_iter().filter(|(p, _)| !p.starts_with('.')).collect();
    // コピー先に同じ名前のフォルダを置けない状態にして、書き込みを失敗させる。
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    for d in ["d2", "d3", "d4"] {
        w.disk_write(d, "docs.blocker", "x");
    }
    let name = originals[0].0.clone();
    for d in ["d2", "d3", "d4"] {
        std::fs::create_dir_all(w.paths().disk(d).join(format!("{name}.kuramori-moving/x"))).unwrap();
    }
    let result = run(&w, &id);
    let left = ["d2", "d3", "d4"].iter().flat_map(|d| w.disk_hashes(d)).filter(|(p, _)| p.ends_with("kuramori-moving")).count();
    println!("実際: 書きかけ={left}、中身={}/{}", unchanged(&w, &before), before.len());
    assert_ne!(result, "受け付けた");
    aborted(&w);
    assert_eq!(left, 0);
    let kept: Vec<(String, String)> = w.disk_hashes("d1").into_iter().filter(|(p, _)| !p.starts_with('.')).collect();
    assert_eq!(kept, originals);
}

/// AC-0X84KF51-21、AC-0X84KF51-22
#[test]
fn ac_0x84kf51_21_22_retry_abort() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    // 新しい構成の sync と、元の構成の sync の両方を失敗させる。開いているファイルがあるので、通常の切り離しは失敗する。
    files(&w, 1);
    let pool = w.paths().pool().display().to_string();
    let busy = format!("umount {pool}");
    w.on("mkfs.xfs", 1, move |w| {
        w.on(" sync", 2, |_| Some(fail(1, "snapraid: error")));
        open_file(w, "docs/f000.txt");
        w.on(&busy, 1, |_| Some(fail(32, "umount: target is busy")));
        None
    });
    run(&w, &id);
    let first = (now(&w).state, w.pool_mode());
    let forced = w.ran(&format!("umount -f -l {}", w.paths().pool().display()));
    println!("実際: 1 回目の状態={}、プール={}、強制切断={forced}", first.0.label(), first.1);
    assert_eq!(first, (ChangeState::Aborting, "ro"));
    assert!(forced > 0);
    run(&w, &id);
    aborted(&w);
}

/// AC-0X84KF51-23
#[test]
fn ac_0x84kf51_23_safety_stop() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.fake_snapraid("sync", 1, "msg:error: WARNING! All the files previously present in disk 'd1' are now missing.\nsummary:exit:error\n");
    w.fake_snapraid("sync", 1, "msg:error: WARNING! All the files previously present in disk 'd1' are now missing.\nsummary:exit:error\n");
    let result = run(&w, &id);
    let c = now(&w);
    let records = w.records(OperationKind::LayoutChange);
    println!("実際: 状態={}、原因と手順={:?}", c.state.label(), records.iter().map(|r| (r.reason.clone(), r.next.clone())).collect::<Vec<_>>());
    assert_eq!(c.state, ChangeState::Aborting, "{result}");
    assert!(records.iter().any(|r| !r.next.is_empty()));
    run(&w, &id);
    aborted(&w);
}

/// AC-0X84KF51-24、AC-0011-39
#[test]
fn ac_0x84kf51_24_hardware_failure() {
    let w = World::built();
    files(&w, 6);
    let before = w.disk_hashes("d2");
    let id = add(&w, ChangeKind::AddData, TB);
    let gone = w.name_of("d2");
    w.on("mkfs.xfs", 1, move |w| {
        w.unplug(&gone);
        None
    });
    run(&w, &id);
    println!("実際: 交換の前の状態={}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.pool().inspect().unwrap();
    let began = text_of(w.replacement().begin(slot("d2")));
    println!("実際: 交換の開始={began}");
    assert_eq!(began, "受け付けた");
    w.plug("sdg", "NEW", "N-sdg", 3 * TB, "2-3.2");
    initialize(&w, "sdg");
    restore(&w);
    w.pool().inspect().unwrap();
    change(&w).inspect().unwrap();
    println!("実際: 交換の後の状態={}、d2 のファイル={}/{}", now(&w).state.label(), w.disk_hashes("d2").len(), before.len());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(w.disk_hashes("d2"), before);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// AC-0X84KF51-25、AC-0X84KF51-26、AC-0X84KF51-27、AC-0X84KF51-28
#[test]
fn ac_0x84kf51_25_26_27_28_power_cut() {
    // 移している途中。
    let w = World::built();
    let before = files(&w, 8);
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    w.cut_power_at("--force-empty sync");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    w.start_service();
    w.clear_log();
    let held = w.sync();
    println!("実際: 定時の sync={}、snapraid={}", held.outcome().label(), w.ran("snapraid"));
    assert!(matches!(held, RunState::Held { .. }));
    assert_eq!(w.ran("snapraid"), 0);
    resume_change(&w.env()).unwrap();
    let shown = w.disk_hashes("d2").iter().filter(|(p, _)| p.ends_with("kuramori-moving")).count();
    println!("実際: 再開の sync={}、書きかけ={shown}、中身={}/{}", w.ran("--force-empty sync"), unchanged(&w, &before), before.len());
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert!(w.ran("--force-empty sync") >= 1);
    assert_eq!(shown, 0);
    assert_eq!(unchanged(&w, &before), before.len());
    // 初期化の途中。
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    w.cut_power_at("mkfs.xfs");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    w.start_service();
    resume_change(&w.env()).unwrap();
    aborted(&w);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// AC-0X84KF51-30
#[test]
fn ac_0x84kf51_30_moved_files_over_limit() {
    let w = World::built();
    for i in 0..600 {
        w.pool_write(&format!("many/{i}.txt"), body(i)).unwrap();
    }
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    let moved = w.disk_hashes("d1").len();
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    run(&w, &id);
    println!("実際: 移した件数={moved}、状態={}", now(&w).state.label());
    assert!(moved > 100);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF51-32
#[test]
fn ac_0x84kf51_32_abort_add() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    break_sync(&w, " sync");
    w.clear_hooks();
    w.on("mkfs.xfs", 1, |w| {
        break_sync(w, " sync");
        None
    });
    run(&w, &id);
    let c = now(&w);
    let d5 = w.paths().disk("d5");
    println!("実際: 抜いてよい={:?}、マウント={}", c.unplug, w.is_mounted(&w.mount_point("d5")));
    aborted(&w);
    assert!(!w.is_mounted(&d5.to_string_lossy()));
    assert!(c.unplug.is_some_and(|u| u.contains("NEW1")));
}

/// AC-0X84KF5P-01
#[test]
fn ac_0x84kf5p_01_content_add() {
    let w = World::built();
    for d in ["d4", "d3", "d2"] {
        let id = confirmed(&w, ChangeKind::RemoveData, Some(d), None);
        change(&w).run(&id).unwrap();
    }
    for (n, s) in [("sdf", "P2"), ("sdg", "P3")] {
        let port = if n == "sdf" { "2-3.1" } else { "2-3.2" };
        w.plug(n, "ST-New", s, 4 * TB, port);
        let id = confirmed(&w, ChangeKind::AddParity, None, Some(n));
        change(&w).run(&id).unwrap();
    }
    w.plug("sdh", "ST-New", "BIG", 4 * TB, "2-3.3");
    let why = refused(request(&w, ChangeKind::AddData, None, Some("sdh")));
    assert!(why.contains("4080000000000"), "{why}");
    assert_eq!(w.disk("sdh").writes, 0);
}

/// AC-0X84KF5P-03
#[test]
fn ac_0x84kf5p_03_many_data() {
    let w = World::built();
    for i in 0..4 {
        let name = format!("sd{}", (b'f' + i) as char);
        w.plug(&name, "ST-New", &format!("M{i}"), TB, &format!("2-3.{}", i + 1));
        let id = confirmed(&w, ChangeKind::AddData, None, Some(&name));
        change(&w).run(&id).unwrap();
    }
    w.plug("sdj", "ST-New", "M9", TB, "2-3.9");
    let c = request(&w, ChangeKind::AddData, None, Some("sdj")).unwrap();
    println!("実際: 割り当て={:?}、次={}", slots(&w), c.target);
    assert_eq!(slots(&w).len(), 9);
    assert_eq!(c.state, ChangeState::Requested);
}

fn no_serial(kind: ChangeKind) {
    let w = World::built();
    plug(&w, "sdf", "", 4 * TB);
    let c = request(&w, kind, None, Some("sdf")).unwrap();
    change(&w).confirm(&c.id, &w.code(), "", false).unwrap();
    run(&w, &c.id);
    println!("実際: 接続している HDD={}", w.state().disks.iter().filter(|d| d.connected).count());
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert!(w.disk("sdf").writes > 0);
}

/// AC-0X84KF5P-05
#[test]
fn ac_0x84kf5p_05_no_serial_in_place() {
    no_serial(ChangeKind::AddData);
}

/// AC-0X84KF73-14
#[test]
fn ac_0x84kf73_14_no_serial_in_place() {
    no_serial(ChangeKind::AddParity);
}

/// AC-0X84KF73-15
#[test]
fn ac_0x84kf5p_06_and_ac_0x84kf73_15_twins() {
    let w = World::built();
    w.plug("sdf", "ST-New", "", 4 * TB, "2-3.1");
    w.plug("sdg", "ST-New", "", 4 * TB, "2-3.2");
    let add = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    let swap = refused(request(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdg")));
    assert!(add.contains("1 台") && swap.contains("1 台"));
}

/// AC-0X84KF5P-08、AC-0X84KF5P-09、AC-0X84KF5P-13
#[test]
fn ac_0x84kf5p_08_09_13_grow_usable_reboot() {
    let w = World::built();
    let before = files(&w, 6);
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        let saved = w.pool_write("during.txt", "x").is_ok();
        let on_new = w.pool_branches().contains(&"d5".to_string());
        println!("実際: 初期化中の保存={saved}、d5 がプール={on_new}");
        assert!(saved && !on_new);
        None
    });
    run(&w, &id);
    let branches = w.pool_branches();
    w.reboot();
    println!("実際: 追加の後={branches:?}、再起動の後={:?}、中身={}/{}", w.pool_branches(), unchanged(&w, &before), before.len());
    assert_eq!(branches.len(), 5);
    assert_eq!(w.pool_branches().len(), 5);
    assert!(w.is_mounted(&w.mount_point("d5")));
    assert_eq!(unchanged(&w, &before), before.len());
}

/// AC-0X84KF5P-10
#[test]
fn ac_0x84kf5p_10_restore_added_disk() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddData, TB);
    run(&w, &id);
    for i in 0..4 {
        w.disk_write("d5", &format!("new/{i}.txt"), body(i));
    }
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    let before = w.disk_hashes("d5");
    assert!(recovered(&w, "d5", "sdg", 2 * TB, &before));
}

/// AC-0X84KF5P-11
#[test]
fn ac_0x84kf5p_11_at_start() {
    let w = World::built();
    files(&w, 1);
    plug(&w, "sdf", "NEW1", TB);
    open_file(&w, "docs/f000.txt");
    let why = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    assert!(why.contains("f000.txt"));
}

/// AC-0X84KF5P-12
#[test]
fn ac_0x84kf5p_12_at_join() {
    let w = World::built();
    files(&w, 1);
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        open_file(w, "docs/f000.txt");
        None
    });
    let result = run(&w, &id);
    let waiting = now(&w).state;
    println!("実際: 開いている間の状態={}、接続の切断={}、{result}", waiting.label(), w.ran("smbcontrol"));
    assert_eq!(waiting, ChangeState::Integrating);
    assert!(result.contains("f000.txt"));
    std::fs::remove_dir_all(w.paths().at("/proc/100")).unwrap();
    w.advance(60);
    let problems = kuramori::entry::startup::Ticker::default().tick(&w.env());
    println!("実際: 点検の失敗={:?}", problems.len());
    report(&w, "閉じた後");
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert!(w.pool_branches().contains(&"d5".to_string()));
}

/// AC-0X84KF5P-14
#[test]
fn ac_0x84kf5p_14_ssd() {
    let w = World::built();
    w.plug("sdf", "SSD-USB", "S1", 500 * GB, "2-3.1");
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// 残す空きを除いた空きが `room` バイトになるように、使っている量を決める。
fn leave_free(w: &World, slots: &[&str], room: u64) {
    let minfree = w.build().current().unwrap().unwrap().minfree;
    for d in slots {
        let size = w.disk(&w.name_of(d)).size;
        w.with(|s| s.used.insert(d.to_string(), size - minfree - room));
    }
}

/// AC-0X84KF6F-01
#[test]
fn ac_0x84kf6f_01_no_space() {
    let w = World::built();
    w.disk_write("d3", "big.bin", vec![1u8; 4000]);
    leave_free(&w, &["d1", "d2", "d4"], 1000);
    let why = refused(request(&w, ChangeKind::RemoveData, Some("d3"), None));
    assert!(why.contains("あと 1,000 バイト"), "{why}");
}

/// AC-0X84KF6F-02
#[test]
fn ac_0x84kf6f_02_big_file() {
    let w = World::built();
    w.disk_write("d3", "big.bin", vec![1u8; 4000]);
    leave_free(&w, &["d1", "d2", "d4"], 2000);
    let why = refused(request(&w, ChangeKind::RemoveData, Some("d3"), None));
    assert!(why.contains("big.bin") && why.contains("入る空き"), "{why}");
}

/// AC-0X84KF6F-05
#[test]
fn ac_0x84kf6f_05_mismatch() {
    let w = World::built();
    let before = files(&w, 8);
    let originals = w.disk_hashes("d1");
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    // コピーを書いた直後、一致を確かめる前に、コピーの内容を壊す。
    let broken = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = broken.clone();
    w.on("copied ", 1, move |w| {
        let at = ["d2", "d3", "d4"]
            .iter()
            .map(|d| w.paths().disk(d))
            .find_map(|m| crate::world::tree(&m).into_iter().find(|(p, _)| p.ends_with(".kuramori-moving")).map(|(p, _)| m.join(p)))
            .expect("書きかけがある");
        std::fs::write(&at, "broken").unwrap();
        *seen.lock().unwrap() = Some(at);
        None
    });
    let result = run(&w, &id);
    let at = broken.lock().unwrap().clone();
    println!("実際: 壊したコピー={at:?}");
    assert!(at.is_some() && result.contains("一致しません"), "{result}");
    aborted(&w);
    assert_eq!(w.disk_hashes("d1"), originals);
    assert_eq!(unchanged(&w, &before), before.len());
}

/// AC-0X84KF6F-09
#[test]
fn ac_0x84kf6f_09_no_write_while_moving() {
    let w = World::built();
    let before = files(&w, 4);
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    let (name, hash) = before[0].clone();
    let checked = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = checked.clone();
    w.on("copied ", 1, move |w| {
        let saved = w.pool_write("during.txt", "x").is_ok();
        let read = w.pool_hash(&name) == Some(hash.clone());
        *seen.lock().unwrap() = Some((saved, read));
        None
    });
    run(&w, &id);
    let got = *checked.lock().unwrap();
    println!("実際: 移している間の（保存, 開く）={got:?}");
    assert_eq!(got, Some((false, true)));
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF6F-11
#[test]
fn ac_0x84kf6f_11_order() {
    let w = World::built();
    files(&w, 8);
    let originals = w.disk_hashes("d1");
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    break_sync(&w, "--force-empty sync");
    run(&w, &id);
    let copies = ["d2", "d3", "d4"].iter().flat_map(|d| w.disk_hashes(d)).filter(|f| originals.contains(f)).count();
    println!("実際: d1 のファイル={}/{}、残ったコピー={copies}", w.disk_hashes("d1").len(), originals.len());
    aborted(&w);
    assert_eq!(w.disk_hashes("d1"), originals);
    assert_eq!(copies, 0);
}

/// d1 を取り外す途中で、ファイルを移して一致を確認した後、sync の直前に割り込む。
fn moved_then(w: &World, f: impl Fn(&World) + Send + 'static) -> String {
    let id = confirmed(w, ChangeKind::RemoveData, Some("d1"), None);
    w.on("--force-empty sync", 1, move |w| {
        f(w);
        Some(fail(1, "snapraid: error"))
    });
    id
}

/// AC-0X84KF6F-13、AC-0X84KF6F-14
#[test]
fn ac_0x84kf6f_13_14_target_gone_after_copy() {
    let w = World::built();
    let before = files(&w, 8);
    let gone = w.name_of("d1");
    let id = moved_then(&w, move |w| w.unplug(&gone));
    let result = run(&w, &id);
    let c = now(&w);
    println!("実際: sync 失敗の後の状態={}、理由={result}", c.state.label());
    assert_eq!(c.state, ChangeState::Syncing);
    assert_ne!(result, "受け付けた");
    run(&w, &id);
    println!("実際: 中身={}/{}", unchanged(&w, &before), before.len());
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(unchanged(&w, &before), before.len());
}

/// AC-0X84KF6F-15
#[test]
fn ac_0x84kf6f_15_other_gone() {
    let w = World::built();
    files(&w, 8);
    let (a, b) = (w.name_of("d1"), w.name_of("d2"));
    let id = moved_then(&w, move |w| {
        w.unplug(&a);
        w.unplug(&b);
    });
    let result = run(&w, &id);
    let c = now(&w);
    println!("実際: 状態={}、理由={:?}、{result}", c.state.label(), c.reason);
    assert!(matches!(c.state, ChangeState::Aborted | ChangeState::Aborting));
    assert!(c.reason.is_some_and(|r| r.contains("d2")) || result.contains("d2"));
}

/// AC-0X84KF6F-15：取り外す HDD のほかにパリティ用が 1 台でも欠けたら中止する。
#[test]
fn ac_0x84kf6f_15_parity_gone_with_target() {
    let w = World::built();
    two_parity(&w);
    files(&w, 8);
    let (a, b) = (w.name_of("d1"), w.name_of("parity2"));
    let id = moved_then(&w, move |w| {
        w.unplug(&a);
        w.unplug(&b);
    });
    let result = run(&w, &id);
    let c = now(&w);
    println!("実際: 状態={}、理由={:?}、{result}", c.state.label(), c.reason);
    assert!(matches!(c.state, ChangeState::Aborted | ChangeState::Aborting));
    assert!(c.reason.is_some_and(|r| r.contains("parity2")) || result.contains("parity2"));
}

/// AC-0X84KF6F-16
#[test]
fn ac_0x84kf6f_16_target_gone_while_copying() {
    let w = World::built();
    files(&w, 8);
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    let gone = w.name_of("d1");
    // 移し始める直前に、取り外す HDD が外れる。
    w.on(" sync", 1, move |w| {
        w.unplug(&gone);
        None
    });
    run(&w, &id);
    let records = w.records(OperationKind::LayoutChange);
    println!("実際: 履歴={:?}", records.iter().map(|r| (r.outcome.label(), r.reason.clone(), r.next.clone())).collect::<Vec<_>>());
    println!("実際: 状態={}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.pool().inspect().unwrap();
    let began = text_of(w.replacement().begin(slot("d1")));
    println!("実際: 交換の開始={began}");
    assert_eq!(began, "受け付けた");
}

/// AC-0X84KF73-01
#[test]
fn ac_0x84kf73_01_six() {
    let w = World::built();
    for i in 0..5 {
        let name = format!("sd{}", (b'f' + i) as char);
        w.plug(&name, "ST-New", &format!("P{i}"), 4 * TB, &format!("2-3.{}", i + 1));
        let id = confirmed(&w, ChangeKind::AddParity, None, Some(&name));
        change(&w).run(&id).unwrap();
    }
    w.plug("sdk", "ST-New", "P9", 4 * TB, "2-3.9");
    let why = refused(request(&w, ChangeKind::AddParity, None, Some("sdk")));
    println!("実際: 割り当て={:?}", slots(&w));
    assert!(why.contains("6 台"));
}

/// データ用を d1 だけにする。
fn single_data(w: &World) {
    for d in ["d4", "d3", "d2"] {
        let id = confirmed(w, ChangeKind::RemoveData, Some(d), None);
        change(w).run(&id).unwrap();
    }
}

/// AC-0X84KF73-03
#[test]
fn ac_0x84kf73_03_content_places() {
    let w = World::built();
    single_data(&w);
    let id = add(&w, ChangeKind::AddParity, 4 * TB);
    run(&w, &id);
    let conf = config(&w);
    let places: Vec<&str> = conf.lines().filter(|l| l.starts_with("content ")).collect();
    println!("実際: content={places:?}");
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(places.len(), 3);
    assert_eq!(places.iter().filter(|p| p.contains("parity")).count(), 1);
    assert_eq!(places.iter().filter(|p| p.contains("/d1/")).count(), 1);
}

/// AC-0X84KF73-04
#[test]
fn ac_0x84kf73_04_same_size() {
    let w = World::built();
    single_data(&w);
    let data = w.disk(&w.name_of("d1")).size;
    let w2 = w.clone();
    let parity = w2.name_of("parity1");
    w.edit(&parity, |d| d.size = data);
    register_size(&w, "parity1", data);
    plug(&w, "sdf", "NEW1", 2 * data);
    let why = refused(request(&w, ChangeKind::AddParity, None, Some("sdf")));
    assert!(why.contains("parity1") && why.contains("バイト"), "{why}");
    assert_eq!(w.disk("sdf").writes, 0);
}

/// 対応表の容量を、HDD の容量に合わせて書き換える。
fn register_size(w: &World, slot: &str, size: u64) {
    let path = w.paths().var("register.json");
    let mut all: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    all["disks"][slot]["identity"]["capacity"] = size.into();
    std::fs::write(&path, all.to_string()).unwrap();
}

/// AC-0X84KF73-06
#[test]
fn ac_0x84kf73_06_equal_size() {
    let w = World::built();
    let largest = ["d1", "d2", "d3", "d4"].iter().map(|d| w.disk(&w.name_of(d)).size).max().unwrap();
    plug(&w, "sdf", "NEW1", largest);
    let c = request(&w, ChangeKind::AddParity, None, Some("sdf")).unwrap();
    println!("実際: 容量={largest}、状態={}", c.state.label());
    assert_eq!(c.state, ChangeState::Requested);
}

/// AC-0X84KF73-07
#[test]
fn ac_0x84kf73_07_read_only() {
    let w = World::built();
    let before = files(&w, 2);
    let id = add(&w, ChangeKind::AddParity, 4 * TB);
    let (name, hash) = before[0].clone();
    w.on("mkfs.xfs", 1, move |w| {
        let saved = w.pool_write("during.txt", "x").is_ok();
        let read = w.pool_hash(&name) == Some(hash.clone());
        println!("実際: 追加している間の保存={saved}、読む={read}");
        assert!(!saved && read);
        None
    });
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Completed);
}

/// AC-0X84KF73-08
#[test]
fn ac_0x84kf73_08_keep_old_parity() {
    let w = World::built();
    files(&w, 8);
    let before = w.disk_hashes("d1");
    let old = w.uuid_of("parity1");
    plug(&w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdf"));
    break_sync(&w, "--force-full sync");
    run(&w, &id);
    println!("実際: parity1 が元の HDD={}", w.uuid_of("parity1") == old);
    aborted(&w);
    assert_eq!(w.uuid_of("parity1"), old);
    assert!(recovered(&w, "d1", "sdg", 3 * TB, &before));
}

/// AC-0X84KF73-09
#[test]
fn ac_0x84kf73_09_two_disks() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddParity, 4 * TB);
    run(&w, &id);
    files(&w, 12);
    let (one, two) = (w.disk_hashes("d1"), w.disk_hashes("d2"));
    w.unplug(&w.name_of("d2"));
    assert!(recovered(&w, "d1", "sdg", 3 * TB, &one));
    w.plug("sdh", "NEW", "N-sdh", 3 * TB, "2-3.5");
    w.pool().inspect().unwrap();
    w.replacement().begin(slot("d2")).unwrap();
    initialize(&w, "sdh");
    restore(&w);
    println!("実際: d2 のファイル={}/{}", w.disk_hashes("d2").len(), two.len());
    assert_eq!(w.disk_hashes("d2"), two);
}

/// AC-0X84KF73-10
#[test]
fn ac_0x84kf73_10_restore_after_renumber() {
    let w = World::built();
    let id = add(&w, ChangeKind::AddParity, 4 * TB);
    run(&w, &id);
    files(&w, 8);
    let before = w.disk_hashes("d1");
    let id = confirmed(&w, ChangeKind::RemoveParity, Some("parity1"), None);
    run(&w, &id);
    assert_eq!(slots(&w).last().unwrap(), "parity1");
    assert!(recovered(&w, "d1", "sdg", 3 * TB, &before));
}

/// AC-0X84KF73-11
#[test]
fn ac_0x84kf73_11_bigger_parity() {
    let w = World::built();
    let old = w.disk(&w.name_of("parity1")).serial;
    plug(&w, "sdf", "NEW1", 8 * TB);
    let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdf"));
    run(&w, &id);
    let unplug = now(&w).unplug;
    w.plug("sdg", "ST-New", "BIG", 8 * TB, "2-3.2");
    let c = request(&w, ChangeKind::AddData, None, Some("sdg")).unwrap();
    println!("実際: 抜いてよい={unplug:?}、8 TB の追加={}", c.state.label());
    assert!(unplug.is_some_and(|u| u.contains(&old)));
    assert_eq!(c.state, ChangeState::Requested);
}

/// AC-0X84KF73-12、AC-0X84KF73-13
#[test]
fn ac_0x84kf73_12_13_restore_after_abort() {
    let w = World::built();
    files(&w, 8);
    let before = w.disk_hashes("d1");
    let id = add(&w, ChangeKind::AddParity, 4 * TB);
    w.on("--force-full sync", 1, |w| {
        w.on("--force-full sync", 1, |w| {
            let c = now(w);
            println!("実際: 中止の後の計算の間の状態={}、プール={}", c.state.label(), w.pool_mode());
            assert_eq!((c.state, w.pool_mode()), (ChangeState::Aborting, "ro"));
            None
        });
        Some(fail(1, "snapraid: error"))
    });
    run(&w, &id);
    aborted(&w);
    assert!(recovered(&w, "d1", "sdg", 3 * TB, &before));
}

pub fn two_parity(w: &World) {
    let id = add(w, ChangeKind::AddParity, 4 * TB);
    change(w).run(&id).unwrap();
}

/// AC-0X84KF73-16
#[test]
fn ac_0x84kf73_16_refuse_other_missing() {
    let w = World::built();
    two_parity(&w);
    w.unplug(&w.name_of("parity1"));
    let why = refused(request(&w, ChangeKind::RemoveParity, Some("parity2"), None));
    assert!(why.contains("parity1") && why.contains("交換"), "{why}");
}

/// AC-0X84KF73-17：欠けたパリティ用そのものを外す変更も始めない。
#[test]
fn ac_0x84kf73_17_remove_missing() {
    let w = World::built();
    two_parity(&w);
    w.unplug(&w.name_of("parity2"));
    let why = refused(request(&w, ChangeKind::RemoveParity, Some("parity2"), None));
    assert!(why.contains("parity2 が欠けています") && why.contains("交換"), "{why}");
}

/// AC-0X84KF51-35-PARITYLATE：確認の画面を開いた後に欠けたら、確認コードを入れても始めない。
#[test]
fn ac_0x84kf51_35_parity_lost_before_code() {
    let w = World::built();
    two_parity(&w);
    plug(&w, "sdg", "NEW2", TB);
    let c = request(&w, ChangeKind::AddData, None, Some("sdg")).unwrap();
    w.unplug(&w.name_of("parity2"));
    let why = text_of(change(&w).confirm(&c.id, &w.code(), "NEW2", false));
    let state = now(&w).state;
    println!("実際: 理由={why}、状態={}、書き込み={}", state.label(), w.disk("sdg").writes);
    assert!(why.contains("parity2") && why.contains("交換"), "{why}");
    assert_eq!(state, ChangeState::Cancelled);
    assert_eq!(w.disk("sdg").writes, 0);
}

/// AC-0X84KF51-36-REPLACED：欠けたパリティ用を交換すると、構成の変更を始められる。
#[test]
fn ac_0x84kf51_36_starts_after_parity_replaced() {
    let w = World::built();
    two_parity(&w);
    files(&w, 4);
    assert!(w.sync().is_success());
    begin_missing(&w, "parity2", "sdg", 4 * TB);
    plug(&w, "sdh", "NEW3", TB);
    refused(request(&w, ChangeKind::AddData, None, Some("sdh")));
    initialize(&w, "sdg");
    restore(&w);
    assert!(w.sync().is_success());
    let r = request(&w, ChangeKind::AddData, None, Some("sdh"));
    println!("実際: 交換の後の依頼={}", text_of(r.clone()));
    assert!(r.is_ok());
}

/// データ用の追加の新しい構成の sync 中に parity2 が欠けて、中止中になったところ。
fn parity_lost_in_new_sync() -> (World, Vec<(String, String)>, String) {
    let w = World::built();
    two_parity(&w);
    let before = files(&w, 8);
    plug(&w, "sdg", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdg"));
    let name = w.name_of("parity2");
    w.on("mkfs.xfs", 1, move |w| {
        let name = name.clone();
        // 始める前の sync と区別するため、初期化の後の sync を待つ。実物の SnapRAID が、欠けたパリティ用で失敗する。
        w.on(" sync", 1, move |w| {
            w.unplug(&name);
            None
        });
        None
    });
    let why = run(&w, &id);
    w.clear_hooks();
    let c = now(&w);
    println!("実際: 状態={}、synced={}、理由={:?}", c.state.label(), c.synced, c.reason);
    assert!(why.contains("parity2/snapraid.parity"), "{why}");
    assert_eq!(c.state, ChangeState::Aborting);
    (w, before, id)
}

/// AC-0X84KF51-38-PARITYLOST、INV-0307-NO-FORCE：途中で欠けたパリティ用が設定にあると sync できないので中止し、交換の後に中止を完了する。
#[test]
fn ac_0x84kf51_38_inv_0307_parity_lost_replaced() {
    let (w, before, _) = parity_lost_in_new_sync();
    begin_missing(&w, "parity2", "sdi", 4 * TB);
    initialize(&w, "sdi");
    restore(&w);
    change(&w).inspect().unwrap();
    report(&w, "交換の後");
    let kept = unchanged(&w, &before);
    println!("実際: 中身={kept}/{}", before.len());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(kept, before.len());
    assert!(w.sync().is_success());
}

/// AC-0X84KF51-38-PARITYLOST、AC-0X84KF51-39-UNCONFIRMED：つなぎ直しただけでは欠けたままで、画面で戻ったことを確認すると中止が完了する。
#[test]
fn ac_0x84kf51_38_39_parity_lost_reconnected() {
    let (w, before, _) = parity_lost_in_new_sync();
    let name = w.name_of("parity2");
    w.replug(&name);
    w.pool().inspect().unwrap();
    change(&w).inspect().unwrap();
    plug(&w, "sdh", "NEW3", TB);
    println!("実際: 確認の前の状態={}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.health().check().unwrap();
    w.replacement().confirm_returned(&w.health().last().unwrap().id).unwrap();
    change(&w).inspect().unwrap();
    report(&w, "確認の後");
    let kept = unchanged(&w, &before);
    println!("実際: 中身={kept}/{}", before.len());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(kept, before.len());
    assert!(w.sync().is_success());
}

/// AC-0X84KF51-39-UNCONFIRMED：欠けたパリティ用をつなぎ直しても、画面で確認するまで変更を始めない。
#[test]
fn ac_0x84kf51_39_reconnected_needs_confirm() {
    let w = World::built();
    two_parity(&w);
    let name = w.name_of("parity2");
    w.unplug(&name);
    w.pool().inspect().unwrap();
    w.replug(&name);
    w.pool().inspect().unwrap();
    plug(&w, "sdh", "NEW3", TB);
    let why = refused(request(&w, ChangeKind::AddData, None, Some("sdh")));
    assert!(why.contains("戻ったことを確認"), "{why}");
    w.health().check().unwrap();
    w.replacement().confirm_returned(&w.health().last().unwrap().id).unwrap();
    assert!(request(&w, ChangeKind::AddData, None, Some("sdh")).is_ok());
}

/// AC-0X84KF51-38-PARITYLOST：確認し直しを待っている間にパリティ用が欠けても、確認を待たずに中止する。
#[test]
fn ac_0x84kf51_38_parity_lost_while_reconfirming() {
    let w = World::built();
    two_parity(&w);
    plug(&w, "sdg", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdg"));
    let d1 = w.name_of("d1");
    w.on("mkfs.xfs", 1, move |w| {
        w.edit(&d1, |d| d.smart.reallocated = 80);
        None
    });
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Reconfirming);
    w.unplug(&w.name_of("parity2"));
    w.pool().inspect().unwrap();
    change(&w).inspect().unwrap();
    report(&w, "点検の後");
    assert_eq!(now(&w).state, ChangeState::Aborting);
}

/// 新しい構成の sync を、記録の保存まで進めたところで `slot` の HDD を抜いて失敗させる。
fn lose_in_new_sync(w: &World, nth: u32, slot: &str) {
    let name = w.name_of(slot);
    w.on(" sync", nth, {
        let mut count = 0;
        move |w: &World| {
            count += 1;
            if count < nth {
                return None;
            }
            w.run_until_saved();
            w.unplug(&name);
            Some(fail(1, "snapraid: error"))
        }
    });
}

/// AC-0X84KF51-37-REPLACE：データ用の追加の新しい構成の sync 中に欠けて中止になったら、交換すると中止が終わる。
#[test]
fn ac_0x84kf51_37_replace_data_while_aborting() {
    let w = World::built();
    let before = files(&w, 8);
    assert!(w.sync().is_success());
    let id = add(&w, ChangeKind::AddData, TB);
    lose_in_new_sync(&w, 2, "d2");
    let result = text_of(change(&w).run(&id));
    println!("実際: 結果={result}、状態={}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.clear_hooks();
    begin_missing(&w, "d2", "sdg", 3 * TB);
    initialize(&w, "sdg");
    restore(&w);
    change(&w).inspect().unwrap();
    report(&w, "交換の後");
    println!("実際: 状態={}、中身={}/{}", now(&w).state.label(), unchanged(&w, &before), before.len());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(unchanged(&w, &before), before.len());
    assert!(w.sync().is_success());
}

/// AC-0X84KF51-41-REUSE：追加しようとして中止になった HDD は切り離され、欠けた d2 の交換先に使える。予備の HDD はこの 1 台だけ。
#[test]
fn ac_0x84kf51_41_added_disk_as_replacement() {
    added_as_replacement(None);
}

/// AC-0X84KF51-41-REUSE：追加しようとした HDD を別の端子に差し直して交換先にしても、抜いてよいとは表示しない。
#[test]
fn ac_0x84kf51_41_added_disk_moved_port() {
    added_as_replacement(Some("2-4.1"));
}

fn added_as_replacement(port: Option<&str>) {
    let w = World::built();
    let before = files(&w, 8);
    assert!(w.sync().is_success());
    let id = add(&w, ChangeKind::AddData, 3 * TB);
    lose_in_new_sync(&w, 2, "d2");
    let result = text_of(change(&w).run(&id));
    println!("実際: 結果={result}、状態={}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.clear_hooks();
    w.pool().inspect().unwrap();
    w.replacement().begin(slot("d2")).unwrap();
    if let Some(port) = port {
        w.edit("sdf", |d| d.port = port.into());
    }
    initialize(&w, "sdf");
    restore(&w);
    change(&w).inspect().unwrap();
    report(&w, "交換の後");
    println!("実際: 状態={}、中身={}/{}", now(&w).state.label(), unchanged(&w, &before), before.len());
    println!("実際: 抜いてよい={:?}", now(&w).unplug);
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(now(&w).unplug, None);
    assert_eq!(unchanged(&w, &before), before.len());
    assert!(w.sync().is_success());
}

/// AC-0X84KF51-40-BLIP：新しい構成の sync 中に欠けたパリティ用が、元に戻す前につながり直しても、画面で確認するまで中止を完了しない。
#[test]
fn ac_0x84kf51_40_parity_blip_needs_confirm() {
    let w = World::built();
    two_parity(&w);
    let before = files(&w, 8);
    plug(&w, "sdg", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdg"));
    let name = w.name_of("parity2");
    w.on("mkfs.xfs", 1, move |w| {
        let name = name.clone();
        w.on(" sync", 1, move |w| {
            w.unplug(&name);
            let name = name.clone();
            // 欠けを調べた後の、最初の切り離しでつながり直す。
            w.on("umount", 1, move |w| {
                w.replug(&name);
                None
            });
            Some(fail(1, "snapraid: error"))
        });
        None
    });
    run(&w, &id);
    w.clear_hooks();
    w.pool().inspect().unwrap();
    change(&w).inspect().unwrap();
    let missing = w.pool().missing().unwrap();
    println!("実際: 状態={}、欠け={missing:?}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    assert_eq!(missing, vec![slot("parity2")]);
    w.health().check().unwrap();
    w.replacement().confirm_returned(&w.health().last().unwrap().id).unwrap();
    change(&w).inspect().unwrap();
    report(&w, "確認の後");
    println!("実際: 状態={}、中身={}/{}", now(&w).state.label(), unchanged(&w, &before), before.len());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(unchanged(&w, &before), before.len());
}

/// AC-0X84KF6F-17-WAITGONE：移す前の sync の確認し直しを待っている間に、取り外す d1 が欠けたら中止する。
#[test]
fn ac_0x84kf6f_17_target_lost_while_reconfirming() {
    let w = World::built();
    files(&w, 8);
    assert!(w.sync().is_success());
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    w.edit(&w.name_of("d2"), |d| d.smart.reallocated = 80);
    run(&w, &id);
    assert_eq!(now(&w).state, ChangeState::Reconfirming);
    w.unplug(&w.name_of("d1"));
    w.pool().inspect().unwrap();
    change(&w).inspect().unwrap();
    report(&w, "点検の後");
    println!("実際: 状態={}、理由={:?}", now(&w).state.label(), now(&w).reason);
    assert_eq!(now(&w).state, ChangeState::Aborting);
}

/// INV-0X82DCQJ-INTEGRATE：新しい構成の sync の後に、追加した HDD がマウントできなければ、欠けとして登録して完了する。
#[test]
fn inv_0x82dcqj_integrate_new_disk_gone() {
    let w = World::built();
    files(&w, 1);
    let id = add(&w, ChangeKind::AddData, TB);
    w.on("mkfs.xfs", 1, |w| {
        open_file(w, "docs/f000.txt");
        None
    });
    let _ = run(&w, &id);
    w.unplug("sdf");
    std::fs::remove_dir_all(w.paths().at("/proc/100")).unwrap();
    for _ in 0..2 {
        w.advance(60);
        kuramori::entry::startup::Ticker::default().tick(&w.env());
    }
    report(&w, "組み込みの前に抜けた");
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert!(slots(&w).contains(&"d5".to_string()));
    assert_eq!(w.pool().missing().unwrap().len(), 1);
    assert_eq!(w.pool_mode(), "ro");
}
