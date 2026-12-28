use crate::sync::synced;
use crate::world::World;
use kuramori::inventory::domain::disk_health::{HealthStatus, SignKind};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::domain::sync_run::RunState;

fn cut(w: &World, slot: &str) {
    let port = w.disk(&w.name_of(slot)).port;
    w.kernel(&format!("usb {port}: USB disconnect, device number 7"));
}

fn smart(w: &World, slot: &str, reallocated: u64) {
    w.edit(&w.name_of(slot), |d| d.smart.reallocated = reallocated);
}

fn acknowledge(w: &World) {
    w.health().acknowledge(&w.health().last().unwrap().id).unwrap();
}

fn held(s: &RunState, part: &str) {
    assert_eq!(s.outcome(), OperationOutcome::Held);
    assert!(s.reason().contains(part), "{part} が無い: {}", s.reason());
}

fn cautions(w: &World) -> Vec<String> {
    let all: Vec<String> = w.health().cautions().unwrap().into_iter().map(|c| format!("{}: {}", c.slot, c.text)).collect();
    println!("実際: 注意={all:?}");
    all
}

#[test]
fn ac_0009_01_smart_failed() {
    let w = synced(4);
    w.edit(&w.name_of("d2"), |d| d.smart.passed = false);
    held(&w.sync(), "総合判定が不合格");
    let n = w.journal().notifications().unwrap();
    println!("実際: 通知={}", n[0].record.reason);
    assert!(n[0].record.reason.contains("d2"));
}

#[test]
fn ac_0009_02_reallocated() {
    let w = synced(4);
    smart(&w, "d2", 1);
    held(&w.sync(), "代替処理済みセクター 1");
}

#[test]
fn ac_0009_03_usb_disconnect() {
    let w = synced(4);
    cut(&w, "d2");
    held(&w.sync(), "USB の切断");
}

#[test]
fn ac_0009_04_under_voltage() {
    let w = synced(4);
    w.kernel("hwmon hwmon1: Undervoltage detected!");
    held(&w.sync(), "電圧不足");
}

#[test]
fn ac_0009_05_sign_before_first_sync() {
    let w = World::built();
    smart(&w, "d2", 5);
    let start = w.trial().start();
    println!("実際: 試験の開始={start:?}");
    held(&w.sync(), "代替処理済みセクター 5");
}

#[test]
fn ac_0009_06_same_sign_is_allowed() {
    let w = synced(4);
    smart(&w, "d2", 5);
    w.sync();
    acknowledge(&w);
    assert!(w.sync().is_success());
    assert!(cautions(&w).contains(&"d2: 代替処理済みセクター 5".to_string()));
}

#[test]
fn ac_0009_07_unseen_event() {
    let w = synced(4);
    cut(&w, "d2");
    w.sync();
    cut(&w, "d2");
    acknowledge(&w);
    held(&w.sync(), "USB の切断");
}

#[test]
fn ac_0009_08_other_hold_stays() {
    let w = synced(4);
    smart(&w, "d2", 5);
    w.sync();
    w.hold().raise_recovering("R").unwrap();
    acknowledge(&w);
    let s = w.sync();
    held(&s, "復元か交換");
    assert!(!s.reason().contains("代替処理"));
}

#[test]
fn ac_0009_09_worse_value() {
    let w = synced(4);
    smart(&w, "d2", 5);
    w.sync();
    acknowledge(&w);
    smart(&w, "d2", 6);
    held(&w.sync(), "代替処理済みセクター 6");
}

#[test]
fn ac_0009_10_another_event() {
    let w = synced(4);
    cut(&w, "d2");
    w.sync();
    acknowledge(&w);
    assert!(w.sync().is_success());
    cut(&w, "d2");
    held(&w.sync(), "USB の切断");
}

#[test]
fn ac_0009_11_clock_went_back() {
    let w = synced(4);
    cut(&w, "d2");
    w.sync();
    acknowledge(&w);
    w.reboot();
    let port = w.disk(&w.name_of("d2")).port;
    let old = w.state().now.plus_seconds(-30 * 86400);
    w.kernel_at(&format!("usb {port}: USB disconnect, device number 3"), &old);
    held(&w.sync(), "USB の切断");
}

/// d4 の SMART を、登録したときから読めない環境。
fn unreadable_d4() -> World {
    let w = World::with_disks();
    w.edit("sdc", |d| d.smart.readable = false);
    w.pooled();
    w.build().configure().unwrap();
    w
}

#[test]
fn ac_0009_12_never_readable() {
    let w = unreadable_d4();
    assert!(w.sync().is_success());
    assert!(cautions(&w).iter().any(|c| c.starts_with("d4: SMART を読めない")));
}

#[test]
fn ac_0009_13_lost_smart() {
    let w = synced(4);
    w.edit(&w.name_of("d4"), |d| d.smart.readable = false);
    held(&w.sync(), "SMART を読めなくなった");
    acknowledge(&w);
    assert!(w.sync().is_success());
}

#[test]
fn ac_0009_14_never_readable_with_event() {
    let w = unreadable_d4();
    cut(&w, "d4");
    held(&w.sync(), "USB の切断");
}

#[test]
fn ac_0009_16_other_port() {
    let w = synced(4);
    smart(&w, "d2", 5);
    w.sync();
    acknowledge(&w);
    let name = w.name_of("d2");
    w.unplug(&name);
    w.edit(&name, |d| d.port = "2-2.4".into());
    w.replug(&name);
    w.reboot();
    assert!(w.sync().is_success());
}

#[test]
fn ac_0009_17_other_signs() {
    type Change = fn(&World);
    let cases: [(&str, Change); 3] = [
        ("代替処理待ちセクター 1", |w| w.edit(&w.name_of("d2"), |d| d.smart.pending = 1)),
        ("回復不能セクター 1", |w| w.edit(&w.name_of("d2"), |d| d.smart.uncorrectable = 1)),
        ("I/O エラー", |w| w.kernel(&format!("I/O error, dev {}, sector 2048 op 0x0:(READ)", w.name_of("d2")))),
    ];
    for (part, change) in cases {
        let w = synced(4);
        change(&w);
        held(&w.sync(), part);
        let scrub = w.runner().scrub(false).state;
        println!("実際: scrub={}", scrub.reason());
        held(&scrub, part);
        assert!(scrub.reason().contains("d2"));
    }
}

#[test]
fn ac_0009_18_checks_again() {
    let w = synced(4);
    w.health().check().unwrap();
    w.advance(3600);
    smart(&w, "d2", 1);
    held(&w.sync(), "代替処理済みセクター 1");
    assert_eq!(w.outcomes(OperationKind::Sync), [OperationOutcome::Succeeded, OperationOutcome::Held]);
}

fn judged(w: &World, slot: &str) -> kuramori::inventory::domain::disk_health::DiskHealth {
    let h = w.inventory().health(&Default::default()).unwrap().remove(&crate::steps::slot(slot)).unwrap();
    println!("実際: 健康状態={h:?}");
    h
}

#[test]
fn ac_0009_19_judges_values() {
    let w = World::built();
    w.edit(&w.name_of("d2"), |d| (d.smart.reallocated, d.smart.pending) = (5, 2));
    let signs: Vec<_> = judged(&w, "d2").signs.iter().map(|s| (s.kind, s.value)).collect();
    assert_eq!(signs, [(SignKind::Reallocated, 5), (SignKind::Pending, 2)]);
}

#[test]
fn ac_0009_20_sat() {
    let w = World::built();
    w.edit(&w.name_of("d2"), |d| d.smart.needs_sat = true);
    assert!(judged(&w, "d2").smart_readable);
}

#[test]
fn ac_0009_21_unreadable_and_event() {
    let w = World::built();
    w.edit(&w.name_of("d2"), |d| d.smart.readable = false);
    cut(&w, "d2");
    let h = judged(&w, "d2");
    assert!(!h.smart_readable && h.status == HealthStatus::Sign && h.signs[0].kind == SignKind::UsbDisconnect);
}

/// 再起動で名前が変わっても、前の起動の I/O エラーを、その HDD の兆候にする（POL-0101）。
#[test]
fn ac_0009_17_io_error_before_reboot() {
    let w = synced(4);
    let name = w.name_of("d2");
    w.kernel(&format!("critical medium error, dev {name}, sector 2048 op 0x0:(READ)"));
    w.reboot();
    let s = w.sync();
    held(&s, "I/O エラー");
    println!("実際: 理由={}", s.reason());
    assert!(s.reason().contains("d2") && !s.reason().contains("d1") && !s.reason().contains("d3"));
}

/// どの HDD だったか分からない前の起動の I/O エラーは、捨てずに、すべての HDD の兆候にする。
#[test]
fn ac_0009_17_io_error_of_unknown_disk() {
    let w = synced(4);
    std::fs::remove_file(w.paths().var("device-names.json")).unwrap();
    w.kernel(&format!("I/O error, dev {}, sector 2048 op 0x0:(READ)", w.name_of("d2")));
    w.reboot();
    let s = w.sync();
    held(&s, "I/O エラー");
    println!("実際: 理由={}", s.reason());
    assert!(["d1", "d2", "d3", "d4", "parity1"].iter().all(|d| s.reason().contains(d)));
}

/// NAS で使っていないディスクの I/O エラーでは、停止しない。
#[test]
fn io_error_of_another_disk() {
    let w = synced(4);
    w.plug("sdx", "OTHER", "O1", 1000, "2-4");
    w.kernel("I/O error, dev sdx, sector 2048 op 0x0:(READ)");
    assert!(w.sync().is_success());
}

/// 総合判定だけを返す USB ケースで、セクターの数を見ないまま正常としない。
#[test]
fn ac_0009_20_verdict_without_values() {
    let w = synced(4);
    w.edit(&w.name_of("d2"), |d| {
        d.smart.verdict_only = true;
        d.smart.reallocated = 3;
    });
    held(&w.sync(), "代替処理済みセクター 3");
}

/// 登録したときは読めていた SMART を、起点を保存する前に読めなくなった（INV-0316）。
#[test]
fn ac_0009_13_lost_before_the_baseline() {
    let w = World::built();
    w.edit(&w.name_of("d4"), |d| d.smart.readable = false);
    println!("実際: 試験の開始={:?}", w.trial().start());
    held(&w.sync(), "SMART を読めなくなった");
}
