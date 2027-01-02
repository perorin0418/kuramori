//! 構成の変更と、復元・交換・sync・状態の画面とのあいだの受入基準。

use crate::layout_change::*;
use crate::replace::{accept, begin_missing, initialize, restore};
use crate::steps::{slot, text_of};
use crate::sync::{delete, synced};
use crate::web::Browser;
use crate::world::{TB, World, fail};
use kuramori::journal::domain::operation_record::OperationKind;
use kuramori::provisioning::domain::layout_change::{ChangeKind, ChangeState};
use kuramori::provisioning::domain::shared::{DiskCapacity, DiskSlot};
use kuramori::recovery::domain::disk_replacement::{CapacityRange, ReplacementState};
use kuramori::foundation::presentation::screen::Desk;
use kuramori::provisioning::presentation::status::advice;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn start_add(w: &World) -> String {
    plug(w, "sdf", "NEW1", TB);
    confirmed(w, ChangeKind::AddData, None, Some("sdf"))
}

fn add_parity(w: &World) {
    plug(w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(w, ChangeKind::AddParity, None, Some("sdf"));
    change(w).run(&id).unwrap();
}

/// 初期化の途中で、`slots` の HDD が外れる。
fn lose_while_initializing(w: &World, slots: &[&str]) {
    let gone: Vec<String> = slots.iter().map(|s| w.name_of(s)).collect();
    w.on("mkfs.xfs", 1, move |w| {
        gone.iter().for_each(|g| w.unplug(g));
        None
    });
}

/// データ用の追加の途中で `gone` が外れて、中止中になったところ。
fn aborting(gone: &[&str]) -> World {
    let w = World::built();
    files(&w, 8);
    let id = start_add(&w);
    lose_while_initializing(&w, gone);
    let result = text_of(change(&w).run(&id));
    println!("実際: 状態={}、結果={result}", now(&w).state.label());
    assert_eq!(now(&w).state, ChangeState::Aborting);
    w.pool().inspect().unwrap();
    w
}

/// AC-0010-30
#[test]
fn ac_0010_30_changing() {
    let w = synced(4);
    delete(&w, 0..1);
    start_add(&w);
    let result = text_of(w.restore().search().map(|_| ()));
    println!("実際: 復元の開始={result}");
    assert!(result.contains("構成の変更中"));
    assert!(w.restore().current().unwrap().is_none_or(|r| !r.is_open()));
}

/// AC-0011-35
#[test]
fn ac_0011_35_two_within_parity() {
    let w = World::built();
    add_parity(&w);
    files(&w, 12);
    let before = [("d2", w.disk_hashes("d2")), ("d3", w.disk_hashes("d3"))];
    w.unplug(&w.name_of("d2"));
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    for ((s, hashes), new) in before.iter().zip(["sdg", "sdh"]) {
        begin_missing(&w, s, new, 3 * TB);
        initialize(&w, new);
        restore(&w);
        let after = w.disk_hashes(s);
        println!("実際: {s} のファイル={}/{}", after.len(), hashes.len());
        assert_eq!(&after, hashes);
    }
}

/// AC-0011-36
#[test]
fn ac_0011_36_both_parity_missing() {
    let w = World::built();
    add_parity(&w);
    files(&w, 4);
    w.unplug(&w.name_of("parity1"));
    w.unplug(&w.name_of("parity2"));
    w.pool().inspect().unwrap();
    let began = text_of(w.replacement().begin(slot("parity1")));
    println!("実際: parity1 の交換の開始={began}");
    assert_eq!(began, "受け付けた");
}

/// 交換用に選んで、断られた理由を返す。どの HDD にも書き込まないことも確かめる。
fn refuse_candidate(w: &World, target: &str, size: u64) -> String {
    begin_missing(w, target, "sdg", size);
    let written = w.ran("mkfs") + w.ran("sgdisk --zap") + w.ran("wipefs -a");
    let why = text_of(w.replacement().choose(&w.key("sdg")));
    let after = w.ran("mkfs") + w.ran("sgdisk --zap") + w.ran("wipefs -a");
    println!("実際: 理由={why}、書き込みのコマンドの増分={}", after - written);
    assert_eq!(after, written);
    why
}

fn capacities(list: &[(&str, u64)]) -> BTreeMap<DiskSlot, DiskCapacity> {
    list.iter().map(|(s, c)| (slot(s), DiskCapacity::from_bytes(*c))).collect()
}

/// データ用が 1 台、パリティ用が 2 台の構成。content ファイルを parity1 にも置く。
fn one_data_two_parity() -> World {
    let w = World::built();
    add_parity(&w);
    files(&w, 4);
    for s in ["d4", "d3", "d2"] {
        let id = confirmed(&w, ChangeKind::RemoveData, Some(s), None);
        change(&w).run(&id).unwrap();
    }
    w
}

/// AC-0011-37
#[test]
fn ac_0011_37_parity_content_capacity() {
    let now = capacities(&[("d1", 4 * TB), ("parity1", 6 * TB), ("parity2", 6 * TB)]);
    let range = CapacityRange::of(slot("parity1"), &now, 0);
    let why = text_of(range.check(DiskCapacity::from_bytes(4 * TB)));
    println!("実際: 理由={why}");
    assert!(why.contains("4,080,000,000,000"));
    // 画面の操作でも、書き込まずに断る（データ用は 3 TB なので、要るのは 3.06 TB）。
    let w = one_data_two_parity();
    assert!(refuse_candidate(&w, "parity1", 3 * TB).contains("3,060,000,000,000"));
}

/// AC-0011-42
#[test]
fn ac_0011_42_data_content_capacity() {
    let now = capacities(&[("d1", 4 * TB), ("parity1", 4_100_000_000_000), ("parity2", 6 * TB)]);
    let range = CapacityRange::of(slot("d1"), &now, TB);
    let why = text_of(range.check(DiskCapacity::from_bytes(4_050_000_000_000)));
    println!("実際: 理由={why}");
    assert!(why.contains("4,131,000,000,000"));
    let w = one_data_two_parity();
    assert!(refuse_candidate(&w, "d1", 4 * TB).contains("4,080,000,000,000"));
}

/// AC-0011-38
#[test]
fn ac_0011_38_changing() {
    let w = World::built();
    w.edit(&w.name_of("d2"), |d| d.smart.reallocated = 8);
    w.health().check().unwrap();
    plug(&w, "sdf", "NEW1", TB);
    confirmed(&w, ChangeKind::AddData, None, Some("sdf"));
    let why = text_of(w.replacement().begin(slot("d2")));
    println!("実際: 理由={why}");
    assert!(why.contains("構成の変更中"));
    assert!(w.replacement().current().unwrap().is_none());
}

/// AC-0011-40
#[test]
fn ac_0011_40_abort_give_up() {
    let w = aborting(&["d2", "d3"]);
    let refused = text_of(w.replacement().begin(slot("d2")));
    println!("実際: そのままの交換={refused}");
    assert!(refused.contains("d3"));
    let page = Browser::new(&w).see("/replace");
    assert!(page.contains("d2 の復元をあきらめて交換する"));
    w.replacement().request_abort_give_up(slot("d2")).unwrap();
    w.replacement().confirm_abort_give_up(&w.code()).unwrap();
    let r = w.replacement().current().unwrap().unwrap();
    println!("実際: 交換の割り当て名={}、状態={:?}、復元できないもの={:?}", r.slot, r.state, r.given_up_files);
    assert_eq!(r.slot, slot("d2"));
    assert!(r.given_up_files.iter().any(|f| f == "d2 のすべてのファイル"));
    w.plug("sdg", "NEW", "N-sdg", 3 * TB, "2-3.2");
    initialize(&w, "sdg");
    let page = Browser::new(&w).see("/replace");
    println!("実際: 画面に示す={}", page.contains("d2 のすべてのファイル"));
    assert!(page.contains("d2 のすべてのファイル"));
    // 受け入れると、残りの d3 を交換でき、そろうと中止が完了する。
    w.restore().request_accept().unwrap();
    w.restore().confirm_accept(&w.code()).unwrap();
    w.replacement().advance().unwrap();
    assert_eq!(w.replacement().current().unwrap().unwrap().state, ReplacementState::Completed);
    w.pool().inspect().unwrap();
    w.replacement().begin(slot("d3")).unwrap();
    w.plug("sdh", "NEW", "N-sdh", 3 * TB, "2-3.5");
    initialize(&w, "sdh");
    restore(&w);
    // d2 を失ったので、d3 にも復元できないファイルがある。受け入れると交換が終わる。
    accept(&w);
    w.pool().inspect().unwrap();
    // 外した d3 の「SMART を読めなくなった」は、確認するまで sync を止める。
    w.health().check().unwrap();
    w.health().acknowledge(&w.health().last().unwrap().id).unwrap();
    change(&w).inspect().unwrap();
    println!("実際: 構成の変更の状態={}、理由={:?}、欠け={:?}、確認待ち={}、交換={:?}", now(&w).state.label(), now(&w).reason, w.pool().missing().unwrap(), now(&w).asked, w.replacement().current().unwrap().map(|r| (r.slot, r.state, r.reason)));
    assert_eq!(now(&w).state, ChangeState::Aborted);
}

/// AC-0011-41
#[test]
fn ac_0011_41_abort_give_up_without_code() {
    let w = aborting(&["d2", "d3"]);
    let written = w.ran("mkfs") + w.ran(" fix");
    w.replacement().request_abort_give_up(slot("d2")).unwrap();
    let wrong = text_of(w.replacement().confirm_abort_give_up(""));
    println!("実際: コードなし={wrong}");
    assert_ne!(wrong, "受け付けた");
    assert!(w.replacement().current().unwrap().is_none());
    assert_eq!(w.ran("mkfs") + w.ran(" fix"), written);
}

fn finished(w: &World) -> ChangeState {
    println!("実際: 状態={}、理由={:?}", now(w).state.label(), now(w).reason);
    now(w).state
}

/// AC-0008-40
#[test]
fn ac_0008_40_change_sync_while_held() {
    let w = World::built();
    files(&w, 4);
    w.edit(&w.name_of("d1"), |d| d.smart.reallocated = 8);
    w.health().check().unwrap();
    let id = start_add(&w);
    let before = w.ran(" sync");
    change(&w).run(&id).unwrap();
    println!("実際: sync の実行回数={}", w.ran(" sync") - before);
    assert!(w.ran(" sync") > before);
    assert_eq!(finished(&w), ChangeState::Completed);
}

/// AC-0008-41
#[test]
fn ac_0008_41_new_sign_stops_sync() {
    let w = World::built();
    files(&w, 4);
    let id = start_add(&w);
    let at = Arc::new(Mutex::new(0));
    let seen = at.clone();
    w.on("mkfs.xfs", 1, move |w| {
        w.edit(&w.name_of("d3"), |d| d.smart.reallocated = 8);
        *seen.lock().unwrap() = w.ran(" sync");
        None
    });
    let _ = change(&w).run(&id);
    let after = w.ran(" sync") - *at.lock().unwrap();
    println!("実際: 兆候が出た後の sync の実行回数={after}");
    assert_eq!(after, 0);
    assert_ne!(finished(&w), ChangeState::Completed);
}

/// AC-0008-42
#[test]
fn ac_0008_42_only_force_empty() {
    let w = World::built();
    files(&w, 8);
    let id = confirmed(&w, ChangeKind::RemoveData, Some("d3"), None);
    w.clear_log();
    change(&w).run(&id).unwrap();
    let forced: Vec<String> = w.commands().into_iter().filter(|c| c.contains("--force")).collect();
    println!("実際: --force を含むコマンド={forced:?}");
    assert!(!forced.is_empty());
    assert!(forced.iter().all(|c| c.matches("--force").count() == 1 && c.contains("--force-empty")));
    assert_eq!(finished(&w), ChangeState::Completed);
}

/// AC-0008-43
#[test]
fn ac_0008_43_force_zero_is_not_added() {
    let w = World::built();
    files(&w, 4);
    let id = start_add(&w);
    w.on("mkfs.xfs", 1, |w| {
        w.on(" sync", 2, |_| Some(fail(1, "The file 'docs/f000.txt' has now size zero.\nyou can use 'snapraid --force-zero sync'")));
        None
    });
    let _ = change(&w).run(&id);
    let records = w.records(OperationKind::LayoutChange);
    let shown: Vec<(String, String)> = records.iter().map(|r| (r.reason.clone(), r.next.clone())).collect();
    println!("実際: --force のコマンド={}、履歴={shown:?}", w.ran("--force"));
    assert_eq!(w.ran("--force"), 0);
    assert!(shown.iter().any(|(reason, next)| reason.contains("force-zero") || next.contains("force-zero")));
}

/// AC-0013-30
#[test]
fn ac_0013_30_changing() {
    let w = World::built();
    let id = start_add(&w);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let out = shown.clone();
    w.on("mkfs.xfs", 1, move |w| {
        *out.lock().unwrap() = Browser::new(w).todo();
        None
    });
    change(&w).run(&id).unwrap();
    let todo = shown.lock().unwrap().clone();
    println!("実際: 次にすること={todo:?}");
    assert!(todo.iter().any(|t| t.contains("構成の変更中") && t.contains("d5") && t.contains("終わるのを待って")));
}

/// AC-0013-31
#[test]
fn ac_0013_31_aborting() {
    let w = aborting(&["d2"]);
    let todo = Browser::new(&w).todo();
    let first = &todo[0];
    for part in ["中止中", "中止の理由", "復元できる状態", "交換してください"] {
        assert!(first.contains(part), "{part} が無い: {first}");
    }
}

/// AC-0013-32
#[test]
fn ac_0013_32_reconfirm() {
    let w = World::built();
    files(&w, 4);
    w.edit(&w.name_of("d1"), |d| d.smart.reallocated = 8);
    w.health().check().unwrap();
    let id = start_add(&w);
    w.on("mkfs.xfs", 1, |w| {
        w.edit(&w.name_of("d1"), |d| d.smart.reallocated = 80);
        None
    });
    let _ = change(&w).run(&id);
    assert_eq!(finished(&w), ChangeState::Reconfirming);
    let todo = Browser::new(&w).todo();
    assert!(todo.iter().any(|t| t.contains("再確認待ち") && t.contains("確認コードで確認し直して")));
}

/// AC-0013-33
#[test]
fn ac_0013_33_reconfirm_comes_first() {
    let w = World::built();
    add_parity(&w);
    files(&w, 4);
    plug(&w, "sdg", "NEW2", TB);
    let id = confirmed(&w, ChangeKind::AddData, None, Some("sdg"));
    lose_while_initializing(&w, &["parity1"]);
    let _ = change(&w).run(&id);
    w.pool().inspect().unwrap();
    println!("実際: 状態={}、理由={:?}", now(&w).state.label(), now(&w).reason);
    assert_eq!(now(&w).state, ChangeState::Aborting);
    let todo = Browser::new(&w).todo();
    println!("実際: 次にすること={todo:?}");
    assert!(todo[0].contains("中止中です") && todo[0].contains("交換してください"), "{:?}", todo);
}

/// パリティ用が 2 台の構成で 1 台が欠けたとき、欠けた HDD の名前と、残りで備えられる台数を示す。
#[test]
fn status_names_the_missing_parity_disk() {
    let w = World::built();
    add_parity(&w);
    w.unplug(&w.name_of("parity2"));
    w.pool().inspect().unwrap();
    let todo = Browser::new(&w).see("/");
    let at = todo.find("戻るまで").map(|i| todo[..i].chars().rev().take(60).collect::<Vec<_>>().into_iter().rev().collect::<String>());
    println!("実際: 説明={at:?}");
    assert!(todo.contains("parity2 が戻るまで") && todo.contains("1 台まで"), "{todo}");
    assert!(!todo.contains("parity1 が戻る"), "{todo}");
}

/// 交換して復元がまだの HDD は、欠けに数えて、備えられる台数を示す。
#[test]
fn status_counts_the_unrestored_disk_as_missing() {
    let w = World::built();
    add_parity(&w);
    files(&w, 8);
    begin_missing(&w, "d1", "sdg", 3 * TB);
    initialize(&w, "sdg");
    let alone: Vec<String> = advice_texts(&w);
    println!("実際: d1 だけのときの説明={alone:?}");
    assert!(!alone.join("").contains("ファイルは読めます。確認"));
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    let text = advice_texts(&w);
    println!("実際: 説明={text:?}");
    let text = text.join("\n");
    assert!(text.contains("もう 1 台故障すると") && !text.contains("台の故障までは復元できます"), "{text}");
}

fn advice_texts(w: &World) -> Vec<String> {
    let desk = Desk { env: w.env(), jobs: Default::default(), host: String::new() };
    advice(&desk).unwrap().into_iter().map(|a| a.data).collect()
}
