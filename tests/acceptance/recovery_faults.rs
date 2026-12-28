//! 復元と交換の途中で、電源断・読み取りの誤り・別の HDD の故障が重なったときの試験。

use crate::replace::{accept, begin_missing, held, initialize, now, partly, registered, restore, run};
use crate::steps::{slot, text_of};
use crate::sync::{at, delete, synced};
use crate::world::{PowerCut, TB, World, fail};
use kuramori::protection::infrastructure::snapraid;
use kuramori::provisioning::domain::disk_initialization::Purpose;
use kuramori::recovery::domain::disk_replacement::ReplacementState;
use kuramori::recovery::domain::recovery_run::{RecoveryState, Scope};
use std::fs;

const READ_ERROR: &str = "error_io:3:d1:photos/0000.jpg: Read error\nsummary:error_soft:0\nsummary:error_io:1\nsummary:error_data:0\nsummary:exit:error\n";

fn name(i: usize) -> String {
    format!("photos/{i:04}.jpg")
}

/// 選んだファイルを消し、復元の途中（`part` のコマンド）で電源を切る。
fn cut_at(part: &str, chosen: &[usize]) -> World {
    let w = synced(12);
    chosen.iter().for_each(|i| delete(&w, *i..*i + 1));
    w.restore().search().unwrap();
    w.restore().request(&chosen.iter().map(|i| name(*i)).collect::<Vec<_>>()).unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.cut_power_at(part);
    w.until_power_cut(|| w.restore().execute());
    w.start_service();
    w
}

fn go(w: &World) {
    w.restore().confirm(&w.code()).unwrap();
    println!("実際: 実行={}", text_of(w.restore().execute()));
}

/// 後から人が置いたファイルは、復元が何度中断しても消さない（INV-0403）。
#[test]
fn ac_0010_12_keeps_the_file_through_another_interruption() {
    let w = cut_at("-d d2 ", &[0, 5, 10]);
    fs::write(at(&w, 5), "人のファイル").unwrap();
    w.restore().retry().unwrap();
    w.on("-d d3 ", 1, |_| Some(Err("途中で止まった".into())));
    go(&w);
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
    w.restore().retry().unwrap();
    go(&w);
    let kept = fs::read_to_string(at(&w, 5)).unwrap_or_default();
    println!("実際: 人のファイル={kept}");
    assert_eq!(kept, "人のファイル");
}

#[test]
fn ac_0010_12_keeps_the_file_after_asking_to_accept() {
    let w = cut_at("-d d2 ", &[0, 5]);
    fs::write(at(&w, 5), "人のファイル").unwrap();
    w.restore().request_accept().unwrap();
    w.restore().cancel_accept().unwrap();
    w.restore().retry().unwrap();
    go(&w);
    let kept = fs::read_to_string(at(&w, 5)).unwrap_or_default();
    println!("実際: 人のファイル={kept}");
    assert_eq!(kept, "人のファイル");
}

/// 検証が読み取りの誤りで止まったら、その後のファイルを検証済みにしない（INV-0404・INV-0405）。
#[test]
fn ac_0010_14_check_stopped_by_read_error() {
    let w = synced(12);
    delete(&w, 0..1);
    delete(&w, 5..6);
    delete(&w, 8..9);
    w.restore().search().unwrap();
    w.restore().request(&[name(0), name(8)]).unwrap();
    w.fake_snapraid("-a", 1, READ_ERROR);
    go(&w);
    let r = run(&w);
    assert_eq!((r.state, r.unrecovered()), (RecoveryState::Interrupted, vec![name(0), name(8)]));
    w.restore().retry().unwrap();
    go(&w);
    assert_eq!(run(&w).state, RecoveryState::Verified);
}

#[test]
fn ac_0011_29_check_stopped_by_read_error() {
    let w = registered();
    w.fake_snapraid("-d d2 -a", 1, &READ_ERROR.replace("d1:photos/0000", "d2:photos/0001"));
    restore(&w);
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
    w.restore().request_accept().unwrap();
    let shown = run(&w).unrecovered();
    assert!(shown.iter().any(|l| l.contains("すべてのファイル")));
}

/// パリティの再作成をあきらめても、次の sync が成功したら、本当に守られている。
#[test]
fn ac_0011_12_parity_given_up_is_rebuilt_by_sync() {
    let w = synced(12);
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    // 大きさだけがそろい、中身がまだ無いところで電源が切れる。
    w.on(" fix", 1, |w| {
        fs::File::create(w.paths().disk("parity1").join("snapraid.parity")).unwrap().set_len(3 * 256 * 1024).unwrap();
        std::panic::panic_any(PowerCut)
    });
    w.until_power_cut(|| w.restore().execute());
    w.start_service();
    w.restore().request_accept().unwrap();
    let r = run(&w);
    assert!(!r.unrecovered().is_empty() && !r.reason.contains(" 0 件"));
    w.restore().confirm_accept(&w.code()).unwrap();
    w.replacement().advance().unwrap();
    let synced = w.sync().is_success();
    let check = snapraid::run(&w.env(), &snapraid::args(&["-d", "parity", "check"])).unwrap();
    println!("実際: sync の成功={synced}、パリティの検証={}、強制のオプション={} 回", check.ok(), w.ran("--force"));
    assert!(synced && check.ok() && w.ran("--force") == 0);
}

/// 作り直したパリティの検証が通るまで、sync を成功にしない。
#[test]
fn unfinished_parity_is_not_called_safe() {
    let w = synced(12);
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.cut_power_at(" fix");
    w.until_power_cut(|| w.restore().execute());
    w.start_service();
    accept(&w);
    w.fake_snapraid("-d parity check", 1, READ_ERROR);
    let first = w.sync();
    println!("実際: 検証が通らない sync={:?}、理由={}", first.outcome(), first.reason());
    assert!(!first.is_success() && first.reason().contains("パリティ"));
    let scrub = w.runner().scrub(false);
    println!("実際: その間の scrub={}", scrub.state.reason());
    assert!(!scrub.state.is_success() && scrub.state.reason().contains("パリティ"));
    assert!(w.sync().is_success());
}

/// 登録が済んだ直後に電源が切れても、取りやめられない（INV-0410）。
#[test]
fn ac_0011_20_withdraw_after_unnoticed_registration() {
    let w = synced(12);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.replacement().choose(&w.key("sdf")).unwrap();
    let id = now(&w).initialization_id;
    w.init().confirm(&id, &w.code(), "N-sdf").unwrap();
    w.init().run(&id).unwrap();
    let e = text_of(w.replacement().withdraw());
    println!("実際: 結果={e}");
    assert!(e.contains("取りやめられません") && held(&w));
}

/// 2 つのファイルの保存の間で電源が切れても、続きから進める。
#[test]
fn ac_0011_21_cut_while_replacing_again() {
    let w = registered();
    w.replacement().request_restore().unwrap();
    let id = now(&w).id;
    w.restore().supersede(&id).unwrap();
    w.reboot();
    w.start_service();
    let r = now(&w);
    assert!(r.state == ReplacementState::Holding && r.can_unplug && held(&w));
    w.plug("sdg", "NEW", "S2", 2 * TB, "2-3.2");
    initialize(&w, "sdg");
    restore(&w);
    assert_eq!(now(&w).state, ReplacementState::Completed);
}

#[test]
fn ac_0011_24_cut_while_giving_up() {
    let w = registered();
    let r = now(&w);
    let uuid = w.uuid_of("d2");
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    w.restore().give_up(Scope::Disk { slot: slot("d2"), uuid }, &r.id, vec!["d2 のすべてのファイル".into()]).unwrap();
    assert_eq!(now(&w).state, ReplacementState::Restoring);
    accept(&w);
    assert_eq!(now(&w).state, ReplacementState::Completed);
}

#[test]
fn cut_while_choosing_a_disk() {
    let w = synced(4);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    let r = now(&w);
    w.init().request(slot("d2"), &w.key("sdf"), Purpose::Replacement(r.id)).unwrap();
    assert_eq!(now(&w).state, ReplacementState::Initializing);
}

/// 復元が止まった後に別の HDD が欠けても、両方の HDD を示して、あきらめられる。
#[test]
fn ac_0011_24_give_up_after_interruption() {
    for from_restore in [false, true] {
        let w = registered();
        w.replacement().request_restore().unwrap();
        w.restore().confirm(&w.code()).unwrap();
        w.on(" fix", 1, |_| Some(Err("途中で止まった".into())));
        let _ = w.restore().execute();
        assert_eq!(run(&w).state, RecoveryState::Interrupted);
        w.unplug(&w.name_of("d3"));
        w.pool().inspect().unwrap();
        if !from_restore {
            w.replacement().give_up().unwrap();
        }
        w.restore().request_accept().unwrap();
        let shown = run(&w).unrecovered();
        assert!(["d2", "d3"].iter().all(|d| shown.iter().any(|l| l.starts_with(d))));
        w.restore().confirm_accept(&w.code()).unwrap();
        assert_eq!((now(&w).state, w.pool_mode()), (ReplacementState::Completed, "ro"));
        assert!(w.replacement().begin(slot("d3")).is_ok());
    }
}

/// 停止を解除した直後に保存できなくても、次に画面を開けば受け入れ済みになる（INV-0405）。
#[test]
fn ac_0010_15_accepted_after_failed_save() {
    let w = crate::restore::incomplete();
    w.restore().request_accept().unwrap();
    let r = run(&w);
    w.hold().confirm_accept(&r.work_id, &r.accept_id, &w.code()).unwrap();
    w.hold().accept(&r.work_id, &r.accept_id, &r.loss_key()).unwrap();
    assert_eq!(run(&w).state, RecoveryState::Accepted);
}

/// やり直しの確認が期限切れになっても、何も書いていなければ、前に調べた一覧を残す。
#[test]
fn ac_0011_29_list_survives_expired_retry() {
    let w = partly();
    w.restore().retry().unwrap();
    w.advance(600);
    w.tick();
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
    w.restore().request_accept().unwrap();
    assert_eq!(run(&w).unrecovered(), [name(1)]);
}

/// 外した HDD は、ファイルシステムを読めなくなっていても選べない（INV-0415）。
#[test]
fn ac_0011_23_old_disk_without_uuid() {
    let w = synced(4);
    let old = w.name_of("d2");
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.edit(&old, |d| {
        d.uuid.clear();
        d.fstype.clear();
    });
    w.replug(&old);
    let before = w.disk(&old).writes;
    let e = text_of(w.replacement().choose(&w.key(&old)));
    println!("実際: 結果={e}、書き込み={} 回", w.disk(&old).writes - before);
    assert!(e.contains("この交換で外した HDD") && w.disk(&old).writes == before);
}

/// 復元が途中で失敗しても、終了コードだけで「直せないファイル」を決めない。
#[test]
fn ac_0011_21_check_without_result() {
    let w = registered();
    w.on("-d d2 -a check", 1, |_| Some(fail(1, "killed")));
    restore(&w);
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
}
