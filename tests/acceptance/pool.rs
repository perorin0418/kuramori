use crate::steps::{slot, text_of};
use crate::world::World;
use kuramori::entry::startup::Ticker;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::provisioning::domain::disk_initialization::Purpose;
use std::fs;

const URL: &str = "https://discord.com/api/webhooks/123456/token";

/// 各 HDD に 1 つずつファイルがある、構築済みの環境。
fn built_with_files() -> World {
    let w = World::built();
    for d in ["d1", "d2", "d3", "d4"] {
        w.disk_write(d, &format!("photos/{d}.txt"), d);
    }
    w
}

fn missing_notices(w: &World) -> Vec<String> {
    w.records(OperationKind::Pool).into_iter().filter(|r| r.outcome == OperationOutcome::Restricted).map(|r| r.target).collect()
}

/// 時計を進めながら、5 秒ごとの処理を行う。点検した回数を返す。
fn run_for(w: &World, ticker: &mut Ticker, seconds: i64) -> usize {
    let before = w.ran("dd if=/dev/sdb1");
    for _ in 0..seconds / 5 {
        w.advance(5);
        ticker.tick(&w.env());
    }
    w.ran("dd if=/dev/sdb1") - before
}

#[test]
fn ac_0006_01_restricts_when_disk_is_gone() {
    let w = built_with_files();
    w.journal().set_webhook(URL).unwrap();
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    w.journal().deliver_due().unwrap();
    let write = w.pool_write("new.txt", "x");
    println!("実際: プール={}、書き込み={write:?}、通知={:?}、送信={} 件", w.pool_mode(), missing_notices(&w), w.ran("curl"));
    assert!(write.is_err());
    for d in ["d1", "d3", "d4"] {
        assert!(w.pool_hash(&format!("photos/{d}.txt")).is_some());
    }
    assert_eq!(missing_notices(&w), ["d2"]);
    assert_eq!((w.ran("curl"), w.journal().notifications().unwrap().len()), (1, 1));
}

#[test]
fn ac_0006_02_parity_gone() {
    let w = built_with_files();
    w.unplug(&w.name_of("parity1"));
    w.pool().inspect().unwrap();
    println!("実際: プール={}", w.pool_mode());
    assert_eq!(w.pool_mode(), "ro");
}

#[test]
fn ac_0006_03_stale_mount() {
    let w = built_with_files();
    w.edit(&w.name_of("d2"), |d| d.io_error = true);
    let found = w.pool().inspect().unwrap();
    println!("実際: 欠け={found:?}、プール={}、含む HDD={:?}", w.pool_mode(), w.pool_branches());
    assert_eq!(found, [slot("d2")]);
    assert_eq!(w.pool_mode(), "ro");
}

/// 開いたままのファイルを使えなくする umount を選ぶこと。本物の mergerfs での動きは、実機で確認する。
#[test]
fn ac_0006_04_open_files_are_cut() {
    let w = built_with_files();
    w.unplug(&w.name_of("d2"));
    let pool = w.paths().pool().display().to_string();
    w.on(&format!("umount {pool}"), 1, |_| Some(crate::world::fail(32, "target is busy")));
    w.pool().inspect().unwrap();
    println!("実際: umount -f -l={} 回、プール={}", w.ran(&format!("umount -f -l {pool}")), w.pool_mode());
    assert_eq!(w.ran(&format!("umount -f -l {pool}")), 1);
    assert_eq!(w.pool_mode(), "ro");
}

#[test]
fn ac_0006_05_notifies_once() {
    let w = built_with_files();
    w.unplug(&w.name_of("d2"));
    for _ in 0..3 {
        w.pool().inspect().unwrap();
    }
    println!("実際: 通知={:?}", missing_notices(&w));
    assert_eq!(missing_notices(&w), ["d2"]);
}

#[test]
fn ac_0006_06_every_five_minutes() {
    let w = built_with_files();
    let mut t = Ticker::default();
    w.clear_log();
    t.tick(&w.env());
    let first = w.ran("dd if=/dev/sdb1");
    let rest = run_for(&w, &mut t, 900);
    // 点検 1 回で、欠けの判定とプールの組み替えの判定のために 2 回読む。
    let per = first;
    println!("実際: 点検={} 回", (first + rest) / per);
    assert_eq!((first + rest) / per, 4);
}

#[test]
fn ac_0006_07_stays_read_only_after_reboot() {
    let w = built_with_files();
    let d2 = w.name_of("d2");
    w.unplug(&d2);
    w.pool().inspect().unwrap();
    w.replug(&d2);
    w.reboot();
    let by_os = w.pool_mode();
    w.start_service();
    println!("実際: OS がマウントした状態={by_os}、起動の後={}", w.pool_mode());
    assert_eq!((by_os, w.pool_mode()), ("ro", "ro"));
}

#[test]
fn ac_0006_08_power_cut_while_switching() {
    let w = built_with_files();
    let d2 = w.name_of("d2");
    w.unplug(&d2);
    w.cut_power_at("umount");
    w.until_power_cut(|| w.pool().inspect());
    w.replug(&d2);
    w.reboot();
    w.start_service();
    println!("実際: プール={}、記録={:?}", w.pool_mode(), missing_notices(&w));
    assert_eq!(w.pool_mode(), "ro");
    assert_eq!(missing_notices(&w).len(), 1);
}

#[test]
fn ac_0006_09_returns_after_confirmation() {
    let w = built_with_files();
    let d2 = w.name_of("d2");
    w.unplug(&d2);
    w.pool().inspect().unwrap();
    w.replug(&d2);
    w.pool().confirm_return(&[slot("d2")]).unwrap();
    let r = w.pool_write("new.txt", "x");
    println!("実際: プール={}、書き込み={r:?}", w.pool_mode());
    assert!(r.is_ok() && w.pool_mode() == "rw");
}

#[test]
fn ac_0006_10_does_not_return_by_itself() {
    let w = built_with_files();
    let d2 = w.name_of("d2");
    w.unplug(&d2);
    w.pool().inspect().unwrap();
    w.replug(&d2);
    w.pool().inspect().unwrap();
    let ready = w.pool().states().unwrap().iter().all(|(_, s)| s.is_ready());
    println!("実際: プール={}、5 台が読める={ready}、残った理由={}", w.pool_mode(), w.pool().reasons().unwrap().describe());
    assert_eq!(w.pool_mode(), "ro");
    assert!(ready && w.pool().reasons().unwrap().is_missing(slot("d2")));
}

#[test]
fn ac_0006_11_other_disk_still_missing() {
    let w = built_with_files();
    let (d2, d3) = (w.name_of("d2"), w.name_of("d3"));
    w.unplug(&d2);
    w.unplug(&d3);
    w.pool().inspect().unwrap();
    w.replug(&d2);
    w.pool().confirm_return(&[slot("d2")]).unwrap();
    println!("実際: 残った理由={}、プール={}", w.pool().reasons().unwrap().describe(), w.pool_mode());
    assert_eq!(w.pool().reasons().unwrap().missing(), [slot("d3")]);
    assert_eq!(w.pool_mode(), "ro");
    assert_eq!(w.pool_branches(), ["d1", "d2", "d4"]);
}

#[test]
fn ac_0006_12_second_disk_is_notified() {
    let w = built_with_files();
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    println!("実際: 通知={:?}", missing_notices(&w));
    assert_eq!(missing_notices(&w), ["d2", "d3"]);
}

#[test]
fn ac_0006_13_not_built_yet() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w.initialize("d1", "sdd", Purpose::Build).unwrap();
    w.unplug("sdd");
    run_for(&w, &mut Ticker::default(), 900);
    println!("実際: 欠けの通知={} 件", missing_notices(&w).len());
    assert!(missing_notices(&w).is_empty());
}

#[test]
fn ac_0006_15_broken_reasons_file() {
    let w = built_with_files();
    let path = w.paths().var("pool.json");
    fs::write(&path, "{ broken").unwrap();
    w.reboot();
    let problems = w.start_service().join("\n");
    println!("実際: プール={}、示された誤り={problems}", w.pool_mode());
    assert_eq!(w.pool_mode(), "ro");
    assert!(problems.contains("pool.json") && problems.contains("sudo mv"));
}

#[test]
fn ac_0006_16_fixed_reasons_file() {
    let w = built_with_files();
    let path = w.paths().var("pool.json");
    fs::write(&path, "{ broken").unwrap();
    w.reboot();
    w.start_service();
    w.shell(&kuramori::foundation::infrastructure::store::fix_commands(&path));
    let r = w.pool_write("new.txt", "x");
    println!("実際: プール={}、書き込み={r:?}", w.pool_mode());
    assert!(r.is_ok());
}

#[test]
fn returning_a_missing_disk_needs_the_disk() {
    let w = built_with_files();
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    let e = text_of(w.pool().confirm_return(&[slot("d2")]));
    println!("実際: 結果={e}");
    assert!(e.contains("まだ戻っていません"));
}

/// 構築の記録か対応表を読めない間も、欠けたら読み取り専用にする。
#[test]
fn restricts_while_records_are_unreadable() {
    for file in ["build.json", "register.json"] {
        let w = built_with_files();
        let d2 = w.name_of("d2");
        let path = w.paths().var(file);
        let kept = fs::read(&path).unwrap();
        fs::write(&path, "{ broken").unwrap();
        assert!(w.pool().inspect().is_err());
        assert_eq!(w.pool_mode(), "rw", "欠けていなければ変えない");
        w.unplug(&d2);
        let e = text_of(w.pool().inspect());
        println!("実際: {file} が壊れている間のプール={}、誤り={e}", w.pool_mode());
        assert!(w.pool_mode() == "ro" && e.contains(file));
        w.replug(&d2);
        fs::write(&path, kept).unwrap();
        w.pool().inspect().unwrap();
        assert_eq!(w.pool_mode(), "ro", "人が確認するまで戻さない");
    }
}
