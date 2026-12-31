use crate::world::{GB, World};
use kuramori::foundation::infrastructure::store::Lock;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::trial::Trial;
use kuramori::protection::domain::change_limit::ChangeLimit;
use kuramori::protection::domain::protection_setup::{ProtectionSetup, SetupState, TrialItem};
use std::fs;

fn now(w: &World) -> ProtectionSetup {
    w.trial().current().unwrap()
}

fn show(w: &World) -> ProtectionSetup {
    let s = now(w);
    for r in &s.results {
        println!("実際: {}={}{}", r.item.label(), if r.passed { "合格" } else { "不合格 " }, r.reason);
    }
    println!("実際: 段階={:?}、理由={}、次の操作={}、タイマー={:?}", s.state, s.failure, s.next, w.state().timers);
    s
}

/// 復元の確認コードを待つところまで進める。
fn until_restore(w: &World) {
    w.trial().start().unwrap();
    w.trial().run().unwrap();
    w.restore().request_for_trial().unwrap();
}

/// 再起動の了承を待つところまで進める。
fn until_reboot(w: &World) {
    until_restore(w);
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    w.trial().run().unwrap();
}

fn reboot_and_finish(w: &World) {
    w.trial().approve_reboot().unwrap();
    w.reboot();
    w.start_service();
    w.trial().run().unwrap();
}

fn failed_at(w: &World, item: TrialItem) -> ProtectionSetup {
    let s = show(w);
    assert_eq!(s.state, SetupState::Untested);
    let last = s.results.last().unwrap();
    assert!(!last.passed && last.item == item, "{item:?} が不合格になる");
    assert!(w.state().timers.is_empty());
    s
}

/// 実際の大きさ（1 MB）のファイルで試す。
#[test]
fn ac_0007_01_spread() {
    let w = World::built();
    let t = Trial::new(w.env());
    t.start().unwrap();
    t.run().unwrap();
    let folder = now(&w).folders[0].clone();
    // 復元の試験のために消した 1 個を、HDD にも反映する。
    w.sync_pool();
    let counts: Vec<usize> = ["d1", "d2", "d3", "d4"].iter().map(|d| fs::read_dir(w.paths().disk(d).join(&folder)).unwrap().count()).collect();
    let size = fs::metadata(w.paths().pool().join(&folder).join("file001.bin")).unwrap().len();
    println!("実際: HDD ごとの数={counts:?}、プールの数={}、大きさ={size}", fs::read_dir(w.paths().pool().join(&folder)).unwrap().count());
    assert!(counts.iter().all(|c| *c >= 1) && counts.iter().sum::<usize>() == 99 && size >= 1_000_000);
    assert!(now(&w).results[0].passed);
}

/// 空きが、残す空きより少ない HDD には、入らなくてもよい。
#[test]
fn spread_ignores_full_disks() {
    let w = World::built();
    w.with(|s| {
        s.starve = Some("d2".into());
        s.free.insert("d2".into(), 40 * GB);
    });
    w.trial().start().unwrap();
    w.trial().run().unwrap();
    assert!(show(&w).results[0].passed);
}

#[test]
fn ac_0007_02_all_pass() {
    let w = World::built();
    until_reboot(&w);
    reboot_and_finish(&w);
    let s = show(&w);
    assert!(s.all_passed() && s.state == SetupState::Enabled);
}

const DENIED: &str = "type=AVC msg=audit(1798340500.123:99): avc:  denied  { read } for  pid=1 comm=\"snapraid\" name=\"x\"";

#[test]
fn ac_0007_03_selinux() {
    let w = World::built();
    until_reboot(&w);
    let epoch = 1_798_340_400 + 200; // 2026-12-27 12:03:20 +09:00
    w.with(|s| s.avc = DENIED.replace("1798340500", &epoch.to_string()));
    reboot_and_finish(&w);
    let s = failed_at(&w, TrialItem::Selinux);
    assert!(s.failure.contains("denied"));
}

#[test]
fn ac_0007_04_timers_after_cleanup() {
    let w = World::built();
    until_reboot(&w);
    w.trial().approve_reboot().unwrap();
    w.reboot();
    w.start_service();
    w.on(" sync", 1, |w| {
        println!("実際: 後始末の sync の間のタイマー={:?}", w.state().timers);
        assert!(w.state().timers.is_empty());
        None
    });
    w.trial().run().unwrap();
    let next = w.trial().next_runs().unwrap();
    println!("実際: 終わった後のタイマー={:?}、次に動く日時={next:?}", w.state().timers);
    assert!(w.state().timers.len() == 2 && next.len() == 2);
}

#[test]
fn ac_0007_05_failed_trial_can_restart() {
    let w = World::built();
    w.with(|s| s.starve = Some("d4".into()));
    w.trial().start().unwrap();
    w.trial().run().unwrap();
    failed_at(&w, TrialItem::Spread);
    w.with(|s| s.starve = None);
    until_reboot(&w);
    reboot_and_finish(&w);
    assert_eq!(show(&w).state, SetupState::Enabled);
}

#[test]
fn ac_0007_06_leaves_user_files() {
    let w = World::built();
    w.pool_write("family/me.jpg", "大事な写真").unwrap();
    let before = w.pool_hash("family/me.jpg");
    until_reboot(&w);
    reboot_and_finish(&w);
    let left: Vec<String> = fs::read_dir(w.paths().pool()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    println!("実際: ハッシュ値が同じ={}、プールに残ったもの={left:?}、上限={:?}", before == w.pool_hash("family/me.jpg"), w.limits().current().unwrap());
    assert_eq!(before, w.pool_hash("family/me.jpg"));
    assert!(!left.iter().any(|n| n.contains("trial")));
    assert_eq!(w.limits().current().unwrap(), ChangeLimit { max_removed: 100, max_updated: 500 });
}

#[test]
fn ac_0007_07_first_night() {
    let w = World::built();
    until_reboot(&w);
    reboot_and_finish(&w);
    let s = w.sync();
    assert!(s.is_success() && s.reason().contains("変更はありません"));
}

#[test]
fn ac_0007_08_cleanup_respects_limit() {
    let w = crate::sync::synced(120);
    until_reboot(&w);
    crate::sync::delete(&w, 0..101);
    reboot_and_finish(&w);
    let s = show(&w);
    assert_eq!(s.state, SetupState::Untested);
    assert!(s.failure.contains("件数の上限") && w.state().timers.is_empty());
}

#[test]
fn ac_0007_09_waits_for_approval() {
    let w = World::built();
    until_reboot(&w);
    w.advance(3600);
    w.tick();
    println!("実際: 段階={:?}、再起動={} 回", now(&w).state, w.ran("systemctl reboot"));
    assert!(now(&w).state == SetupState::AwaitingReboot && w.ran("systemctl reboot") == 0);
}

#[test]
fn ac_0007_10_resumes_after_reboot() {
    let w = World::built();
    until_reboot(&w);
    w.trial().approve_reboot().unwrap();
    w.reboot();
    w.clear_log();
    w.start_service();
    let s = show(&w);
    assert_eq!(s.results.len(), 6);
    w.trial().run().unwrap();
    println!("実際: 再起動の後の snapraid sync={} 回（後始末の分）", w.snapraid("sync"));
    assert!(w.snapraid("sync") == 1 && w.ran("dd if=") > 0);
    assert_eq!(show(&w).state, SetupState::Enabled);
}

#[test]
fn ac_0007_11_power_cut() {
    let w = World::built();
    w.trial().start().unwrap();
    w.cut_power_at(" sync");
    w.until_power_cut(|| w.trial().run());
    w.start_service();
    failed_at(&w, TrialItem::Sync);
    until_reboot(&w);
    reboot_and_finish(&w);
    assert_eq!(show(&w).state, SetupState::Enabled);
}

#[test]
fn ac_0007_12_a_no_file_on_a_disk() {
    let w = World::built();
    w.with(|s| s.starve = Some("d3".into()));
    w.trial().start().unwrap();
    w.trial().run().unwrap();
    let s = failed_at(&w, TrialItem::Spread);
    assert!(s.failure.contains("400 個") && s.next.contains("偶然入らない") && s.next.contains("もう一度試験"));
}

#[test]
fn ac_0007_12_b_second_sync_has_changes() {
    let w = World::built();
    w.trial().start().unwrap();
    w.on(" diff", 1, |_| None);
    w.on(" diff", 1, |w| {
        w.disk_write("d1", "someone.txt", "x");
        None
    });
    w.trial().run().unwrap();
    failed_at(&w, TrialItem::Sync);
}

#[test]
fn ac_0007_12_c_restored_file_differs() {
    let w = World::built();
    until_restore(&w);
    w.on("chown --no-dereference", 1, |w| {
        let s = w.trial().current().unwrap();
        fs::write(w.paths().pool().join(s.restoring.unwrap().path), "違う中身").unwrap();
        None
    });
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    failed_at(&w, TrialItem::Restore);
}

#[test]
fn ac_0007_12_d_limit_does_not_stop() {
    let w = World::built();
    until_restore(&w);
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    w.fake_snapraid("diff", 0, "summary:removed:0\nsummary:updated:0\nsummary:exit:equal\n");
    w.trial().run().unwrap();
    failed_at(&w, TrialItem::Limit);
}

#[test]
fn ac_0007_12_e_unmounted_does_not_stop() {
    let w = World::built();
    until_restore(&w);
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    // d1 をアンマウントする操作が効かなかったことにする。
    let d1 = w.mount_point("d1");
    w.on(&format!("umount {d1}"), 1, |_| crate::world::ok("").into());
    w.trial().run().unwrap();
    failed_at(&w, TrialItem::Unmount);
    assert_eq!(w.pool_mode(), "rw");
}

#[test]
fn ac_0007_12_f_not_mounted_after_reboot() {
    let w = World::built();
    until_reboot(&w);
    w.trial().approve_reboot().unwrap();
    w.unplug(&w.name_of("d3"));
    w.reboot();
    w.start_service();
    let s = failed_at(&w, TrialItem::Reboot);
    assert!(s.failure.contains("d3"));
}

#[test]
fn ac_0007_13_killed_while_unmounted() {
    for lost in [false, true] {
        let w = World::built();
        until_restore(&w);
        w.restore().confirm(&w.code()).unwrap();
        w.restore().execute().unwrap();
        // 上限の試験の sync は diff まで進む。アンマウントの試験は、その後の umount から始まる。
        let d1 = w.mount_point("d1");
        w.on(&format!("umount {d1}"), 1, |w| {
            w.on("findmnt", 99, |w| {
                (!w.is_mounted(&w.mount_point("d1"))).then(|| std::panic::panic_any(crate::world::PowerCut))
            });
            None
        });
        w.until_killed(|| w.trial().run());
        w.clear_hooks();
        assert!(!w.is_mounted(&w.mount_point("d1")) && w.pool().is_watch_suspended());
        if lost {
            w.unplug("sdd");
        }
        w.start_service();
        println!("実際: HDD が無い={lost}、d1 のマウント={}、プール={}", w.is_mounted(&w.mount_point("d1")), w.pool_mode());
        failed_at(&w, TrialItem::Unmount);
        assert_eq!((w.is_mounted(&w.mount_point("d1")), w.pool_mode()), (!lost, if lost { "ro" } else { "rw" }));
        assert!(!w.pool().is_watch_suspended());
    }
}

#[test]
fn ac_0006_14_no_watch_in_trial() {
    let w = World::built();
    until_restore(&w);
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    let d1 = w.mount_point("d1");
    w.on(&format!("umount {d1}"), 1, |w| {
        w.on("findmnt", 99, |w| {
            // アンマウントの操作が終わり、点検がロックを取れるようになってから、5 分ごとの点検を行う。
            let idle = Lock::attempt(&w.paths().run("pool.lock")).unwrap().is_some();
            if idle && !w.is_mounted(&w.mount_point("d1")) {
                println!("実際: アンマウントしている間に点検した");
                w.clear_hooks();
                w.advance(300);
                w.pool().inspect().unwrap();
            }
            None
        });
        None
    });
    w.trial().run().unwrap();
    let pool = w.records(OperationKind::Pool);
    let skipped = w.records(OperationKind::Sync).into_iter().filter(|r| r.outcome == OperationOutcome::Skipped).count();
    println!("実際: 欠けの記録={} 件、試験の見送り={skipped} 件、プール={}、点検の再開={}", pool.len(), w.pool_mode(), !w.pool().is_watch_suspended());
    assert!(pool.is_empty() && skipped == 2 && w.pool_mode() == "rw" && !w.pool().is_watch_suspended());
    assert_eq!(now(&w).state, SetupState::AwaitingReboot);
}

/// タイマーを有効にした直後に電源が切れても、合格を保存できていなければ、タイマーを動かさない。
#[test]
fn ac_0007_11_power_cut_while_enabling() {
    let w = World::built();
    until_reboot(&w);
    w.trial().approve_reboot().unwrap();
    w.reboot();
    w.start_service();
    w.on("systemctl enable", 1, |w| {
        w.enable_timers();
        std::panic::panic_any(crate::world::PowerCut)
    });
    w.until_power_cut(|| w.trial().run());
    assert_eq!(w.state().timers.len(), 2);
    w.start_service();
    assert_eq!(show(&w).state, SetupState::Untested);
    assert!(w.state().timers.is_empty());
}

/// 片方のタイマーだけが有効になって失敗したときも、両方を無効に戻す。
#[test]
fn half_enabled_timers_are_disabled() {
    let w = World::built();
    until_reboot(&w);
    w.on("systemctl enable", 1, |w| {
        w.with(|s| s.timers.insert("kuramori-sync.timer".into()));
        Some(crate::world::fail(1, "Failed to enable unit"))
    });
    reboot_and_finish(&w);
    assert!(show(&w).state == SetupState::Untested && w.state().timers.is_empty());
}

/// 試験の前からあった拒否は数えず、時計が戻った後の拒否は数える。
#[test]
fn ac_0007_03_selinux_range() {
    let old = DENIED.replace("1798340500.123:99", "1798300000.000:7");
    let w = World::built();
    w.with(|s| s.avc = old.clone());
    until_reboot(&w);
    reboot_and_finish(&w);
    assert_eq!(show(&w).state, SetupState::Enabled);

    let w = World::built();
    w.with(|s| s.avc = old.clone());
    until_reboot(&w);
    w.with(|s| s.avc = format!("{old}\n{}", DENIED.replace("1798340500.123:99", "1700000000.000:3")));
    reboot_and_finish(&w);
    assert!(failed_at(&w, TrialItem::Selinux).failure.contains("1 件"));
}

/// 試験でアンマウントした HDD を戻す処理が失敗しても、試験は不合格で終わる。
#[test]
fn ac_0007_13_remount_fails() {
    let w = World::built();
    w.trial().start().unwrap();
    w.pool().unmount_for_trial(kuramori::inventory::domain::disk_identity::DiskSlot::D1).unwrap();
    w.on("findmnt", 1, |_| Some(crate::world::fail(1, "findmnt: failed")));
    let r = w.trial().recover();
    println!("実際: 結果={r:?}");
    assert!(r.is_err() && show(&w).state == SetupState::Untested);
    // 戻せなくても点検は再開し、次の点検で元に戻る。
    assert!(!w.pool().is_watch_suspended());
    w.pool().inspect().unwrap();
    assert!(w.is_mounted(&w.mount_point("d1")));
}

/// AC-0007-12-EACHFAIL、AC-0X84KF51-06-UNTESTED：試験の前に d1 を取り外した構成でも、アンマウントの項目は残っている HDD で試す。
#[test]
fn ac_0007_12_e_after_removing_d1() {
    use kuramori::provisioning::domain::layout_change::ChangeKind;
    let w = World::built();
    let id = crate::layout_change::confirmed(&w, ChangeKind::RemoveData, Some("d1"), None);
    crate::layout_change::change(&w).run(&id).unwrap();
    until_reboot(&w);
    let s = show(&w);
    assert!(s.results.iter().any(|r| r.item == TrialItem::Unmount && r.passed), "アンマウントの項目が合格する");
    assert_eq!(w.pool_mode(), "rw");
}
