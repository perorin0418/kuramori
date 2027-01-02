//! 構成の変更で、データを失わないための扱い（検証の AI レビューの指摘への対応）。

use crate::layout_change::*;
use crate::replace::{begin_missing, initialize, restore, run as recovery};
use crate::steps::{body, slot, text_of};
use crate::sync::synced;
use crate::web::Browser;
use crate::world::{TB, World, fail};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::change_guard::resume_change;
use kuramori::protection::application::parity_state;
use kuramori::protection::infrastructure::snapraid;
use kuramori::provisioning::domain::layout_change::{ChangeKind, ChangeState};
use kuramori::recovery::domain::recovery_run::RecoveryState;
use kuramori::recovery::domain::tolerance::{Waiver, exceeded};
use kuramori::sharing::application::trash::Trash;
use std::sync::{Arc, Mutex};

fn state(w: &World) -> ChangeState {
    let c = now(w);
    println!("実際: 状態={}、理由={:?}", c.state.label(), c.reason);
    c.state
}

fn remove_d1(w: &World) -> String {
    confirmed(w, ChangeKind::RemoveData, Some("d1"), None)
}

/// HDD の上の利用者のファイル。
fn own(w: &World, slot: &str) -> Vec<(String, String)> {
    w.disk_hashes(slot).into_iter().filter(|(p, _)| p.starts_with("docs/")).collect()
}

fn run_change(w: &World, id: &str) -> String {
    let result = text_of(change(w).run(id));
    println!("実際: 結果={result}");
    result
}

fn add_data(w: &World) -> String {
    plug(w, "sdf", "NEW1", TB);
    confirmed(w, ChangeKind::AddData, None, Some("sdf"))
}

fn add_parity(w: &World) {
    plug(w, "sdf", "NEW1", 4 * TB);
    let id = confirmed(w, ChangeKind::AddParity, None, Some("sdf"));
    change(w).run(&id).unwrap();
}

fn delete_many(w: &World) {
    for i in 0..101 {
        w.pool_write(&format!("many/{i}.txt"), body(i)).unwrap();
    }
    w.sync();
    for i in 0..101 {
        std::fs::remove_file(w.paths().pool().join(format!("many/{i}.txt"))).unwrap();
    }
    w.sync_pool();
}

/// AC-0X84KF6F-13-GONE：移している間に取り外す HDD が抜けたら、移し終えたことにしない。最後のコピーの直後でも同じ。
#[test]
fn ac_0x84kf6f_13_target_unplugged_while_moving() {
    for last in [false, true] {
        let w = World::built();
        files(&w, 8);
        let originals = own(&w, "d1");
        let id = remove_d1(&w);
        let gone = w.name_of("d1");
        let unplug = gone.clone();
        let nth = if last { originals.len() } else { 1 };
        let mut seen = 0;
        w.on("copied ", nth as u32, move |w| {
            seen += 1;
            if seen == nth {
                w.unplug(&unplug);
            }
            None
        });
        run_change(&w, &id);
        let after = state(&w);
        println!("実際: 最後のコピーの直後={last}、割り当て={:?}", slots(&w));
        assert_ne!(after, ChangeState::Completed);
        assert!(slots(&w).contains(&"d1".to_string()));
        w.replug(&gone);
        w.reboot();
        w.pool().inspect().unwrap();
        println!("実際: 戻した後の d1={}/{}", own(&w, "d1").len(), originals.len());
        assert_eq!(own(&w, "d1"), originals);
    }
}

/// AC-0X84KF6F-13-GONE、AC-0X84KF51-25-MIDCOPY：移している間の電源断の後、取り外す HDD が無ければ、移し終えたことにしない。
#[test]
fn ac_0x84kf6f_13_target_gone_after_reboot() {
    let w = World::built();
    files(&w, 8);
    let id = remove_d1(&w);
    w.cut_power_at("copied ");
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    w.unplug(&w.name_of("d1"));
    w.reboot();
    w.start_service();
    resume_change(&w.env()).unwrap();
    let after = state(&w);
    println!("実際: 割り当て={:?}", slots(&w));
    assert_ne!(after, ChangeState::Completed);
    assert!(slots(&w).contains(&"d1".to_string()));
}

/// AC-0X84KF51-25-MIDCOPY：中止では、元と同じ内容と確かめられたコピーだけを消し、残したものは画面に示す。
#[test]
fn ac_0x84kf51_25_abort_keeps_unverified_copy() {
    let w = World::built();
    files(&w, 8);
    let originals = own(&w, "d1");
    let id = remove_d1(&w);
    let mut seen = 0;
    w.on("copied ", 2, move |_| {
        seen += 1;
        if seen == 2 {
            std::panic::panic_any(crate::world::PowerCut);
        }
        None
    });
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    // 電源が切れている間に、移し終えた 1 件の元を書き換える。
    let changed = originals[0].0.clone();
    std::fs::write(w.paths().disk("d1").join(&changed), "rewritten").unwrap();
    w.start_service();
    change(&w).abort(&id).unwrap();
    resume_change(&w.env()).unwrap();
    let left = change(&w).leftover_copies().unwrap();
    let page = Browser::new(&w).see("/layout");
    println!("実際: 状態={}、残したコピー={left:?}", state(&w).label());
    assert_eq!(left.len(), 1);
    assert!(left[0].ends_with(&changed));
    assert!(std::path::Path::new(&left[0]).exists());
    assert!(page.contains("消さずに残したコピー") && page.contains(&changed));
}

/// AC-0X84KF6F-04-SAME：前の変更の移動の一覧は、今の変更の完了の判定と削除に使わない。
#[test]
fn ac_0x84kf6f_04_stale_manifest() {
    let w = World::built();
    files(&w, 4);
    w.disk_write("d2", "other/keep.txt", "keep");
    let kept = w.paths().disk("d2").join("other/keep.txt");
    let stale = serde_json::json!({
        "change": "old",
        "from": w.paths().disk("d1"),
        "entries": [{"path": "other/keep.txt", "to": w.paths().disk("d2")}],
    });
    std::fs::write(w.paths().var("change-moves.json"), stale.to_string()).unwrap();
    let id = remove_d1(&w);
    run_change(&w, &id);
    let left = change(&w).leftover_copies().unwrap();
    println!("実際: 状態={}、前の残り={left:?}、残る={}", state(&w).label(), kept.exists());
    assert_eq!(state(&w), ChangeState::Completed);
    assert!(kept.exists());
    assert!(left.iter().any(|p| p.ends_with("other/keep.txt")));
}

/// AC-0X84KF6F-10-OPEN：中止でなければ、開いているファイルを強制して切断せず、閉じてから進める。
#[test]
fn ac_0x84kf6f_10_opened_while_moving() {
    let w = World::built();
    files(&w, 8);
    let id = remove_d1(&w);
    w.on("copied ", 1, |w| {
        open_file(w, "docs/f000.txt");
        None
    });
    let result = run_change(&w, &id);
    let waiting = state(&w);
    let disconnects = w.ran("smbcontrol");
    println!("実際: 切断={disconnects}、d1 のマウント={}", w.is_mounted(&w.mount_point("d1")));
    assert!(result.contains("f000.txt"));
    assert_ne!(waiting, ChangeState::Completed);
    assert_eq!(disconnects, 0);
    assert!(w.is_mounted(&w.mount_point("d1")));
    std::fs::remove_dir_all(w.paths().at("/proc/100")).unwrap();
    w.advance(60);
    w.tick();
    assert_eq!(state(&w), ChangeState::Completed);
}

/// FEAT-0X84KF6F：構成が初期の形でなくなった後も、対応表から設定を作り直せる。
#[test]
fn req_0x84kf6f_rebuild_from_changed_layout() {
    let w = World::built();
    let id = remove_d1(&w);
    change(&w).run(&id).unwrap();
    std::fs::remove_file(w.paths().var("build.json")).unwrap();
    w.build().recover().unwrap();
    let built = w.build().current().unwrap().map(|b| b.is_configured());
    println!("実際: 構築済み={built:?}、プール={:?}", w.pool_branches());
    assert_eq!(built, Some(true));
}

/// AC-0X84KF51-29-COUNT、INV-0X82DCT0：兆候の確認し直しは、件数の上限を通さない。強制のオプションがあっても調べる。
#[test]
fn ac_0x84kf51_29_worse_sign_does_not_pass_limit() {
    let w = World::built();
    delete_many(&w);
    let id = remove_d1(&w);
    w.edit(&w.name_of("d3"), |d| d.smart.reallocated = 5);
    run_change(&w, &id);
    assert_eq!(state(&w), ChangeState::Reconfirming);
    assert!(now(&w).reason.unwrap().contains("d3"));
    change(&w).confirm(&id, &w.code(), "", false).unwrap();
    run_change(&w, &id);
    let shown = waiting_display(&w);
    println!("実際: 2 回目の表示={shown}");
    assert_eq!(state(&w), ChangeState::Reconfirming);
    assert!(shown.contains("一覧"));
    change(&w).confirm(&id, &w.code(), "", false).unwrap();
    run_change(&w, &id);
    assert_eq!(state(&w), ChangeState::Completed);
}

/// AC-0X84KF51-45
#[test]
fn ac_0x84kf51_45_count_limit_code_expired() {
    let w = World::built();
    delete_many(&w);
    let id = remove_d1(&w);
    run_change(&w, &id);
    assert_eq!(state(&w), ChangeState::Reconfirming);
    w.advance(601);
    assert!(w.confirmation().waiting().unwrap().is_none());
    run_change(&w, &id);
    let shown = waiting_display(&w);
    println!("実際: 出し直した表示={shown}");
    assert!(shown.contains("一覧"));
    change(&w).confirm(&id, &w.code(), "", false).unwrap();
    run_change(&w, &id);
    println!("実際: 状態={}", state(&w).label());
    assert_eq!(state(&w), ChangeState::Completed);
}

/// INV-0X82DCT0：比べている間に対象でない HDD が外れたら、sync しない。
#[test]
fn inv_0x82dct0_disk_lost_during_diff() {
    let w = World::built();
    files(&w, 4);
    let id = add_data(&w);
    let gone = w.name_of("d2");
    w.on(" diff", 1, move |w| {
        w.unplug(&gone);
        None
    });
    let before = w.snapraid("sync");
    run_change(&w, &id);
    println!("実際: sync の回数={}", w.snapraid("sync") - before);
    assert_eq!(w.snapraid("sync"), before);
    assert_ne!(state(&w), ChangeState::Completed);
}

/// INV-0X82DCT0-CHANGE-SYNC：sync が動いていたら、変更を始めず、停止を解除する。
#[test]
fn inv_0x82dct0_change_sync_busy_at_run() {
    let w = World::built();
    let id = add_data(&w);
    let busy = snapraid::attempt(&w.env()).unwrap().unwrap();
    let result = run_change(&w, &id);
    drop(busy);
    let reasons = w.hold().load().unwrap().reasons.len();
    println!("実際: 停止の理由の数={reasons}、書き込み={}", w.disk("sdf").writes);
    assert!(result.contains("sync か scrub"));
    assert_eq!(state(&w), ChangeState::Cancelled);
    assert_eq!(reasons, 0);
    assert_eq!(w.disk("sdf").writes, 0);
    assert_eq!(w.outcomes(OperationKind::LayoutChange), [OperationOutcome::Cancelled]);
}

/// INV-0X82DCT0-CHANGE-SYNC：パリティの再作成が済んでいない間は、変更を始めない。
#[test]
fn inv_0x82dct0_parity_unfinished() {
    let w = World::built();
    plug(&w, "sdf", "NEW1", TB);
    parity_state::mark_unfinished(&w.env()).unwrap();
    let why = refused(request(&w, ChangeKind::AddData, None, Some("sdf")));
    println!("実際: 理由={why}");
    assert!(why.contains("パリティの再作成"));
}

/// INV-0319-LAST-RUN：変更の中の sync も、始める前に未完了で保存する。
#[test]
fn inv_0319_change_sync_is_saved_as_unfinished() {
    let w = World::built();
    files(&w, 4);
    w.advance(3600);
    let id = add_data(&w);
    let seen = Arc::new(Mutex::new(None));
    let got = seen.clone();
    let started = w.state().now;
    w.on(" diff", 1, move |w| {
        *got.lock().unwrap() = w.runner().last_run().map(|l| (l.started_at, l.succeeded));
        None
    });
    change(&w).run(&id).unwrap();
    let during = *seen.lock().unwrap();
    println!("実際: 途中の記録={during:?}、後={:?}", w.runner().last_run().map(|l| l.succeeded));
    assert_eq!(during, Some((started, false)));
    assert!(w.runner().last_run().unwrap().succeeded);
}

/// INV-0303-PRECHECK：中止の後の sync の前にも、後から出た兆候を調べて、確認し直す。
#[test]
fn inv_0303_new_sign_before_abort_sync() {
    let w = World::built();
    files(&w, 4);
    let id = add_data(&w);
    w.on("mkfs.xfs", 1, |w| {
        w.edit(&w.name_of("d3"), |d| d.smart.reallocated = 5);
        Some(fail(1, "mkfs: error"))
    });
    let before = w.snapraid("sync");
    run_change(&w, &id);
    let c = now(&w);
    println!("実際: 状態={}、確認待ち={}、sync={}", c.state.label(), c.asked, w.snapraid("sync") - before);
    assert_eq!(c.state, ChangeState::Aborting);
    assert!(c.asked && waiting_display(&w).contains("d3"));
    // 確認を待つ間は、あきらめて交換する操作を出さない。
    w.unplug(&w.name_of("d2"));
    let offered = w.replacement().can_abort_give_up(slot("d2")).unwrap();
    println!("実際: あきらめる操作={offered}");
    assert!(!offered);
}

/// INV-0X82DCT0：別の段のパリティとして書き直す記録は、書き込みを始めたときだけ残す。
#[test]
fn inv_0x82dct0_rewriting_only_after_write() {
    for part in [" diff", "--force-full"] {
        let w = World::built();
        add_parity(&w);
        files(&w, 4);
        let id = confirmed(&w, ChangeKind::RemoveParity, Some("parity1"), None);
        w.on(part, 1000, |_| Some(fail(1, "snapraid: error")));
        run_change(&w, &id);
        let rewritten = change(&w).rewritten_parity().unwrap().map(|s| s.name());
        println!("実際: {part} の失敗、状態={}、書き直し中={rewritten:?}", state(&w).label());
        assert_eq!(rewritten.is_some(), part == "--force-full");
        println!("実際: parity1 のマウント={}", w.is_mounted(&w.mount_point("parity1")));
    }
}

/// AC-0X84KF6F-08-TRASHAGE：移している途中にごみ箱の処理が動いても、移した日時を引き継ぐ。
#[test]
fn ac_0x84kf6f_08_trash_during_change() {
    let w = World::built();
    crate::share::enable(&w);
    w.advance(400 * 24 * 3600);
    w.disk_write("d1", "ごみ箱/old.txt", "sute");
    Trash::new(w.env()).purge(None).unwrap();
    w.advance(20 * 24 * 3600);
    w.sync();
    let id = remove_d1(&w);
    w.on("copied ", 1, |w| {
        Trash::new(w.env()).purge(None).unwrap();
        None
    });
    change(&w).run(&id).unwrap();
    Trash::new(w.env()).purge(None).unwrap();
    w.advance(10 * 24 * 3600 + 3600);
    w.sync();
    let at = w.state().now;
    let done = Trash::new(w.env()).purge(Some(&at)).unwrap();
    println!("実際: 30 日を過ぎた後に消した={:?}", done.deleted);
    assert_eq!(done.deleted, ["ごみ箱/old.txt"]);
}

/// AC-0011-35：別の HDD も欠けている間に、交換の復元をやり直せる。
#[test]
fn ac_0011_35_retry_with_another_disk_missing() {
    let w = World::built();
    add_parity(&w);
    files(&w, 12);
    let before = w.disk_hashes("d2");
    w.unplug(&w.name_of("d3"));
    begin_missing(&w, "d2", "sdg", 3 * TB);
    initialize(&w, "sdg");
    w.on(" fix", 1, |_| Some(Err("途中で止まった".into())));
    restore(&w);
    assert_eq!(recovery(&w).state, RecoveryState::Interrupted);
    w.restore().retry().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    println!("実際: 実行={}", text_of(w.restore().execute()));
    println!("実際: d2={}/{}", w.disk_hashes("d2").len(), before.len());
    assert_eq!(w.disk_hashes("d2"), before);
}

/// AC-0011-40：確認コードを入れる前に HDD が戻ったら、復元をあきらめない。
#[test]
fn ac_0011_40_disk_back_before_give_up() {
    let w = synced(8);
    let id = add_data(&w);
    let gone = [w.name_of("d2"), w.name_of("d3")];
    let lost = gone.clone();
    w.on("mkfs.xfs", 1, move |w| {
        lost.iter().for_each(|g| w.unplug(g));
        None
    });
    run_change(&w, &id);
    w.pool().inspect().unwrap();
    w.replacement().request_abort_give_up(slot("d2")).unwrap();
    let code = w.code();
    w.replug(&gone[1]);
    w.reboot();
    w.pool().confirm_return(&[slot("d3")]).unwrap();
    println!("実際: 欠け={:?}、マウント={}", w.pool().missing().unwrap().iter().map(|s| s.name()).collect::<Vec<_>>(), w.is_mounted(&w.mount_point("d3")));
    let result = text_of(w.replacement().confirm_abort_give_up(&code));
    println!("実際: 結果={result}");
    assert!(result.contains("あきらめません"));
    assert!(w.replacement().current().unwrap().is_none());
}

/// INV-0407：台数の条件と、受け入れた後の免除。
#[test]
fn inv_0407_tolerance_rules() {
    let (d1, d2, d3, p1) = (slot("d1"), slot("d2"), slot("d3"), slot("parity1"));
    let one = exceeded(d1, &[d1, d2], None, 1);
    let two = exceeded(d1, &[d1, d2], None, 2);
    let parity = exceeded(p1, &[p1], Some(slot("parity2")), 1);
    let rewritten = exceeded(d1, &[d1], Some(p1), 1);
    let mut waiver = Waiver::default();
    waiver.after_replacement(d1, &[d1, d2, d3]);
    let applied = (waiver.applies(d1), waiver.applies(d2), waiver.applies(d3));
    waiver.keep(&[d3]);
    println!("実際: {one:?} {two:?} {parity:?} {rewritten:?}、免除={applied:?}、戻った後={waiver:?}");
    assert_eq!(one, Some(vec![d2]));
    assert_eq!(two, None);
    assert_eq!(parity, None);
    assert_eq!(rewritten, Some(vec![p1]));
    assert_eq!(applied, (false, true, true));
    assert!(!waiver.applies(d2) && waiver.applies(d3));
}

/// INV-0X82DCT0-CHANGE-SYNC、INV-0X82DCT0：パリティの再作成が済んでいなくても、中止の sync で作り直して検証し、中止を終える。
#[test]
fn inv_0x82dct0_abort_rebuilds_unfinished_parity() {
    let w = World::built();
    files(&w, 4);
    let id = add_data(&w);
    w.on("mkfs.xfs", 1, |w| {
        parity_state::mark_unfinished(&w.env()).unwrap();
        Some(fail(1, "mkfs: error"))
    });
    let before = (w.snapraid("fix"), w.snapraid("check"));
    run_change(&w, &id);
    let ran = (w.snapraid("fix") - before.0, w.snapraid("check") - before.1);
    let unfinished = parity_state::is_unfinished(&w.env());
    println!("実際: fix と check の回数={ran:?}、未完了={unfinished}");
    assert_eq!(state(&w), ChangeState::Aborted);
    assert_eq!(ran, (1, 1));
    assert!(!unfinished);
}

/// AC-0X84KF51-29-COUNT：件数の上限の確認し直しは、中止の sync でも、通すファイルの一覧を画面に示す。
#[test]
fn ac_0x84kf51_29_reconfirm_shows_list() {
    let w = World::built();
    delete_many(&w);
    let id = remove_d1(&w);
    run_change(&w, &id);
    assert_eq!(state(&w), ChangeState::Reconfirming);
    let page = Browser::new(&w).see("/layout");
    println!("実際: 一覧の表示={}", page.contains("layout-removed") || page.contains("many"));
    assert!(page.contains("削除（101 件）") && page.contains("many"));
    change(&w).abort(&id).unwrap();
    let page = Browser::new(&w).see("/layout");
    println!("実際: 状態={}、確認待ち={}", state(&w).label(), now(&w).asked);
    assert!(now(&w).asked);
    assert!(page.contains("削除（101 件）") && page.contains("many"));
}

/// AC-0X84KF51-29：確認し直しの間の中止で実行権を取れなくても、後の点検で中止を進める。
#[test]
fn ac_0x84kf51_29_abort_while_busy_is_done_later() {
    let w = World::built();
    delete_many(&w);
    let id = remove_d1(&w);
    run_change(&w, &id);
    assert_eq!(state(&w), ChangeState::Reconfirming);
    let busy = snapraid::attempt(&w.env()).unwrap().unwrap();
    change(&w).abort(&id).unwrap();
    assert_eq!(state(&w), ChangeState::Reconfirming);
    drop(busy);
    change(&w).inspect().unwrap();
    assert_eq!(state(&w), ChangeState::Aborting);
}

/// AC-0X84KF51-25-MIDCOPY：中止でコピーを消すとき、ほかの変更の消去記録は捨てない。
#[test]
fn ac_0x84kf51_25_keeps_other_removed_records() {
    let w = World::built();
    files(&w, 8);
    let path = w.env().paths.var("change-removed.json");
    std::fs::write(&path, r#"[["other","d2","docs/x"]]"#).unwrap();
    let id = remove_d1(&w);
    let mut seen = 0;
    w.on("copied ", 2, move |_| {
        seen += 1;
        if seen == 2 {
            std::panic::panic_any(crate::world::PowerCut);
        }
        None
    });
    w.until_power_cut(|| change(&w).run(&id));
    w.clear_hooks();
    w.start_service();
    change(&w).abort(&id).unwrap();
    resume_change(&w.env()).unwrap();
    let left = std::fs::read_to_string(&path).unwrap_or_default();
    println!("実際: 状態={}、記録={left}", state(&w).label());
    assert!(left.contains("other"));
}

/// AC-0X84KF6F-08-TRASHAGE：引き継ぐ前に移し先が使えない回があっても、移した日時を失わない。
#[test]
fn ac_0x84kf6f_08_destination_unavailable_before_handover() {
    let w = World::built();
    crate::share::enable(&w);
    w.advance(400 * 24 * 3600);
    w.disk_write("d1", "ごみ箱/old.txt", "sute");
    // ごみ箱に移してから 20 日後に、初めて見る。移した日時より、初めて見た日時が後になる。
    w.advance(20 * 24 * 3600);
    Trash::new(w.env()).purge(None).unwrap();
    w.sync();
    let id = remove_d1(&w);
    change(&w).run(&id).unwrap();
    let to = ["d2", "d3", "d4"].into_iter().find(|s| w.paths().disk(s).join("ごみ箱/old.txt").exists()).unwrap();
    let gone = w.name_of(to);
    w.unplug(&gone);
    w.pool().inspect().unwrap();
    Trash::new(w.env()).purge(None).unwrap();
    w.replug(&gone);
    w.reboot();
    w.pool().confirm_return(&[slot(to)]).unwrap();
    Trash::new(w.env()).purge(None).unwrap();
    let purge_after = |days: i64| {
        w.advance(days * 24 * 3600);
        w.sync();
        let at = w.state().now;
        Trash::new(w.env()).purge(Some(&at)).unwrap().deleted
    };
    let (early, late) = (purge_after(15), purge_after(16));
    println!("実際: 移し先={to}、初めて見た日の 15 日後に消した={early:?}、31 日後={late:?}");
    assert!(early.is_empty());
    assert_eq!(late, ["ごみ箱/old.txt"]);
}

/// INV-0407：あきらめて始める操作は、欠けている HDD にだけ出し、兆候だけの HDD には出さない。
#[test]
fn inv_0407_give_up_only_for_missing_disk() {
    let w = synced(8);
    let id = add_data(&w);
    let gone = [w.name_of("d2"), w.name_of("d3")];
    w.on("mkfs.xfs", 1, move |w| {
        gone.iter().for_each(|g| w.unplug(g));
        None
    });
    run_change(&w, &id);
    w.pool().inspect().unwrap();
    w.edit(&w.name_of("d1"), |d| d.smart.reallocated = 5);
    let offered = |s| w.replacement().can_abort_give_up(slot(s)).unwrap();
    let (sign, missing) = (offered("d1"), offered("d2"));
    println!("実際: 兆候だけの d1={sign}、欠けた d2={missing}");
    assert!(!sign && missing);
}

/// INV-0303-PRECHECK：中止の sync でパリティを作り直している間に故障の兆候が出たら、sync せずに確認し直す。
#[test]
fn inv_0303_new_sign_during_parity_rebuild() {
    let w = World::built();
    files(&w, 4);
    let id = add_data(&w);
    let synced_before = Arc::new(Mutex::new(0));
    let seen = synced_before.clone();
    w.on("mkfs.xfs", 1, |w| {
        parity_state::mark_unfinished(&w.env()).unwrap();
        Some(fail(1, "mkfs: error"))
    });
    w.on(" fix", 1, move |w| {
        w.edit(&w.name_of("d3"), |d| d.smart.reallocated = 5);
        *seen.lock().unwrap() = w.snapraid("sync");
        None
    });
    run_change(&w, &id);
    let c = now(&w);
    let synced = w.snapraid("sync") - *synced_before.lock().unwrap();
    println!("実際: 状態={}、確認待ち={}、作り直しの後の sync={synced}", c.state.label(), c.asked);
    assert_eq!(c.state, ChangeState::Aborting);
    assert!(c.asked && waiting_display(&w).contains("d3"));
    assert_eq!(synced, 0);
    change(&w).confirm(&id, &w.code(), "", false).unwrap();
    run_change(&w, &id);
    assert_eq!(state(&w), ChangeState::Aborted);
    assert!(!parity_state::is_unfinished(&w.env()));
}
