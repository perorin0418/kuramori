use crate::steps::{body, text_of};
use crate::sync::{at, delete, synced};
use crate::world::{World, hex};
use kuramori::entry::startup::Ticker;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::infrastructure::snapraid;
use kuramori::recovery::domain::recovery_run::{RecoveryRun, RecoveryState};
use sha2::{Digest, Sha256};
use std::fs;

fn run(w: &World) -> RecoveryRun {
    let r = w.restore().current().unwrap().unwrap();
    println!("実際: 復元={:?}、復元できないもの={:?}、理由={}", r.state, r.unrecovered(), r.reason);
    r
}

fn is_good(w: &World, i: usize) -> bool {
    let ok = fs::read(at(w, i)).is_ok_and(|b| b == body(i).as_bytes());
    println!("実際: {i} 番のファイルが削除の前と同じ={ok}");
    ok
}

fn name(i: usize) -> String {
    format!("photos/{i:04}.jpg")
}

fn request(w: &World, chosen: &[usize]) {
    w.restore().search().unwrap();
    w.restore().request(&chosen.iter().map(|i| name(*i)).collect::<Vec<_>>()).unwrap();
}

fn confirm_and_run(w: &World) {
    w.restore().confirm(&w.code()).unwrap();
    let _ = w.restore().execute();
}

fn accept(w: &World) {
    w.restore().request_accept().unwrap();
    w.restore().confirm_accept(&w.code()).unwrap();
}

/// 決めた番号のファイルを消す。同じ位置（4 で割った商が同じ）の 2 個を消すと、復元できない。
fn delete_each(w: &World, all: &[usize]) {
    all.iter().for_each(|i| delete(w, *i..*i + 1));
}

/// 1 番を復元できなくする。同じ位置にある 2 番と 3 番も、sync の後に変えておく。
fn break_one(w: &World) {
    for i in [2, 3] {
        fs::write(at(w, i), "changed").unwrap();
    }
}

#[test]
fn ac_0010_01_lists_only_deleted() {
    let w = synced(8);
    delete(&w, 0..3);
    w.pool_write("photos/new.jpg", "new").unwrap();
    let c = w.restore().search().unwrap();
    println!("実際: 一覧={:?}、最後の sync={:?}", c.files, c.synced_at);
    let files: Vec<&str> = c.files.iter().map(|(_, p)| p.as_str()).collect();
    assert_eq!(files, ["photos/0000.jpg", "photos/0001.jpg", "photos/0002.jpg"]);
    assert!(c.synced_at.is_some());
}

#[test]
fn ac_0010_03_rejects_outside() {
    let w = synced(8);
    delete(&w, 0..2);
    w.restore().search().unwrap();
    for bad in ["../etc", "/etc/passwd", "photos/../../etc", "photos/0007.jpg", "", "/"] {
        let e = text_of(w.restore().request(&[name(0), bad.to_string()]));
        println!("実際: {bad:?}={e}");
        assert!(e.contains("一覧にありません"));
    }
    assert!(w.restore().current().unwrap().is_none() && !w.hold().load().unwrap().is_held());
}

#[test]
fn ac_0010_04_waits_for_sync() {
    let w = synced(8);
    delete(&w, 0..2);
    w.restore().search().unwrap();
    let sync = snapraid::attempt(&w.env()).unwrap().unwrap();
    w.restore().request(&[name(0)]).unwrap();
    w.tick();
    let during = run(&w);
    println!("実際: 停止={}、確認コード={:?}", w.hold().load().unwrap().is_held(), during.confirmation_id);
    assert!(w.hold().load().unwrap().is_held() && during.confirmation_id.is_empty());
    drop(sync);
    w.tick();
    assert!(!run(&w).confirmation_id.is_empty());
}

#[test]
fn ac_0010_05_expired() {
    let w = synced(8);
    delete(&w, 0..1);
    request(&w, &[0]);
    w.advance(600);
    w.tick();
    assert_eq!(run(&w).state, RecoveryState::Cancelled);
    assert!(w.sync().is_success());
}

#[test]
fn ac_0010_06_restores_chosen() {
    let w = synced(12);
    delete_each(&w, &[0, 5, 10]);
    request(&w, &[0, 5]);
    confirm_and_run(&w);
    println!("実際: 選ばなかった 1 個がある={}、停止={}", at(&w, 10).exists(), w.hold().load().unwrap().is_held());
    assert!(is_good(&w, 0) && is_good(&w, 5) && !at(&w, 10).exists());
    assert_eq!(run(&w).state, RecoveryState::Verified);
    assert!(!w.hold().load().unwrap().is_held());
}

#[test]
fn ac_0010_07_does_not_overwrite() {
    let w = synced(8);
    delete_each(&w, &[0, 5]);
    fs::write(at(&w, 0), "新しいファイル").unwrap();
    w.restore_now(&["photos"]).unwrap();
    assert_eq!(fs::read(at(&w, 0)).unwrap(), "新しいファイル".as_bytes());
    assert!(is_good(&w, 5));
}

#[test]
fn ac_0010_08_owner() {
    let w = World::built();
    w.disk_write("d1", "trip/2026/a.jpg", "a");
    w.disk_write("d2", "other/b.jpg", "b");
    w.sync();
    fs::remove_dir_all(w.paths().pool().join("trip")).unwrap();
    w.clear_log();
    w.restore_now(&["trip"]).unwrap();
    let line = w.commands().into_iter().find(|c| c.starts_with("chown")).unwrap();
    println!("実際: {line}");
    for p in ["trip", "trip/2026", "trip/2026/a.jpg"] {
        assert!(line.split(' ').any(|x| x == w.paths().disk("d1").join(p).to_string_lossy()));
    }
    assert!(line.contains(" alice: "));
}

/// 名前に特別な記号があっても、選んだファイルだけを復元する。
#[test]
fn restores_names_with_symbols() {
    let w = World::built();
    let names = ["a[1].jpg", "a1.jpg", "b*.jpg", "c?.jpg", "d:e.jpg", "f\\g.jpg", "空白 と日本語.jpg", "-x.jpg"];
    for n in names {
        w.disk_write("d1", &format!("s/{n}"), n);
    }
    w.sync();
    fs::remove_dir_all(w.paths().disk("d1").join("s")).unwrap();
    for n in names.iter().filter(|n| **n != "a1.jpg") {
        w.restore_now(&[&format!("s/{n}")]).unwrap();
        let back = fs::read_to_string(w.paths().disk("d1").join("s").join(n)).unwrap();
        println!("実際: {n}={back}、a1.jpg がある={}", w.paths().disk("d1").join("s/a1.jpg").exists());
        assert_eq!(back, *n);
        assert!(!w.paths().disk("d1").join("s/a1.jpg").exists());
    }
}

#[test]
fn ac_0010_09_missing_disk() {
    let w = synced(8);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    w.unplug(&w.name_of("d3"));
    let e = text_of(w.restore().request(&[name(0)]));
    println!("実際: 結果={e}");
    assert!(e.contains("d3") && e.contains("交換") && !w.hold().load().unwrap().is_held());
}

/// 0 番の復元まで済み、5 番を書いている途中で電源が切れた環境。
fn cut_while_writing() -> World {
    let w = synced(8);
    delete_each(&w, &[0, 5]);
    request(&w, &[0, 5]);
    w.restore().confirm(&w.code()).unwrap();
    w.on("-d d2 ", 1, |w| {
        fs::create_dir_all(at(w, 5).parent().unwrap()).unwrap();
        fs::write(at(w, 5), "書きかけ").unwrap();
        std::panic::panic_any(crate::world::PowerCut)
    });
    w.until_power_cut(|| w.restore().execute());
    w.start_service();
    w
}

#[test]
fn ac_0010_10_resumes() {
    let w = cut_while_writing();
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
    w.restore().retry().unwrap();
    confirm_and_run(&w);
    assert!(is_good(&w, 0) && is_good(&w, 5));
    assert_eq!(run(&w).state, RecoveryState::Verified);
}

#[test]
fn ac_0010_11_held_after_cut() {
    let w = cut_while_writing();
    assert_eq!(w.sync().outcome(), OperationOutcome::Held);
}

#[test]
fn ac_0010_12_not_ours() {
    let w = cut_while_writing();
    fs::remove_file(at(&w, 5)).unwrap();
    fs::write(at(&w, 5), "人のファイル").unwrap();
    w.restore().retry().unwrap();
    confirm_and_run(&w);
    let r = run(&w);
    assert_eq!(fs::read_to_string(at(&w, 5)).unwrap(), "人のファイル");
    assert!(is_good(&w, 0) && r.state == RecoveryState::Incomplete);
    assert!(r.unrecovered().len() == 1 && r.unrecovered()[0].starts_with("photos/0005.jpg"));
}

#[test]
fn ac_0010_13_cannot_cancel() {
    let w = cut_while_writing();
    let e = text_of(w.restore().cancel());
    println!("実際: 結果={e}");
    assert!(e.contains("取り消せません") && e.contains("再開") && e.contains("受け入れ"));
}

#[test]
fn ac_0010_14_leftover() {
    let w = synced(12);
    delete(&w, 1..2);
    delete(&w, 5..6);
    delete(&w, 9..10);
    break_one(&w);
    request(&w, &[1, 5, 9]);
    confirm_and_run(&w);
    let r = run(&w);
    assert_eq!((r.state, r.unrecovered()), (RecoveryState::Incomplete, vec![name(1)]));
    let s = w.sync();
    assert!(s.outcome() == OperationOutcome::Held && s.reason().contains("復元できないファイル"));
}

/// 1 番を復元できない環境。
pub fn incomplete() -> World {
    let w = synced(8);
    delete(&w, 1..2);
    break_one(&w);
    request(&w, &[1]);
    confirm_and_run(&w);
    assert_eq!(run(&w).state, RecoveryState::Incomplete);
    w
}

#[test]
fn ac_0010_15_accept() {
    let w = incomplete();
    accept(&w);
    assert_eq!(run(&w).state, RecoveryState::Accepted);
    assert!(w.sync().is_success());
}

#[test]
fn ac_0010_16_retry_succeeds() {
    let w = synced(8);
    let kept: Vec<Vec<u8>> = [2, 3].iter().map(|i| fs::read(at(&w, *i)).unwrap()).collect();
    delete(&w, 1..2);
    break_one(&w);
    request(&w, &[1]);
    confirm_and_run(&w);
    assert_eq!(run(&w).state, RecoveryState::Incomplete);
    for (i, data) in [2, 3].iter().zip(kept) {
        fs::write(at(&w, *i), data).unwrap();
    }
    w.restore().retry().unwrap();
    confirm_and_run(&w);
    assert!(is_good(&w, 1) && run(&w).state == RecoveryState::Verified);
    assert!(!w.hold().load().unwrap().is_held());
}

#[test]
fn ac_0010_17_accept_many() {
    let w = synced(412);
    // d2 の 101 個を消し、d1 のファイルをすべて変えて、復元できなくする。
    // パリティの位置は HDD での並び順で決まり、番号の順とは限らないので、d1 に元のままのファイルを残さない。
    let mine: Vec<usize> = (0..101).map(|n| n * 4 + 1).collect();
    mine.iter().for_each(|i| fs::remove_file(at(&w, *i)).unwrap());
    (0..103).for_each(|n| fs::write(at(&w, n * 4), "changed").unwrap());
    request(&w, &mine);
    confirm_and_run(&w);
    let r = run(&w);
    assert_eq!(r.unrecovered().len(), 101);
    accept(&w);
    let s = w.sync();
    assert!(s.outcome() == OperationOutcome::Skipped && s.reason().contains("件数の上限") && s.next().contains("1 回だけ通す"));
}

#[test]
fn ac_0010_18_cut_while_swapping_hold() {
    let w = incomplete();
    // 結果は保存したが、停止の置き換えが済んでいない状態に戻す。
    let id = run(&w).work_id;
    w.hold().replace_with_recovering(&id).unwrap();
    w.reboot();
    w.start_service();
    assert_eq!(w.sync().outcome(), OperationOutcome::Held);
    accept(&w);
    assert_eq!(run(&w).state, RecoveryState::Accepted);
}

#[test]
fn ac_0010_19_one_work() {
    let w = cut_while_writing();
    delete(&w, 7..8);
    w.restore().search().unwrap();
    let e = text_of(w.restore().request(&[name(7)]));
    println!("実際: 結果={e}");
    assert!(e.contains("前の復元が終わっていません"));
}

#[test]
fn ac_0010_20_cut_before_release() {
    let w = synced(8);
    delete(&w, 0..1);
    request(&w, &[0]);
    let id = run(&w).work_id;
    confirm_and_run(&w);
    // 検証の一致は保存したが、停止の解除が済んでいない状態に戻す。
    w.hold().raise_recovering(&id).unwrap();
    let path = w.paths().var("recovery.json");
    fs::write(&path, fs::read_to_string(&path).unwrap().replace("\"settled\": true", "\"settled\": false")).unwrap();
    assert_eq!(w.sync().outcome(), OperationOutcome::Held);
    w.reboot();
    w.start_service();
    assert!(w.sync().is_success());
    assert_eq!(w.outcomes(OperationKind::Restore), [OperationOutcome::Succeeded]);
}

#[test]
fn ac_0010_21_writes_only_home_disk() {
    let w = synced(12);
    let before: Vec<_> = ["d1", "d3", "d4"].iter().map(|d| w.disk_hashes(d)).collect();
    delete(&w, 1..2);
    w.restore_now(&[&name(1)]).unwrap();
    let after: Vec<_> = ["d1", "d3", "d4"].iter().map(|d| w.disk_hashes(d)).collect();
    println!("実際: d1・d3・d4 が同じ={}", before == after);
    assert!(before == after && is_good(&w, 1));
}

#[test]
fn ac_0010_22_file_made_while_waiting() {
    let w = synced(8);
    delete_each(&w, &[0, 5]);
    request(&w, &[0, 5]);
    // 人はプールに書くので、別の HDD に入ることもある。
    w.disk_write("d3", &name(0), "人のファイル");
    let before = hex(&Sha256::digest("人のファイル"));
    confirm_and_run(&w);
    let r = run(&w);
    assert_eq!(w.pool_hash(&name(0)), Some(before));
    assert!(is_good(&w, 5) && !at(&w, 0).exists());
    assert!(r.unrecovered().len() == 1 && r.unrecovered()[0].starts_with(&name(0)));
}

#[test]
fn ac_0010_23_disk_gone_while_waiting() {
    let w = synced(8);
    delete(&w, 0..1);
    request(&w, &[0]);
    w.unplug(&w.name_of("d3"));
    w.clear_log();
    w.restore().confirm(&w.code()).unwrap();
    let e = text_of(w.restore().execute());
    println!("実際: 結果={e}、fix={} 回、停止={}", w.snapraid("fix"), w.hold().load().unwrap().is_held());
    assert!(e.contains("d3") && w.snapraid("fix") == 0 && !at(&w, 0).exists());
    assert_eq!(run(&w).state, RecoveryState::Cancelled);
    assert!(!w.hold().load().unwrap().is_held());
    assert!(w.replacement().begin(crate::steps::slot("d3")).is_ok());
}

#[test]
fn ac_0012_20_interrupted_restore_is_recorded() {
    let w = cut_while_writing();
    w.start_service();
    w.restore().retry().unwrap();
    confirm_and_run(&w);
    let r = w.records(OperationKind::Restore);
    println!("実際: 記録={:?}", r.iter().map(|r| (r.outcome, &r.work_id)).collect::<Vec<_>>());
    assert_eq!(r.iter().map(|r| r.outcome).collect::<Vec<_>>(), [OperationOutcome::Interrupted, OperationOutcome::Succeeded]);
    assert!(r[0].work_id == r[1].work_id && r[0].id != r[1].id);
}

/// 停止のファイルを直した後も、終わっていない復元があれば停止する。
#[test]
fn ac_0008_33_fixed_hold_file_with_unfinished_work() {
    let w = cut_while_writing();
    let path = w.paths().var("hold.json");
    fs::write(&path, "{ broken").unwrap();
    w.shell(&kuramori::foundation::infrastructure::store::fix_commands(&path));
    assert_eq!(w.sync().outcome(), OperationOutcome::Held);
}

#[test]
fn waiting_restore_is_cancelled_when_sync_finishes() {
    let w = synced(8);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    // 依頼したときに sync が動いていて、その sync が成功した。
    let lock = snapraid::attempt(&w.env()).unwrap().unwrap();
    w.restore().request(&[name(0)]).unwrap();
    let j = w.journal();
    let r = j.begin("x", OperationKind::Sync, "", "").unwrap();
    j.finish("x", &r, OperationOutcome::Succeeded, Default::default()).unwrap();
    drop(lock);
    Ticker::default().tick(&w.env());
    let r = run(&w);
    assert!(r.state == RecoveryState::Cancelled && r.reason.contains("復元できなくなりました"));
}
