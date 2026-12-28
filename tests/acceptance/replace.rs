use crate::steps::{slot, text_of};
use crate::sync::{at, delete, pass_once, synced};
use crate::world::{GB, TB, World};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::infrastructure::snapraid;
use kuramori::provisioning::domain::disk_initialization::Purpose;
use kuramori::recovery::domain::disk_replacement::{DiskReplacement, ReplacementState};
use kuramori::recovery::domain::recovery_run::{RecoveryRun, RecoveryState};
use std::fs;

pub fn now(w: &World) -> DiskReplacement {
    w.replacement().advance().unwrap();
    let r = w.replacement().current().unwrap().unwrap();
    println!("実際: 交換={:?}、取り外せる={}、理由={}", r.state, r.can_unplug, r.reason);
    r
}

pub fn run(w: &World) -> RecoveryRun {
    let r = w.restore().current().unwrap().unwrap();
    println!("実際: 復元={:?}、復元できないもの={:?}、理由={}", r.state, r.unrecovered(), r.reason);
    r
}

pub fn signs(w: &World, s: &str, n: u64) {
    w.edit(&w.name_of(s), |d| d.smart.reallocated = n);
    w.health().check().unwrap();
}

/// 欠けた HDD の交換を始め、新しい HDD を接続する。
pub fn begin_missing(w: &World, s: &str, new: &str, size: u64) {
    w.unplug(&w.name_of(s));
    w.pool().inspect().unwrap();
    w.replacement().begin(slot(s)).unwrap();
    let port = format!("2-3.{}", new.as_bytes()[2] - b'e');
    w.plug(new, "NEW", &format!("N-{new}"), size, &port);
}

/// 交換用の HDD を選び、確認コードとシリアルを入れて初期化する。
pub fn initialize(w: &World, new: &str) {
    w.replacement().choose(&w.key(new)).unwrap();
    let id = now(w).initialization_id;
    if w.init().current().unwrap().unwrap().needs_acknowledgement() {
        w.init().acknowledge(&id).unwrap();
    }
    w.init().confirm(&id, &w.code(), &w.disk(new).serial).unwrap();
    w.replacement().run_initialization().unwrap();
}

pub fn restore(w: &World) {
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    let _ = w.restore().execute();
    w.replacement().advance().unwrap();
}

pub fn accept(w: &World) {
    w.restore().request_accept().unwrap();
    w.restore().confirm_accept(&w.code()).unwrap();
    w.replacement().advance().unwrap();
}

pub fn held(w: &World) -> bool {
    w.sync().outcome() == OperationOutcome::Held
}

/// d2 が故障し、交換用の HDD を登録したところ。
pub fn registered() -> World {
    let w = synced(12);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    assert_eq!(now(&w).state, ReplacementState::Initialized);
    w
}

#[test]
fn ac_0011_01_missing_target() {
    let w = synced(4);
    w.unplug(&w.name_of("d2"));
    w.replacement().begin(slot("d2")).unwrap();
    assert!(held(&w) && w.pool_mode() == "ro");
}

#[test]
fn ac_0011_02_sign_target() {
    let w = synced(4);
    signs(&w, "d2", 5);
    w.replacement().begin(slot("d2")).unwrap();
    let r = now(&w);
    // 画面は、この値を見て「外した d2 からコピーできる」と示す。
    println!("実際: 兆候での交換={}", r.by_sign);
    assert!(r.by_sign && r.can_unplug && !w.is_mounted(&w.mount_point("d2")));
}

#[test]
fn ac_0011_03_healthy_target() {
    let w = synced(4);
    let e = text_of(w.replacement().begin(slot("d2")));
    println!("実際: 結果={e}");
    assert!(e.contains("正常なので") && !w.hold().load().unwrap().is_held());
}

#[test]
fn ac_0011_04_two_missing() {
    let w = synced(4);
    w.unplug(&w.name_of("d2"));
    w.unplug(&w.name_of("d3"));
    let e = text_of(w.replacement().begin(slot("d2")));
    println!("実際: 結果={e}");
    assert!(e.contains("復元できないことがあります") && e.contains("コピーしてください"));
    assert!(w.replacement().current().unwrap().is_none());
}

#[test]
fn ac_0011_05_too_big() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", 4 * TB + 1);
    let e = text_of(w.replacement().choose(&w.key("sdf")));
    println!("実際: 結果={e}");
    assert!(e.contains("では交換できません") && w.disk("sdf").writes == 0);
}

#[test]
fn ac_0011_06_smallest_capacity() {
    let w = World::with_disks();
    // 元の d2 を 1 TB にする。
    w.edit("sda", |d| d.size = TB);
    w.edit("sde", |d| d.size = TB / 2);
    w.pooled();
    w.build().configure().unwrap();
    let d2 = ["d1", "d2", "d3", "d4"].into_iter().find(|s| *s == "d2").unwrap();
    w.disk_write("d1", "a", "a");
    w.sync();
    w.unplug(&w.name_of(d2));
    w.pool().inspect().unwrap();
    w.fake_snapraid("status", 0, "summary:disk_file_size:d1:1\nsummary:disk_file_size:d2:400000000000\n");
    w.replacement().begin(slot(d2)).unwrap();
    w.plug("sdf", "NEW", "S1", 408_999_999_999, "2-3.1");
    w.plug("sdg", "NEW", "S2", 409_000_000_000, "2-3.2");
    let e = text_of(w.replacement().choose(&w.key("sdf")));
    println!("実際: 1 バイト小さい HDD={e}");
    assert!(e.contains("409,000,000,000 バイト"));
    let r = w.replacement().choose(&w.key("sdg"));
    println!("実際: ちょうどの HDD={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0011_07_parity_capacity() {
    let w = synced(4);
    begin_missing(&w, "parity1", "sdf", 3 * TB);
    let r = w.replacement().choose(&w.key("sdf"));
    println!("実際: 結果={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0011_08_no_suitable_disk() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", GB / 2);
    let r = now(&w);
    let need = w.replacement().capacity(&r).unwrap().describe();
    println!("実際: 必要な容量={need}、プール={}", w.pool_mode());
    assert!(w.replacement().choose(&w.key("sdf")).is_err());
    assert!(held(&w) && w.pool_mode() == "ro" && need.contains("以上"));
    w.plug("sdg", "NEW", "S2", 2 * TB, "2-3.2");
    assert!(w.replacement().choose(&w.key("sdg")).is_ok());
}

#[test]
fn ac_0011_09_replaces() {
    let w = synced(12);
    let before = w.disk_hashes("d2");
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    restore(&w);
    println!("実際: ハッシュ値がすべて一致={}", before == w.disk_hashes("d2"));
    assert_eq!(before, w.disk_hashes("d2"));
    assert_eq!(now(&w).state, ReplacementState::Completed);
    assert!(w.sync().is_success());
    assert!(w.pool_write("new.txt", "x").is_ok());
    assert!(w.ran("chown --recursive --no-dereference alice:") == 1);
    assert_eq!(w.outcomes(OperationKind::Replacement), [OperationOutcome::Succeeded]);
}

#[test]
fn ac_0011_10_other_disks_unchanged() {
    let w = synced(12);
    let all = |w: &World| ["d1", "d3", "d4"].map(|d| w.disk_hashes(d));
    let before = all(&w);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    restore(&w);
    println!("実際: d1・d3・d4 が同じ={}", before == all(&w));
    assert_eq!(before, all(&w));
}

#[test]
fn ac_0011_11_parity() {
    let w = synced(12);
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    restore(&w);
    assert_eq!((run(&w).state, now(&w).state), (RecoveryState::Verified, ReplacementState::Completed));
    assert!(w.sync().is_success());
    let before = w.disk_hashes("d1");
    begin_missing(&w, "d1", "sdg", 3 * TB);
    initialize(&w, "sdg");
    restore(&w);
    println!("実際: 続けて故障した d1 のハッシュ値が一致={}", before == w.disk_hashes("d1"));
    assert_eq!(before, w.disk_hashes("d1"));
    assert_eq!(w.outcomes(OperationKind::ParityRebuild), [OperationOutcome::Succeeded]);
}

#[test]
fn ac_0011_12_parity_with_changes() {
    let w = synced(12);
    fs::write(at(&w, 1), "changed").unwrap();
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    restore(&w);
    let r = run(&w);
    assert_eq!(r.state, RecoveryState::Incomplete);
    assert!(r.reason.contains("失われていません") && r.next.contains("受け入れて sync すると"));
    accept(&w);
    assert!(w.sync().is_success());
    assert_eq!(fs::read_to_string(at(&w, 1)).unwrap(), "changed");
}

#[test]
fn ac_0011_13_waits_for_sync() {
    let w = synced(4);
    signs(&w, "d2", 5);
    let sync = snapraid::attempt(&w.env()).unwrap().unwrap();
    w.replacement().begin(slot("d2")).unwrap();
    assert!(!now(&w).can_unplug && w.is_mounted(&w.mount_point("d2")));
    drop(sync);
    assert!(now(&w).can_unplug);
}

#[test]
fn ac_0011_14_cut_before_restore() {
    let w = registered();
    w.reboot();
    w.start_service();
    assert_eq!(now(&w).state, ReplacementState::Initialized);
    assert!(held(&w) && w.pool_mode() == "ro");
}

#[test]
fn ac_0011_15_cut_before_release() {
    let w = registered();
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    // 検証の一致を保存した後、停止を解除する前に電源が切れる。
    let done = w.paths().var("recovery.json");
    w.on(" -a check", 1, move |w| {
        let (path, w2) = (done.clone(), w.clone());
        w.on("mount", 1, |_| None);
        w.on("findmnt", 99, move |_| {
            let saved = fs::read_to_string(&path).unwrap();
            (saved.contains("\"state\": \"verified\"") && w2.state().timers.is_empty()).then(|| std::panic::panic_any(crate::world::PowerCut))
        });
        None
    });
    w.until_power_cut(|| w.restore().execute());
    w.clear_hooks();
    w.reboot();
    w.start_service();
    assert_eq!(now(&w).state, ReplacementState::Completed);
    assert!(w.pool_write("new.txt", "x").is_ok() && w.sync().is_success());
}

#[test]
fn ac_0011_16_cancel_inner_restore() {
    let w = registered();
    w.replacement().request_restore().unwrap();
    w.restore().cancel().unwrap();
    assert_eq!(now(&w).state, ReplacementState::Initialized);
    assert!(held(&w) && w.pool_mode() == "ro");
    assert!(w.replacement().request_restore().is_ok());
}

#[test]
fn ac_0011_17_expired_inner_restore() {
    let w = registered();
    w.replacement().request_restore().unwrap();
    w.advance(600);
    w.tick();
    assert!(held(&w));
    assert_eq!(now(&w).state, ReplacementState::Initialized);
}

#[test]
fn ac_0011_18_withdraw() {
    let w = synced(4);
    signs(&w, "d2", 5);
    w.replacement().begin(slot("d2")).unwrap();
    w.replacement().withdraw().unwrap();
    let hold = w.hold().load().unwrap();
    println!("実際: 停止={}、プール={}", hold.describe(), w.pool_mode());
    assert!(!hold.describe().contains("復元か交換") && hold.describe().contains("代替処理済み"));
    assert!(w.pool_write("new.txt", "x").is_ok());
}

#[test]
fn ac_0011_19_withdraw_missing() {
    let w = synced(4);
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    w.replacement().begin(slot("d2")).unwrap();
    w.replacement().withdraw().unwrap();
    println!("実際: プール={}、理由={}", w.pool_mode(), w.pool().reasons().unwrap().describe());
    assert!(w.pool_mode() == "ro" && w.pool().reasons().unwrap().is_missing(slot("d2")));
}

#[test]
fn ac_0011_20_withdraw_after_registration() {
    let w = registered();
    let e = text_of(w.replacement().withdraw());
    println!("実際: 結果={e}");
    assert!(e.contains("取りやめられません"));
}

#[test]
fn ac_0011_21_replacement_disk_fails() {
    let w = synced(12);
    let before = w.disk_hashes("d2");
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    w.clear_log();
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.on(" fix", 1, |w| {
        w.unplug("sdf");
        Some(crate::world::fail(1, "Error writing file"))
    });
    println!("実際: 途中の復元={}", text_of(w.restore().execute()));
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
    w.replacement().replace_again().unwrap();
    w.plug("sdg", "NEW", "S2", 2 * TB, "2-3.2");
    initialize(&w, "sdg");
    restore(&w);
    println!("実際: 一致={}、途中の snapraid sync={} 回", before == w.disk_hashes("d2"), w.snapraid("sync"));
    assert_eq!(before, w.disk_hashes("d2"));
    assert_eq!((now(&w).state, w.snapraid("sync")), (ReplacementState::Completed, 0));
}

/// d2 を交換し、1 番のファイルを復元できないところ。
pub fn partly() -> World {
    let w = synced(12);
    // 1 番と同じ位置の 2 番を変えて、1 番を復元できなくする。
    fs::write(at(&w, 2), "changed").unwrap();
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    restore(&w);
    w
}

#[test]
fn ac_0011_22_accept_after_replacing_again() {
    let w = partly();
    assert_eq!(run(&w).state, RecoveryState::Incomplete);
    w.restore().request_accept().unwrap();
    w.replacement().replace_again().unwrap();
    let e = text_of(w.restore().request_accept());
    println!("実際: 結果={e}");
    assert!(e.contains("受け入れを待っている") && held(&w));
    assert!(w.confirmation().waiting().unwrap().is_none());
}

#[test]
fn ac_0011_23_old_disk() {
    let w = synced(12);
    signs(&w, "d2", 5);
    let old = w.name_of("d2");
    w.replacement().begin(slot("d2")).unwrap();
    let a = text_of(w.replacement().choose(&w.key(&old)));
    w.unplug(&old);
    w.plug("sdf", "NEW", "S1", 2 * TB, "2-3.1");
    initialize(&w, "sdf");
    w.replacement().replace_again().unwrap();
    w.replug(&old);
    let before = w.fingerprint(&old);
    let b = text_of(w.replacement().choose(&w.key(&old)));
    println!("実際: 外す前={a}\n実際: もう一度接続={b}");
    assert!(a.contains("この交換で外した HDD") && b.contains("この交換で外した HDD"));
    assert_eq!(before, w.fingerprint(&old));
}

#[test]
fn ac_0011_24_give_up() {
    let w = registered();
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    println!("実際: 復元の依頼={}", text_of(w.replacement().request_restore()));
    w.replacement().give_up().unwrap();
    let r = run(&w);
    assert!(["d2", "d3"].iter().all(|d| r.unrecovered().iter().any(|l| l.starts_with(d))));
    accept(&w);
    assert_eq!((now(&w).state, w.pool_mode()), (ReplacementState::Completed, "ro"));
    assert!(w.replacement().begin(slot("d3")).is_ok());
}

#[test]
fn ac_0011_25_sync_after_giving_up() {
    let w = registered();
    let d3 = w.name_of("d3");
    w.unplug(&d3);
    w.pool().inspect().unwrap();
    w.replacement().give_up().unwrap();
    w.restore().request_accept().unwrap();
    let keep = w.paths().disk("d2").join(".kuramori-keep-d2");
    println!("実際: 受け入れの前の管理用のファイル={}", keep.exists());
    w.restore().confirm_accept(&w.code()).unwrap();
    assert!(keep.exists());
    w.replug(&d3);
    w.pool().confirm_return(&[slot("d3")]).unwrap();
    w.replacement().advance().unwrap();
    let first = w.sync();
    let last = if first.is_success() { first } else { pass_once(&w) };
    assert!(last.is_success() && w.ran("--force") == 0);
}

#[test]
fn ac_0011_26_never_synced() {
    let w = World::built();
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    restore(&w);
    let r = run(&w);
    assert!(r.reason.contains("復元するものはありませんでした"));
    assert_eq!(now(&w).state, ReplacementState::Completed);
    assert!(w.trial().start().is_ok());
}

#[test]
fn ac_0011_27_serial_clash() {
    let w = synced(12);
    let before = w.disk_hashes("d2");
    let others: Vec<String> = ["d1", "d3", "d4", "parity1"].iter().map(|s| w.name_of(s)).collect();
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.edit("sdf", |d| d.serial.clear());
    for o in &others {
        w.kernel(&format!("usb {}: USB disconnect, device number 5", w.disk(o).port));
        w.unplug(o);
    }
    w.pool().inspect().unwrap();
    initialize(&w, "sdf");
    others.iter().for_each(|o| w.replug(o));
    w.pool().inspect().unwrap();
    w.health().check().unwrap();
    let shown = w.health().last().unwrap().id;
    println!("実際: 欠けの理由={}、兆候={} 件", w.pool().reasons().unwrap().describe(), w.health().cautions().unwrap().len());
    w.replacement().confirm_returned(&shown).unwrap();
    println!("実際: 確認の後の停止={}", w.hold().load().unwrap().describe());
    restore(&w);
    assert_eq!(before, w.disk_hashes("d2"));
    assert!(w.pool_write("new.txt", "x").is_ok());
}

#[test]
fn ac_0011_28_old_sign_stays() {
    let w = synced(12);
    signs(&w, "d2", 50);
    let old = w.name_of("d2");
    w.replacement().begin(slot("d2")).unwrap();
    w.unplug(&old);
    w.plug("sdf", "NEW", "S1", 2 * TB, "2-3.1");
    initialize(&w, "sdf");
    restore(&w);
    let c = w.health().cautions().unwrap();
    println!("実際: 注意={c:?}");
    assert!(held(&w) && c.iter().any(|c| c.removed_disk && c.needs_check && c.slot == slot("d2")));
    w.health().acknowledge(&w.health().last().unwrap().id).unwrap();
    assert!(w.sync().is_success());
}

#[test]
fn ac_0009_15_new_disk_starts_fresh() {
    let w = synced(12);
    signs(&w, "d2", 50);
    w.health().acknowledge(&w.health().last().unwrap().id).unwrap();
    let old = w.name_of("d2");
    w.replacement().begin(slot("d2")).unwrap();
    w.unplug(&old);
    w.plug("sdf", "NEW", "S1", 2 * TB, "2-3.1");
    w.edit("sdf", |d| d.smart.reallocated = 10);
    initialize(&w, "sdf");
    restore(&w);
    let s = w.sync();
    assert!(s.outcome() == OperationOutcome::Held && s.reason().contains("代替処理済みセクター 10"));
}

#[test]
fn ac_0011_29_accept_the_rest() {
    let w = partly();
    let r = run(&w);
    assert_eq!((r.state, r.unrecovered()), (RecoveryState::Incomplete, vec!["photos/0001.jpg".to_string()]));
    assert!(held(&w) && w.pool_mode() == "ro");
    accept(&w);
    assert_eq!(now(&w).state, ReplacementState::Completed);
    assert!(w.pool_write("new.txt", "x").is_ok());
}

#[test]
fn ac_0011_30_unregistered() {
    let w = synced(12);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    let a = text_of(w.replacement().request_restore());
    initialize(&w, "sdf");
    w.swap_uuid("d2");
    w.clear_log();
    let b = text_of(w.replacement().request_restore());
    println!("実際: 未登録={a}\n実際: UUID が違う={b}、fix={} 回", w.snapraid("fix"));
    assert!(a.contains("初期化が済んでいない") && b.contains("d2") && w.snapraid("fix") == 0);
}

#[test]
fn ac_0011_31_disk_from_earlier_replacement() {
    let w = synced(12);
    signs(&w, "d2", 5);
    let old = w.name_of("d2");
    w.replacement().begin(slot("d2")).unwrap();
    w.unplug(&old);
    w.plug("sdf", "NEW", "S1", 2 * TB, "2-3.1");
    initialize(&w, "sdf");
    restore(&w);
    w.replug(&old);
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    w.replacement().begin(slot("d3")).unwrap();
    initialize(&w, &old);
    println!("実際: 前に外した HDD の新しいラベル={}", w.disk(&old).label);
    assert_eq!((w.disk(&old).label.as_str(), now(&w).state), ("d3", ReplacementState::Initialized));
}

#[test]
fn ac_0011_32_parity_never_synced() {
    let w = World::built();
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    restore(&w);
    println!("実際: 理由={}", run(&w).reason);
    assert_eq!(now(&w).state, ReplacementState::Completed);
    assert!(w.trial().start().is_ok());
}

#[test]
fn ac_0011_33_withdraw_while_initializing() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.replacement().choose(&w.key("sdf")).unwrap();
    let id = now(&w).initialization_id;
    w.init().confirm(&id, &w.code(), "N-sdf").unwrap();
    w.on("mkfs.xfs", 1, |w| {
        let e = text_of(w.replacement().withdraw());
        println!("実際: 結果={e}");
        assert!(e.contains("取り消せません"));
        assert!(w.hold().load().unwrap().is_held() && w.pool_mode() == "ro");
        None
    });
    w.replacement().run_initialization().unwrap();
}

#[test]
fn withdraw_cancels_waiting_initialization() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.replacement().choose(&w.key("sdf")).unwrap();
    w.replacement().withdraw().unwrap();
    println!("実際: 待っている確認={:?}", w.confirmation().waiting().unwrap());
    assert!(w.confirmation().waiting().unwrap().is_none() && w.disk("sdf").writes == 0);
}

#[test]
fn ac_0011_34_same_capacity_as_parity() {
    let w = World::with_disks();
    w.edit("sda", |d| d.size = 4 * TB);
    w.edit("sdd", |d| d.size = 4 * TB);
    w.edit("sdb", |d| d.size = 4 * TB);
    w.pooled();
    w.build().configure().unwrap();
    w.disk_write("d1", "a", "a");
    w.sync();
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    w.fake_snapraid("status", 0, "summary:disk_file_size:d2:3950000000000\n");
    w.replacement().begin(slot("d2")).unwrap();
    w.plug("sdf", "NEW", "S1", 4 * TB - 1, "2-3.1");
    w.plug("sdg", "NEW", "S2", 4 * TB, "2-3.2");
    let (small, same) = (text_of(w.replacement().choose(&w.key("sdf"))), text_of(w.replacement().choose(&w.key("sdg"))));
    println!("実際: 1 バイト小さい={small}\n実際: 同じ={same}");
    assert!(small.contains("では交換できません") && same == "受け付けた");
}

/// 初期化に失敗しても、停止と読み取り専用を続けたまま、選び直せる。
#[test]
fn failed_initialization_can_be_repeated() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.replacement().choose(&w.key("sdf")).unwrap();
    let id = now(&w).initialization_id;
    w.init().confirm(&id, &w.code(), "N-sdf").unwrap();
    w.on("mkfs.xfs", 1, |_| Some(crate::world::fail(1, "broken")));
    println!("実際: 結果={}", text_of(w.replacement().run_initialization()));
    assert_eq!(now(&w).state, ReplacementState::Holding);
    assert!(held(&w) && w.pool_mode() == "ro");
    initialize(&w, "sdf");
    assert_eq!(now(&w).state, ReplacementState::Initialized);
}

/// 構築の依頼では、交換用の HDD を初期化できない。
#[test]
fn build_cannot_touch_a_replacement() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    let e = text_of(w.init().request(slot("d2"), &w.key("sdf"), Purpose::Build));
    println!("実際: 結果={e}");
    assert!(e.contains("構築は済んでいます"));
    delete(&w, 0..0);
}
