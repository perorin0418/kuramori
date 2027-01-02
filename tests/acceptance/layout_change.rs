//! 構成の変更（データ用の追加・取り外し、パリティ用の追加・取り外し・変更）。

use crate::steps::{body, slot, text_of};
use crate::web::Browser;
use crate::world::{TB, World, fail};
use kuramori::foundation::domain::port::{Cmd, Exec};
use kuramori::foundation::domain::problem::Outcome;
use kuramori::foundation::infrastructure::system::SystemExec;
use kuramori::foundation::presentation::jobs::Jobs;
use kuramori::sharing::application::trash::Trash;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::change_guard::{layout_change, resume_change};
use kuramori::protection::domain::sync_run::RunState;
use kuramori::provisioning::application::change::{Change, Request};
use kuramori::provisioning::domain::layout_change::{ChangeKind, ChangeState, LayoutChange};

pub fn change(w: &World) -> Change {
    layout_change(w.env())
}

/// 6 台目の HDD を、動いている状態で接続する。
pub fn plug(w: &World, name: &str, serial: &str, size: u64) {
    let port = format!("2-1.{}", 6 + w.state().disks.len() - 5);
    w.plug(name, "ST-New", serial, size, &port);
}

pub fn request(w: &World, kind: ChangeKind, target: Option<&str>, disk: Option<&str>) -> Outcome<LayoutChange> {
    change(w).request(&Request { kind, target: target.map(slot), disk_key: disk.map(|d| w.key(d)) })
}

pub fn confirmed(w: &World, kind: ChangeKind, target: Option<&str>, disk: Option<&str>) -> String {
    let c = request(w, kind, target, disk).unwrap();
    let serial = disk.map(|d| w.disk(d).serial).unwrap_or_default();
    change(w).confirm(&c.id, &w.code(), &serial, false).unwrap();
    c.id
}

pub fn now(w: &World) -> LayoutChange {
    change(w).current().unwrap().unwrap()
}

pub fn slots(w: &World) -> Vec<String> {
    w.inventory().register().unwrap().unwrap().disks.keys().map(|s| s.name()).collect()
}

pub fn config(w: &World) -> String {
    std::fs::read_to_string(w.paths().at("/etc/snapraid.conf")).unwrap()
}

/// プールにいくつかファイルを置いて sync し、名前とハッシュ値を返す。
pub fn files(w: &World, count: usize) -> Vec<(String, String)> {
    let names: Vec<String> = (0..count).map(|i| format!("docs/f{i:03}.txt")).collect();
    for (i, n) in names.iter().enumerate() {
        w.pool_write(n, body(i)).unwrap();
    }
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    names.iter().map(|n| (n.clone(), w.pool_hash(n).unwrap())).collect()
}

pub fn unchanged(w: &World, before: &[(String, String)]) -> usize {
    before.iter().filter(|(n, h)| w.pool_hash(n).as_ref() == Some(h)).count()
}

pub fn report(w: &World, label: &str) {
    let c = now(w);
    let records = w.records(OperationKind::LayoutChange);
    println!(
        "実際[{label}]: 状態={}、割り当て={:?}、プール={} {:?}、履歴={:?}、理由={:?}",
        c.state.label(),
        slots(w),
        w.pool_mode(),
        w.pool_branches(),
        records.iter().map(|r| (r.outcome.label(), r.target.clone())).collect::<Vec<_>>(),
        c.reason
    );
}

/// AC-0004-24：データ用の追加。確認は 1 回で、初期化の確認コードは求めない。
/// AC-0005-42-TEMPKEPT と FEAT-0X84KF5P：追加した HDD がプールと snapraid.conf に入り、管理用のファイルができる。
#[test]
fn ac_0x84kf5p_add_data() {
    let w = World::built();
    let before = files(&w, 6);
    plug(&w, "sdf", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    change(&w).run(&id).unwrap();
    report(&w, "追加");
    println!("実際: conf={}", config(&w));
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(slots(&w), ["d1", "d2", "d3", "d4", "d5", "parity1"]);
    assert_eq!(w.pool_mode(), "rw");
    assert!(w.pool_branches().contains(&"d5".to_string()));
    assert!(config(&w).contains("data d5 "));
    assert!(w.paths().disk("d5").join(".kuramori-keep-d5").exists());
    assert_eq!(unchanged(&w, &before), before.len());
    assert_eq!(w.outcomes(OperationKind::LayoutChange), [OperationOutcome::Succeeded]);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// AC-0X84KF6F-12-REMOVED、AC-0X84KF51-31-UNPLUG：データ用の取り外し。ファイルは残りの HDD に移り、外した HDD は抜いてよいと示す。
#[test]
fn ac_0x84kf6f_remove_data() {
    let w = World::built();
    let before = files(&w, 8);
    let moved = w.disk_hashes("d1").iter().filter(|(p, _)| p.starts_with("docs/")).count();
    let serial = w.disk(&w.name_of("d1")).serial;
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    change(&w).run(&id).unwrap();
    report(&w, "取り外し");
    let c = now(&w);
    println!("実際: d1 にあったファイル={moved}、残った中身={}/{}、抜いてよい={:?}", unchanged(&w, &before), before.len(), c.unplug);
    assert!(moved > 0);
    assert_eq!(c.state, ChangeState::Completed);
    assert_eq!(slots(&w), ["d2", "d3", "d4", "parity1"]);
    assert_eq!(unchanged(&w, &before), before.len());
    assert!(c.unplug.unwrap().contains(&serial));
    assert!(!w.is_mounted(&w.mount_point("d1")));
    assert!(!config(&w).contains("data d1 "));
    assert_eq!(w.outcomes(OperationKind::LayoutChange), [OperationOutcome::Succeeded]);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// FEAT-0X84KF73：パリティ用の追加。2 つ目のパリティを計算する。
#[test]
fn ac_0x84kf73_add_parity() {
    let w = World::built();
    files(&w, 4);
    plug(&w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(&w, ChangeKind::AddParity, None, Some("sdf"));
    change(&w).run(&id).unwrap();
    report(&w, "パリティ追加");
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(slots(&w), ["d1", "d2", "d3", "d4", "parity1", "parity2"]);
    assert!(config(&w).contains("2-parity "));
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// FEAT-0X84KF73：parity1 を取り外すと、parity2 が parity1 になる。
#[test]
fn ac_0x84kf73_remove_parity_renumbers() {
    let w = World::built();
    files(&w, 4);
    plug(&w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(&w, ChangeKind::AddParity, None, Some("sdf"));
    change(&w).run(&id).unwrap();
    let kept = w.uuid_of("parity2");
    let id = confirmed(&w, ChangeKind::RemoveParity, Some("parity1"), None);
    let result = change(&w).run(&id);
    report(&w, "parity1 の取り外し");
    println!("実際: 結果={}、parity1 の UUID が元の parity2={}", text_of(result), w.uuid_of("parity1") == kept);
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(slots(&w), ["d1", "d2", "d3", "d4", "parity1"]);
    assert_eq!(w.uuid_of("parity1"), kept);
    assert!(!config(&w).contains("2-parity "));
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// FEAT-0X84KF73：パリティ用を別の HDD に変える。古い HDD は抜いてよいと示す。
#[test]
fn ac_0x84kf73_swap_parity() {
    let w = World::built();
    let before = files(&w, 4);
    let old = w.disk(&w.name_of("parity1")).serial;
    plug(&w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdf"));
    let result = change(&w).run(&id);
    report(&w, "パリティの変更");
    println!("実際: 結果={}、抜いてよい={:?}", text_of(result), now(&w).unplug);
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(w.name_of("parity1"), "sdf");
    assert!(now(&w).unplug.unwrap().contains(&old));
    assert_eq!(unchanged(&w, &before), before.len());
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// INV-0X82DCMH-LAYOUT-START と INV-0X82DCNQ-LAYOUT-DISKS：始められない依頼は、書き込まずに断る。
#[test]
fn inv_0x82dcmh_refusals() {
    let w = World::built();
    let only_parity = text_of(request(&w, ChangeKind::RemoveParity, Some("parity1"), None));
    plug(&w, "sdf", "NEW1", TB);
    let small = text_of(request(&w, ChangeKind::AddParity, None, Some("sdf")));
    let first = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    let second = text_of(request(&w, ChangeKind::RemoveData, Some("d1"), None));
    change(&w).cancel(&first.id).unwrap();
    w.unplug(&w.name_of("d2"));
    let missing = text_of(request(&w, ChangeKind::RemoveData, Some("d1"), None));
    println!("実際: パリティ 1 台={only_parity}\n小さいパリティ={small}\nほかの変更={second}\n欠け={missing}");
    assert!(only_parity.contains("1 台"));
    assert!(small.contains("容量") || small.contains("以上"));
    assert!(second.contains("ほかの構成の変更"));
    assert!(missing.contains("d2"));
    assert_eq!(w.disk("sdf").writes, 0);
    assert_eq!(w.outcomes(OperationKind::LayoutChange), [OperationOutcome::Cancelled]);
}

/// AC-0X84KF51-17-INITFAIL：初期化に失敗したら自動で中止し、元の構成で使える。
#[test]
fn ac_0x84kf51_17_init_failure() {
    let w = World::built();
    let before = files(&w, 4);
    plug(&w, "sdf", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    w.on("mkfs.xfs", 1, |_| Some(fail(1, "mkfs.xfs: error")));
    let result = text_of(change(&w).run(&id));
    report(&w, "初期化の失敗");
    println!("実際: 結果={result}");
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(slots(&w), ["d1", "d2", "d3", "d4", "parity1"]);
    assert_eq!(w.pool_mode(), "rw");
    assert_eq!(unchanged(&w, &before), before.len());
    assert_eq!(w.outcomes(OperationKind::LayoutChange), [OperationOutcome::Cancelled]);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// REQ：移動の途中で電源が切れたら、起動した後に続きから終える。
#[test]
fn inv_0x82dcr6_resume_after_power_cut() {
    let w = World::built();
    let before = files(&w, 8);
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    // 移動の後の、新しい構成の sync で電源が切れる。
    w.cut_power_at("--force-empty sync");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    w.start_service();
    println!("実際: 再起動の直後の状態={}", now(&w).state.label());
    resume_change(&w.env()).unwrap();
    report(&w, "再開");
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(unchanged(&w, &before), before.len());
}

/// AC-0X84KF51-16-BYHAND：中止すると、コピーしたものを消して、元の構成で sync する。
#[test]
fn ac_0x84kf51_16_abort_after_power_cut() {
    let w = World::built();
    let before = files(&w, 8);
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    w.cut_power_at("--force-empty sync");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    let originals = w.disk_hashes("d1");
    change(&w).abort(&id).unwrap();
    report(&w, "中止");
    let copies = ["d2", "d3", "d4"].iter().flat_map(|d| w.disk_hashes(d)).filter(|(p, _)| p.contains("kuramori-moving")).count();
    println!("実際: d1 のファイル={}、書きかけ={copies}、中身={}/{}", w.disk_hashes("d1").len(), unchanged(&w, &before), before.len());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(w.disk_hashes("d1"), originals);
    assert_eq!(copies, 0);
    assert_eq!(unchanged(&w, &before), before.len());
    assert_eq!(w.pool_mode(), "rw");
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// 新しい構成の sync を実行している間に、中止を受け付けさせる。`stopped` なら sync は途中で止まり、そうでなければ成功で終わる。
fn abort_at_new_sync(w: &World, kind: ChangeKind, id: &str, stopped: bool) {
    let id = id.to_string();
    let hook = move |w: &World| {
        // 同じマウント先の HDD を差し替えた後の点検は、欠けにしない。
        w.pool().inspect().unwrap();
        let missing = w.pool().missing().unwrap();
        println!("実際: sync の実行中の欠け={:?}", missing);
        assert!(missing.is_empty());
        change(w).abort(&id).unwrap();
        println!("実際: sync の実行中に中止を受け付けた");
        if stopped { w.stopped_midway() } else { None }
    };
    match kind {
        ChangeKind::RemoveData => w.on("--force-empty sync", 1, hook),
        ChangeKind::AddData => {
            // 始める前の sync と区別するため、初期化の後の sync を待つ。
            let mut hook = Some(hook);
            w.on("mkfs.xfs", 1, move |w| {
                if let Some(hook) = hook.take() {
                    w.on(" sync", 1, hook);
                }
                None
            });
        }
        _ => w.on("--force-full sync", 1, hook),
    }
}

/// AC-0X84KF51-16-BYHAND：新しい構成の sync が動いている間の中止は、sync が成功で終わっても、途中で止まっても、元の構成に戻す。
#[test]
fn ac_0x84kf51_16_abort_during_new_sync() {
    for kind in [ChangeKind::AddData, ChangeKind::RemoveData, ChangeKind::AddParity, ChangeKind::SwapParity, ChangeKind::RemoveParity] {
        for stopped in [false, true] {
            let w = World::built();
            // パリティ用の取り外しは、番号を付け替える方を確かめる。
            if kind == ChangeKind::RemoveParity {
                crate::layout_cases::two_parity(&w);
            }
            let before = files(&w, 8);
            let originals = w.disk_hashes("d1");
            let (slots_before, config_before) = (slots(&w), config(&w));
            let id = match kind {
                ChangeKind::RemoveData => confirmed(&w, kind, Some("d1"), None),
                ChangeKind::RemoveParity => confirmed(&w, kind, Some("parity1"), None),
                ChangeKind::SwapParity => {
                    plug(&w, "sdg", "NEW9", 4 * TB);
                    confirmed(&w, kind, Some("parity1"), Some("sdg"))
                }
                _ => {
                    plug(&w, "sdf", "NEW1", if kind == ChangeKind::AddData { TB } else { 4 * TB });
                    confirmed(&w, kind, None, Some("sdf"))
                }
            };
            abort_at_new_sync(&w, kind, &id, stopped);
            let jobs = Jobs::default();
            let (work, work_id) = (change(&w), id.clone());
            jobs.start("構成の変更", w.state().now, move || work.run(&work_id)).unwrap();
            jobs.wait();
            let result = format!("{:?}", jobs.failed());
            let syncs = w.outcomes(OperationKind::Sync);
            report(&w, "sync の実行中の中止");
            let kept = unchanged(&w, &before);
            println!("実際: 種類={}、途中で停止={stopped}、結果={result}、中身={kept}/{}、処理の失敗={result}、sync の履歴={:?}", kind.label(), before.len(), syncs.iter().map(|o| o.label()).collect::<Vec<_>>());
            assert!(jobs.failed().is_none());
            assert!(!syncs.contains(&OperationOutcome::Failed));
            assert_eq!(now(&w).state, ChangeState::Aborted);
            assert!(!now(&w).synced);
            assert_eq!(slots(&w), slots_before);
            assert_eq!(config(&w), config_before);
            assert_eq!(w.disk_hashes("d1"), originals);
            assert_eq!(kept, before.len());
            assert_eq!(w.pool_mode(), "rw");
            assert_eq!(w.outcomes(OperationKind::LayoutChange).last(), Some(&OperationOutcome::Cancelled));
            assert!(matches!(w.sync(), RunState::Succeeded { .. }));
        }
    }
}

/// AC-0X84KF51-16-BYHAND：実際の OS では、中止の印ができたら、動いているコマンドに終了を指示して、終わるまで待つ。
#[test]
fn ac_0x84kf51_16_stops_running_command() {
    let mark = std::env::temp_dir().join(format!("kuramori-stop-{}", std::process::id()));
    let _ = std::fs::remove_file(&mark);
    let later = mark.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::write(later, b"x").unwrap();
    });
    let started = std::time::Instant::now();
    let result = SystemExec.run(&Cmd::new("sleep", &["30"]).timeout(0).stop_when(&mark));
    let seconds = started.elapsed().as_secs();
    writer.join().unwrap();
    let _ = std::fs::remove_file(&mark);
    println!("実際: 結果={result:?}、経過秒={seconds}");
    assert!(result.is_err());
    assert!(seconds < 10);
}

/// AC-0X84KF51-25-MIDCOPY、26-MIDINIT、27-MIDSYNC：サービスの起動の経路で、動作の試験の続きの後に、構成の変更も続ける。
#[test]
fn ac_0x84kf51_25_26_27_resumes_at_startup() {
    for cut in ["mkfs.xfs", "--force-empty sync"] {
        let w = World::built();
        let before = files(&w, 8);
        let id = if cut == "mkfs.xfs" {
            plug(&w, "sdf", "NEW1", TB);
            confirmed(&w, ChangeKind::AddData, None, Some("sdf"))
        } else {
            confirmed(&w, ChangeKind::RemoveData, Some("d1"), None)
        };
        w.cut_power_at(cut);
        w.until_power_cut(|| change(&w).run(&id));
        w.clear_hooks();
        // 起動した直後で、まだ続きを始めていない画面。
        let stopped = Browser::new(&w).see("/");
        assert!(!stopped.contains("終わるのを待ってください。終わるまで"));
        assert!(stopped.contains("構成の変更が途中で止まっています"));
        kuramori::entry::startup::wire();
        kuramori::entry::startup::recover(&w.env());
        let jobs = Jobs::default();
        kuramori::entry::startup::resume(&w.env(), &jobs).unwrap();
        jobs.wait();
        report(&w, "起動の後");
        let state = now(&w).state;
        println!("実際: 電源断={cut}、処理の失敗={:?}、中身={}/{}", jobs.failed(), unchanged(&w, &before), before.len());
        // 初期化の途中だった追加は中止にして元に戻し、ほかは続きから終える。
        assert_eq!(state, if cut == "mkfs.xfs" { ChangeState::Aborted } else { ChangeState::Completed });
        assert_eq!(unchanged(&w, &before), before.len());
    }
}

/// AC-0X84KF51-29-COUNT：件数の上限を超えていたら停止し、確認コードで 1 回だけ通すと続きを進める。
#[test]
fn ac_0x84kf51_29_count_limit() {
    let w = World::built();
    let before = files(&w, 3);
    for i in 0..101 {
        w.pool_write(&format!("many/{i}.txt"), body(i)).unwrap();
    }
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    for i in 0..101 {
        std::fs::remove_file(w.paths().pool().join(format!("many/{i}.txt"))).unwrap();
    }
    w.sync_pool();
    plug(&w, "sdf", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    change(&w).run(&id).unwrap();
    report(&w, "上限");
    assert_eq!(now(&w).state, ChangeState::Reconfirming);
    assert_eq!(w.disk("sdf").writes, 0);
    change(&w).confirm(&id, &w.code(), "", false).unwrap();
    change(&w).run(&id).unwrap();
    report(&w, "通した後");
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(unchanged(&w, &before), before.len());
}

/// REQ-07：変更の間は、定時の sync を行わない。
#[test]
fn req_07_no_scheduled_sync_during_change() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    w.cut_power_at("mkfs.xfs");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    let state = w.sync();
    println!("実際: sync={}、{}", state.outcome().label(), state.reason());
    assert!(matches!(state, RunState::Held { .. }));
    w.start_service();
    resume_change(&w.env()).unwrap();
    report(&w, "初期化中の電源断");
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(slots(&w).len(), 5);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
}

/// AC-0X84KF51-19-DATAMID：対象でないデータ用の HDD が欠けたら、自動で中止する。
#[test]
fn ac_0x84kf51_19_data_missing_mid_change() {
    let w = World::built();
    files(&w, 4);
    plug(&w, "sdf", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    let gone = w.name_of("d2");
    w.on("mkfs.xfs", 1, move |w| {
        w.unplug(&gone);
        None
    });
    let result = text_of(change(&w).run(&id));
    report(&w, "d2 の欠け");
    println!("実際: 結果={result}");
    println!("実際: 状態={}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    assert_eq!(slots(&w).len(), 5);
}


const DAY: i64 = 24 * 3600;

/// Pi のプロセスが、プールのファイルを開いている状態にする。
pub fn open_file(w: &World, rel: &str) {
    let fd = w.paths().at("/proc/100/fd");
    std::fs::create_dir_all(&fd).unwrap();
    std::os::unix::fs::symlink(w.paths().pool().join(rel), fd.join("3")).unwrap();
}

pub fn waiting_display(w: &World) -> String {
    w.confirmation().waiting().unwrap().unwrap().operation.display
}

pub fn refused(result: Outcome<LayoutChange>) -> String {
    assert!(result.is_err(), "始まってしまった");
    let text = text_of(result);
    println!("実際: 断った理由={text}");
    text
}

/// AC-0X84KF51-01-OPENPARITY：開いているファイルがあると始めず、読み取り専用にもしない。
#[test]
fn ac_0x84kf51_01_open_files() {
    let w = World::built();
    files(&w, 1);
    plug(&w, "sdf", "NEW1", 4 * TB);
    open_file(&w, "docs/f000.txt");
    let why = refused(request(&w, ChangeKind::AddParity, None, Some("sdf")));
    println!("実際: プール={}", w.pool_mode());
    assert!(why.contains("f000.txt"));
    assert_eq!(w.pool_mode(), "rw");
}

/// AC-0X84KF51-02-DATAGONE と AC-0X84KF51-03-ALLPARITY（パリティ用が欠けている）：欠けていると始めず、交換を案内する。
#[test]
fn ac_0x84kf51_02_03_missing_disks() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    w.unplug(&w.name_of("d2"));
    let data = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    let w2 = World::built();
    plug(&w2, "sdf", "NEW1", TB);
    w2.unplug(&w2.name_of("parity1"));
    let parity = refused(request(&w2, ChangeKind::AddData, None, Some("sdf")));
    println!("実際: 書き込み={}/{}", w.disk("sdf").writes, w2.disk("sdf").writes);
    assert!(data.contains("d2") && data.contains("交換"));
    assert!(parity.contains("パリティ") && parity.contains("交換"));
    assert_eq!((w.disk("sdf").writes, w2.disk("sdf").writes), (0, 0));
}

/// AC-0X84KF51-06-UNTESTED、AC-0X84KF51-07-ONEPARITY：試験をしていなくても確認の画面が開き、1 台のリスクを示す。
#[test]
fn ac_0x84kf51_07_one_parity_warning() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    let shown = waiting_display(&w);
    println!("実際: 確認の表示={shown}");
    assert!(shown.contains("故障すると、ファイルを戻せないことがあります"), "{shown}");
}

/// AC-0X84KF51-08-PARITYSTOP：パリティ用の追加では、中止したときの影響を示す。
#[test]
fn ac_0x84kf51_08_parity_stop_warning() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", 4 * TB);
    request(&w, ChangeKind::AddParity, None, Some("sdf")).unwrap();
    let shown = waiting_display(&w);
    println!("実際: 確認の表示={shown}");
    assert!(shown.contains("中止") && shown.contains("復元できない"), "{shown}");
}

/// AC-0X84KF51-12-ONCE、AC-0X84KF51-13-NOCODE、AC-0X84KF51-20-TOOLATE：確認コードは 1 回だけ使え、無ければ書き込まない。
#[test]
fn ac_0x84kf51_12_13_20_code_and_too_late() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let c = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    let serial = w.disk("sdf").serial;
    let none = text_of(change(&w).confirm(&c.id, "", &serial, false));
    let direct = text_of(change(&w).run(&c.id));
    let writes = w.disk("sdf").writes;
    let code = w.code();
    change(&w).confirm(&c.id, &code, &serial, false).unwrap();
    let again = text_of(change(&w).confirm(&c.id, &code, &serial, false));
    change(&w).run(&c.id).unwrap();
    let late = text_of(change(&w).abort(&c.id));
    println!("実際: コードなし={none}、直接の実行={direct}、書き込み={writes}、2 回目={again}、完了後の中止={late}");
    assert_eq!(writes, 0);
    assert!(none.contains("確認") && again != "ok" && !again.is_empty());
    assert_eq!(now(&w).state, ChangeState::Completed);
    assert_eq!(w.outcomes(OperationKind::LayoutChange), [OperationOutcome::Succeeded]);
}

/// AC-0X84KF51-15-HASDATA：中身のある HDD は、「退避済みか不要」を選ばないと始められない。
#[test]
fn ac_0x84kf51_15_disk_with_data() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    w.fill("sdf", &[("old/photo.jpg", "x")]);
    let c = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    let shown = waiting_display(&w);
    let result = text_of(change(&w).confirm(&c.id, &w.code(), &w.disk("sdf").serial, false));
    println!("実際: 表示={shown}、結果={result}、書き込み={}", w.disk("sdf").writes);
    assert!(shown.contains("old"), "{shown}");
    assert!(result.contains("退避"), "{result}");
    assert_eq!(w.disk("sdf").writes, 0);
}

/// AC-0X84KF51-31-UNPLUG、AC-0X84KF51-33-HISTORY、AC-0X84KF51-34-WRITABLE と AC-0X84KF6F-12-REMOVED。
#[test]
fn ac_0x84kf51_33_history_after_remove() {
    let w = World::built();
    files(&w, 4);
    let serial = w.disk(&w.name_of("d3")).serial;
    let old = w.name_of("d3");
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d3"), None);
    change(&w).run(&id).unwrap();
    let records = w.records(OperationKind::LayoutChange);
    let written = w.pool_write("after.txt", "x").is_ok();
    println!(
        "実際: 履歴={:?}、保存={written}、抜いてよい={:?}、d3 のマウント={}",
        records.iter().map(|r| (r.outcome.label(), r.target.clone())).collect::<Vec<_>>(),
        now(&w).unplug,
        w.is_mounted(&w.mount_point("d3"))
    );
    assert_eq!(records.len(), 1);
    assert!(records[0].target.contains("d3"));
    assert!(written);
    assert!(now(&w).unplug.unwrap().contains(&serial));
    assert_ne!(old, "");
    assert!(!w.is_mounted(&w.mount_point("d3")));
    assert!(!w.pool_branches().contains(&"d3".to_string()));
}

/// AC-0X84KF5P-02-NEXT：空いている一番小さい番号を割り当てる。
#[test]
fn ac_0x84kf5p_02_next_slot() {
    let w = World::built();
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d3"), None);
    change(&w).run(&id).unwrap();
    plug(&w, "sdf", "NEW1", TB);
    let c = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    println!("実際: 割り当て名={}", c.target);
    assert_eq!(c.target.name(), "d3");
}

/// AC-0X84KF5P-04-TOOBIG と AC-0X84KF73-05-SMALL：容量の条件を満たさなければ、書き込まずに断る。
#[test]
fn ac_0x84kf5p_04_capacity() {
    let w = World::built();
    let parity = w.disk(&w.name_of("parity1")).size;
    let largest = w.disk(&w.name_of("d1")).size.max(w.disk(&w.name_of("d2")).size);
    plug(&w, "sdf", "NEW1", parity + 1);
    let big = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    let w2 = World::built();
    plug(&w2, "sdf", "NEW1", largest - 1);
    let small = refused(request(&w2, ChangeKind::AddParity, None, Some("sdf")));
    println!("実際: 一番大きいデータ用={largest}、書き込み={}/{}", w.disk("sdf").writes, w2.disk("sdf").writes);
    assert!(big.contains("パリティ"));
    assert!(!small.is_empty());
    assert_eq!((w.disk("sdf").writes, w2.disk("sdf").writes), (0, 0));
}

/// AC-0X84KF5P-07-MOVED：確認の画面の後に差し替えたら、始めない。
#[test]
fn ac_0x84kf5p_07_moved_port() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let c = request(&w, ChangeKind::AddData, None, Some("sdf")).unwrap();
    w.unplug("sdf");
    w.plug("sdg", "ST-New", "NEW1", TB, "2-2.4");
    let result = text_of(change(&w).confirm(&c.id, &w.code(), "NEW1", false));
    println!("実際: 結果={result}、書き込み={}", w.disk("sdg").writes);
    assert!(result.contains("調査") || result.contains("調べ"), "{result}");
    assert_eq!(w.disk("sdg").writes, 0);
}

/// AC-0X84KF6F-03-LAST と AC-0X84KF73-02-LASTONE：最後の 1 台は取り外せない。
#[test]
fn ac_0x84kf6f_03_last_one() {
    let w = World::built();
    let parity = refused(request(&w, ChangeKind::RemoveParity, Some("parity1"), None));
    for d in ["d4", "d3", "d2"] {
        let id = confirmed(&w, ChangeKind::RemoveData, Some(d), None);
        change(&w).run(&id).unwrap();
    }
    let data = refused(request(&w, ChangeKind::RemoveData, Some("d1"), None));
    println!("実際: 残り={:?}", slots(&w));
    assert!(parity.contains("1 台"));
    assert!(data.contains("1 台"));
}

/// AC-0X84KF6F-04-SAME：内容、権限、更新時刻、リンクがそのまま移る。
#[test]
fn ac_0x84kf6f_04_same_attributes() {
    let w = World::built();
    w.disk_write("d1", "a/real.txt", "naka");
    w.disk_write("d1", "ごみ箱/old.txt", "sute");
    let d1 = w.paths().disk("d1");
    std::fs::create_dir_all(d1.join("empty")).unwrap();
    std::fs::set_permissions(d1.join("a/real.txt"), std::fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink("real.txt", d1.join("a/link")).unwrap();
    std::fs::hard_link(d1.join("a/real.txt"), d1.join("a/hard.txt")).unwrap();
    let before = std::fs::metadata(d1.join("a/real.txt")).unwrap();
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    change(&w).run(&id).unwrap();
    let pool = w.paths().pool();
    let at = |rel: &str| ["d2", "d3", "d4"].iter().map(|d| w.paths().disk(d).join(rel)).find(|p| p.symlink_metadata().is_ok()).unwrap();
    let after = std::fs::metadata(at("a/real.txt")).unwrap();
    let hard = std::fs::metadata(at("a/hard.txt")).unwrap();
    println!(
        "実際: 権限={:o}→{:o}、更新時刻={}→{}、リンク={:?}、ハードリンク={}、空のフォルダ={}、プール={}",
        before.mode(),
        after.mode(),
        before.mtime(),
        after.mtime(),
        std::fs::read_link(at("a/link")),
        after.ino() == hard.ino(),
        pool.join("empty").exists() || at("empty").is_dir(),
        w.pool_hash("a/real.txt").is_some()
    );
    assert_eq!((after.mode(), after.mtime(), after.uid(), after.gid()), (before.mode(), before.mtime(), before.uid(), before.gid()));
    assert_eq!(std::fs::read_link(at("a/link")).unwrap().to_string_lossy(), "real.txt");
    assert_eq!(after.ino(), hard.ino());
    assert!(at("empty").is_dir());
    assert_eq!(std::fs::read_to_string(at("ごみ箱/old.txt")).unwrap(), "sute");
}

/// AC-0X84KF6F-06-TEMPNAME：一時の名前と同じ形のファイルがあると始めない。
#[test]
fn ac_0x84kf6f_06_temporary_name() {
    let w = World::built();
    w.disk_write("d2", "x.kuramori-moving", "x");
    let why = refused(request(&w, ChangeKind::RemoveData, Some("d1"), None));
    assert!(why.contains("x.kuramori-moving"));
}

/// AC-0X84KF6F-07-HIDDEN：共有の設定で、一時の名前のファイルを見せない。
#[test]
fn ac_0x84kf6f_07_hidden_from_share() {
    let w = World::built();
    crate::share::enable(&w);
    let conf = crate::share::conf(&w);
    let veto = conf.lines().find(|l| l.contains("veto files")).unwrap();
    println!("実際: {veto}");
    assert!(veto.contains("/*.kuramori-moving/"));
}

/// AC-0X84KF6F-08-TRASHAGE：ごみ箱のファイルは、移した日時を引き継ぐ。
#[test]
fn ac_0x84kf6f_08_trash_age_is_carried() {
    let w = World::built();
    crate::share::enable(&w);
    w.advance(400 * DAY);
    w.disk_write("d1", "ごみ箱/old.txt", "sute");
    Trash::new(w.env()).purge(None).unwrap();
    w.advance(20 * DAY);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    change(&w).run(&id).unwrap();
    let there = || ["d2", "d3", "d4"].iter().any(|d| w.paths().disk(d).join("ごみ箱/old.txt").exists());
    let now = w.state().now;
    Trash::new(w.env()).purge(Some(&now)).unwrap();
    let at_20 = there();
    w.advance(10 * DAY + 3600);
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    let now = w.state().now;
    let done = Trash::new(w.env()).purge(Some(&now)).unwrap();
    println!("実際: 20 日目に残る={at_20}、30 日を過ぎた後に消した={:?}", done.deleted);
    assert!(at_20);
    assert_eq!(done.deleted, ["ごみ箱/old.txt"]);
    assert!(!there());
}

/// AC-0X84KF6F-10-OPEN：共有のファイルが開かれていると始めない。
#[test]
fn ac_0x84kf6f_10_open_files() {
    let w = World::built();
    files(&w, 1);
    open_file(&w, "docs/f000.txt");
    let why = refused(request(&w, ChangeKind::RemoveData, Some("d1"), None));
    assert!(why.contains("f000.txt"));
}

/// 画面：追加は、中身の確認とシリアルと確認コードで始まる。
/// AC-0X84KF51-31-UNPLUG：終わった画面に、抜いてよい HDD を示す。
#[test]
fn ac_0x84kf51_31_screen_add_and_remove() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let b = Browser::new(&w);
    b.ok("/layout/survey", &[]);
    let page = b.see("/layout");
    println!("実際: 追加前の画面={page}");
    assert!(page.contains("データ用に追加") && page.contains("d1 を取り外す"));
    b.ok("/layout/request", &[("kind", "add_data"), ("disk", &w.key("sdf"))]);
    let confirm = b.see("/layout");
    println!("実際: 確認の画面={confirm}");
    assert!(confirm.contains("確認コード") && confirm.contains("故障すると、ファイルを戻せないことがあります"));
    let id = now(&w).id;
    b.ok("/layout/confirm", &[("id", &id), ("code", &w.code()), ("serial", "NEW1")]);
    let done = b.see("/layout");
    println!("実際: 完了の画面={done}");
    assert!(done.contains("終わりました"));

    let serial = w.disk(&w.name_of("d2")).serial;
    b.ok("/layout/request", &[("kind", "remove_data"), ("slot", "d2")]);
    let id = now(&w).id;
    b.ok("/layout/confirm", &[("id", &id), ("code", &w.code())]);
    let done = b.see("/layout");
    println!("実際: 取り外した画面={done}");
    assert!(done.contains("抜いてよい") && done.contains(&serial));
}

/// AC-0X84KF51-16-BYHAND：止まっている変更は、画面から中止できる。
#[test]
fn ac_0x84kf51_16_screen_abort() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    w.cut_power_at("mkfs.xfs");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    let b = Browser::new(&w);
    let stopped = b.see("/layout");
    println!("実際: 止まった画面={stopped}");
    assert!(stopped.contains("中止して、元に戻す"));
    b.ok("/layout/abort", &[("id", &id)]);
    let done = b.see("/layout");
    println!("実際: 中止の後={done}");
    assert!(done.contains("を中止しました（元の構成に戻しました）"));
    assert_eq!(slots(&w).len(), 5);
}

/// INV-0215-READ-ONLY-ON-FAILURE：中止で元の HDD を戻す前の点検は、差し替えた後の HDD を、抜けていても欠けにしない。
#[test]
fn inv_0215_inspect_during_abort() {
    for lost in [false, true] {
        let w = World::built();
        plug(&w, "sdg", "NEW9", 4 * TB);
        let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdg"));
        let abort_id = id.clone();
        w.on("--force-full sync", 1, move |w| {
            change(w).abort(&abort_id).unwrap();
            // 元の HDD を戻すためのアンマウントが失敗すると、中止中のまま、新しい HDD がマウントされている。
            w.on("umount", 2, |_| Some(fail(32, "target is busy")));
            w.stopped_midway()
        });
        let _ = change(&w).run(&id);
        assert_eq!(now(&w).state, ChangeState::Aborting);
        if lost {
            w.unplug("sdg");
        }
        w.pool().inspect().unwrap();
        let missing = w.pool().missing().unwrap();
        println!("実際: 抜いた={lost}、中止中の点検の後の欠け={missing:?}");
        assert_eq!(missing, []);
        w.clear_hooks();
        change(&w).run(&id).unwrap();
        report(&w, "中止の続き");
        assert_eq!(now(&w).state, ChangeState::Aborted);
        assert_eq!(w.pool_mode(), "rw");
    }
}

/// AC-0X84KF73-18-NEWGONE（INV-0215）：新しいパリティ用が sync の間に抜けたら、欠けにせず中止し、元の構成に戻す。
#[test]
fn ac_0x84kf73_18_new_parity_gone() {
    for inspected in [false, true] {
        let w = World::built();
        plug(&w, "sdg", "NEW9", 4 * TB);
        let old = w.uuid_of("parity1");
        let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdg"));
        w.on("--force-full sync", 1, move |w| {
            w.unplug("sdg");
            if inspected {
                w.pool().inspect().unwrap();
            }
            Some(fail(1, "Input/output error"))
        });
        let result = text_of(change(&w).run(&id));
        let c = now(&w);
        let missing = w.pool().missing().unwrap();
        println!("実際: 点検={inspected}、状態={}、理由={:?}、欠け={missing:?}、{result}", c.state.label(), c.reason);
        assert_eq!(c.state, ChangeState::Aborted);
        assert!(c.reason.is_some_and(|r| r.contains("新しい HDD が使えない")));
        assert_eq!(missing, []);
        assert_eq!(w.uuid_of("parity1"), old);
        assert_eq!(w.pool_mode(), "rw");
    }
}

/// AC-0X84KF73-19-NEWGONEWAIT（INV-0215）：確認し直しを待っている間に新しいパリティ用が抜けても、点検で中止して元に戻す。
/// 待っていた段階（sync）に従って例外を当てるので、戻している間も欠けにしない。
#[test]
fn ac_0x84kf73_19_abort_while_reconfirming() {
    for lost in [false, true] {
        let w = World::built();
        plug(&w, "sdg", "NEW9", 4 * TB);
        let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdg"));
        let d2 = w.name_of("d2");
        w.on("mkfs.xfs", 1, move |w| {
            w.edit(&d2, |d| d.smart.reallocated = 80);
            None
        });
        let _ = change(&w).run(&id);
        assert_eq!(now(&w).state, ChangeState::Reconfirming);
        if lost {
            w.unplug("sdg");
            w.pool().inspect().unwrap();
            change(&w).inspect().unwrap();
        } else {
            w.on("umount", 2, |_| Some(fail(32, "target is busy")));
            // 確認を待っていた変更の中止は、その場で元に戻し始める。
            let _ = change(&w).abort(&id);
            assert_eq!(now(&w).restoring_from, Some(ChangeState::Syncing));
            w.pool().inspect().unwrap();
            assert_eq!(w.pool().missing().unwrap(), []);
            w.clear_hooks();
            change(&w).run(&id).unwrap();
        }
        // d2 の兆候があるので、元の構成のパリティを計算し直す前に、確認を求められる。
        if now(&w).asked {
            change(&w).confirm(&id, &w.code(), "", false).unwrap();
            change(&w).run(&id).unwrap();
        }
        let missing = w.pool().missing().unwrap();
        report(&w, "確認し直しの待ちから中止");
        println!("実際: 抜いた={lost}、欠け={missing:?}");
        assert_eq!(now(&w).state, ChangeState::Aborted);
        assert_eq!(missing, []);
    }
}

/// INV-0215-READ-ONLY-ON-FAILURE：番号を付け替える取り外しの中止中の点検は、下がる番号の割り当て名を欠けにしない。
#[test]
fn inv_0215_inspect_during_abort_renumber() {
    let w = World::built();
    files(&w, 4);
    plug(&w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(&w, ChangeKind::AddParity, None, Some("sdf"));
    change(&w).run(&id).unwrap();
    let id = confirmed(&w, ChangeKind::RemoveParity, Some("parity1"), None);
    let abort_id = id.clone();
    w.on("--force-full sync", 1, move |w| {
        change(w).abort(&abort_id).unwrap();
        // 元の HDD を戻すためのアンマウントが失敗すると、parity1 のマウント先に parity2 の HDD が残る。
        w.on("umount", 2, |_| Some(fail(32, "target is busy")));
        w.stopped_midway()
    });
    let _ = change(&w).run(&id);
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.pool().inspect().unwrap();
    let missing = w.pool().missing().unwrap();
    println!("実際: 中止中の点検の後の欠け={missing:?}");
    assert_eq!(missing, []);
}

/// INV-0215-READ-ONLY-ON-FAILURE：中止で元の HDD を戻している間は欠けにせず、戻せなければ欠けにする。
#[test]
fn inv_0215_restore_original_parity() {
    for (during, fails) in [("mkfs.xfs", false), ("--force-full sync", false), ("--force-full sync", true)] {
        let w = World::built();
        plug(&w, "sdg", "NEW9", 4 * TB);
        let id = confirmed(&w, ChangeKind::SwapParity, Some("parity1"), Some("sdg"));
        let (abort_id, seen) = (id.clone(), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
        let record = seen.clone();
        w.on(during, 1, move |w| {
            change(w).abort(&abort_id).unwrap();
            let record = record.clone();
            let mount = w.mount_point("parity1");
            // 中止の後は、新しい HDD のアンマウント、元の HDD のマウントの順になる。
            w.on(&format!("umount {mount}"), 1, move |w| {
                let record = record.clone();
                w.on(&format!("mount {mount}"), 1, move |w| {
                    record.lock().unwrap().push((now(w).restoring_from.is_some(), w.pool().missing().unwrap()));
                    fails.then(|| fail(32, "mount failed"))
                });
                None
            });
            if during == "mkfs.xfs" { None } else { w.stopped_midway() }
        });
        let _ = change(&w).run(&id);
        let (seen, missing) = (seen.lock().unwrap().clone(), w.pool().missing().unwrap());
        report(&w, "中止で元の HDD を戻す");
        println!("実際: {during}、戻せない={fails}、戻している間の欠け={seen:?}、後の欠け={missing:?}");
        assert_eq!(seen, [(true, vec![])]);
        assert_eq!(missing.contains(&slot("parity1")), fails);
    }
}

/// 追加中の新しい HDD が抜けたら、欠けにせず中止し、その HDD を待たずに元の構成に戻す。
fn added_disk_gone(kind: ChangeKind, waiting: bool) {
    let w = World::built();
    plug(&w, "sdf", "NEW1", if kind == ChangeKind::AddData { TB } else { 4 * TB });
    let before = slots(&w);
    let id = confirmed(&w, kind, None, Some("sdf"));
    let d2 = w.name_of("d2");
    w.on("mkfs.xfs", 1, move |w| {
        if waiting {
            w.edit(&d2, |d| d.smart.reallocated = 80);
        } else {
            w.on(" sync", 1, |w| {
                w.unplug("sdf");
                Some(fail(1, "Input/output error"))
            });
        }
        None
    });
    let _ = change(&w).run(&id);
    if waiting {
        assert_eq!(now(&w).state, ChangeState::Reconfirming);
        w.unplug("sdf");
    }
    // 確認し直しを待っていた変更は、確認すると再開して失敗する。中止の中でも兆候があれば確認する。
    // 待っていなかった変更は、交換や画面の確認なしに中止が終わる。
    for _ in 0..if waiting { 2 } else { 0 } {
        if now(&w).state == ChangeState::Reconfirming || now(&w).asked {
            change(&w).confirm(&id, &w.code(), "", false).unwrap();
            let _ = change(&w).run(&id);
        }
    }
    assert!(!now(&w).asked);
    let missing = w.pool().missing().unwrap();
    report(&w, "追加中の HDD が抜けた");
    println!("実際: 種類={}、確認し直しの待ち={waiting}、状態={}、欠け={missing:?}", kind.label(), now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(missing, []);
    assert_eq!(slots(&w), before);
    assert_eq!(w.pool_mode(), "rw");
}

/// AC-0X84KF73-20-ADDGONE
#[test]
fn ac_0x84kf73_20_added_disk_gone() {
    added_disk_gone(ChangeKind::AddParity, false);
}

/// AC-0X84KF73-21-ADDGONEWAIT
#[test]
fn ac_0x84kf73_21_added_disk_gone_waiting() {
    added_disk_gone(ChangeKind::AddParity, true);
}

/// AC-0X84KF5P-15-NEWGONE
#[test]
fn ac_0x84kf5p_15_new_disk_gone() {
    added_disk_gone(ChangeKind::AddData, false);
}

/// AC-0X84KF5P-16-NEWGONEWAIT
#[test]
fn ac_0x84kf5p_16_new_disk_gone_waiting() {
    added_disk_gone(ChangeKind::AddData, true);
}

/// AC-0X84KF5P-15-NEWGONE：新しい HDD が抜けたのに sync が成功で終わっても、組み込まずに中止する。
#[test]
fn ac_0x84kf5p_15_new_disk_gone_sync_done() {
    for kind in [ChangeKind::AddData, ChangeKind::AddParity, ChangeKind::SwapParity] {
        let w = World::built();
        plug(&w, "sdf", "NEW1", if kind == ChangeKind::AddData { TB } else { 4 * TB });
        let (before, old) = (slots(&w), w.uuid_of("parity1"));
        let target = (kind == ChangeKind::SwapParity).then_some("parity1");
        let id = confirmed(&w, kind, target, Some("sdf"));
        w.on("mkfs.xfs", 1, |w| {
            w.on(" sync", 1, |w| {
                w.unplug("sdf");
                None
            });
            None
        });
        let _ = change(&w).run(&id);
        report(&w, "sync の間に抜けた");
        println!("実際: 種類={}、状態={}", kind.label(), now(&w).state.label());
        assert_eq!(now(&w).state, ChangeState::Aborted);
        assert_eq!(slots(&w), before);
        assert_eq!(w.uuid_of("parity1"), old);
        assert_eq!(w.pool().missing().unwrap(), []);
        assert_eq!(w.pool_mode(), "rw");
    }
}
