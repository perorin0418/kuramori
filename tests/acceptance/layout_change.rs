//! 構成の変更（データ用の追加・取り外し、パリティ用の追加・取り外し・変更）。

use crate::steps::{body, slot, text_of};
use crate::world::{TB, World, fail};
use kuramori::foundation::domain::problem::Outcome;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::change_guard::{layout_change, resume_change};
use kuramori::protection::domain::sync_run::RunState;
use kuramori::provisioning::application::change::{Change, Request};
use kuramori::provisioning::domain::layout_change::{ChangeKind, ChangeState, LayoutChange};

fn change(w: &World) -> Change {
    layout_change(w.env())
}

/// 6 台目の HDD を、動いている状態で接続する。
fn plug(w: &World, name: &str, serial: &str, size: u64) {
    let port = format!("2-1.{}", 6 + w.state().disks.len() - 5);
    w.plug(name, "ST-New", serial, size, &port);
}

fn request(w: &World, kind: ChangeKind, target: Option<&str>, disk: Option<&str>) -> Outcome<LayoutChange> {
    change(w).request(&Request { kind, target: target.map(slot), disk_key: disk.map(|d| w.key(d)) })
}

fn confirmed(w: &World, kind: ChangeKind, target: Option<&str>, disk: Option<&str>) -> String {
    let c = request(w, kind, target, disk).unwrap();
    let serial = disk.map(|d| w.disk(d).serial).unwrap_or_default();
    change(w).confirm(&c.id, &w.code(), &serial, false).unwrap();
    c.id
}

fn now(w: &World) -> LayoutChange {
    change(w).current().unwrap().unwrap()
}

fn slots(w: &World) -> Vec<String> {
    w.inventory().register().unwrap().unwrap().disks.keys().map(|s| s.name()).collect()
}

fn config(w: &World) -> String {
    std::fs::read_to_string(w.paths().at("/etc/snapraid.conf")).unwrap()
}

/// プールにいくつかファイルを置いて sync し、名前とハッシュ値を返す。
fn files(w: &World, count: usize) -> Vec<(String, String)> {
    let names: Vec<String> = (0..count).map(|i| format!("docs/f{i:03}.txt")).collect();
    for (i, n) in names.iter().enumerate() {
        w.pool_write(n, body(i)).unwrap();
    }
    assert!(matches!(w.sync(), RunState::Succeeded { .. }));
    names.iter().map(|n| (n.clone(), w.pool_hash(n).unwrap())).collect()
}

fn unchanged(w: &World, before: &[(String, String)]) -> usize {
    before.iter().filter(|(n, h)| w.pool_hash(n).as_ref() == Some(h)).count()
}

fn report(w: &World, label: &str) {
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

/// FEAT-0X84KF6F：データ用の取り外し。ファイルは残りの HDD に移り、外した HDD は抜いてよいと示す。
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

/// REQ：初期化に失敗したら自動で中止し、元の構成で使える。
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

/// REQ：中止すると、コピーしたものを消して、元の構成で sync する。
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

/// REQ：件数の上限を超えていたら停止し、確認コードで 1 回だけ通すと続きを進める。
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

/// AC-0x84kf51：対象でないデータ用の HDD が欠けたら、自動で中止する。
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
    assert_eq!(now(&w).state, ChangeState::Aborted);
    assert_eq!(slots(&w).len(), 5);
}

