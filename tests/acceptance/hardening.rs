//! 失敗・電源断・別の HDD への入れ替わりが、都合の悪いところで起きたときの試験。

use crate::replace::{accept, begin_missing, held, initialize, now, registered, restore, run, signs};
use crate::steps::{slot, text_of};
use crate::sync::{at, corrupt, delete, synced};
use crate::world::{PowerCut, TB, World, fail, ok};
use kuramori::inventory::domain::disk_health::{HealthStatus, SignKind};
use kuramori::inventory::domain::disk_survey::Mark;
use kuramori::journal::application::journal::Ending;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::application::parity_state;
use kuramori::provisioning::domain::disk_initialization::Purpose;
use kuramori::provisioning::domain::shared::DiskSlot;
use kuramori::provisioning::domain::storage_build::BuildState;
use kuramori::recovery::domain::disk_replacement::ReplacementState;
use kuramori::recovery::domain::recovery_run::{RecoveryState, TargetState};
use std::collections::BTreeMap;
use std::fs;

/// 履歴のファイルに書けないようにする。
fn break_history(w: &World) {
    let path = w.paths().var("history.jsonl");
    if path.exists() {
        fs::rename(&path, w.paths().var("history.kept")).unwrap();
    }
    fs::create_dir(path).unwrap();
}

fn mend_history(w: &World) {
    let (path, kept) = (w.paths().var("history.jsonl"), w.paths().var("history.kept"));
    fs::remove_dir(&path).unwrap();
    if kept.exists() {
        fs::rename(kept, path).unwrap();
    }
}

/// 履歴のファイルに書けない間に動かす。
fn without_history<T>(w: &World, f: impl FnOnce() -> T) -> T {
    break_history(w);
    let result = f();
    mend_history(w);
    result
}

fn edit_json(w: &World, name: &str, f: impl FnOnce(&mut serde_json::Value)) {
    let path = w.paths().var(name);
    let mut v = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    f(&mut v);
    fs::write(path, v.to_string()).unwrap();
}

/// パリティの再作成が途中のまま、受け入れた状態。次の sync で作り直す。
fn unfinished_parity(files: usize) -> World {
    let w = synced(files);
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.cut_power_at(" fix");
    w.until_power_cut(|| w.restore().execute());
    w.start_service();
    accept(&w);
    assert!(parity_state::is_unfinished(&w.env()));
    w.clear_log();
    w
}

/// 作り直している間に起きたことも、sync の前に確かめる（INV-0302・INV-0304・INV-0306）。
#[test]
fn rebuilding_parity_checks_everything_again() {
    type Event = (&'static str, fn(&World), OperationOutcome);
    let events: [Event; 3] = [
        ("停止", |w| w.hold().raise_recovering("R").unwrap(), OperationOutcome::Held),
        ("d3 の取り外し", |w| w.unplug(&w.name_of("d3")), OperationOutcome::Skipped),
        ("101 件の削除", |w| delete(w, 0..101), OperationOutcome::Skipped),
    ];
    for (what, event, expected) in events {
        let w = unfinished_parity(if what.starts_with("101") { 120 } else { 12 });
        w.on(" fix", 1, move |w| {
            event(w);
            None
        });
        let s = w.sync();
        println!("実際: {what}={:?}、理由={}、sync={} 回", s.outcome(), s.reason(), w.snapraid("sync"));
        assert_eq!((s.outcome(), w.snapraid("sync")), (expected, 0));
        assert!(parity_state::is_unfinished(&w.env()));
    }
}

/// 作り直しが途中で止まったら、sync に進まない。
#[test]
fn stopped_rebuild_does_not_sync() {
    let w = unfinished_parity(12);
    w.on(" fix", 1, |_| Some(fail(1, "fix stopped")));
    let s = w.sync();
    println!("実際: 結果={:?}、sync={} 回", s.outcome(), w.snapraid("sync"));
    assert_eq!((s.outcome(), w.snapraid("sync")), (OperationOutcome::Failed, 0));
    assert!(w.sync().is_success() && !parity_state::is_unfinished(&w.env()));
}

/// 中身の壊れたファイルがあれば、受け入れた後も、検証が通るまで「守られている」としない。
#[test]
fn parity_with_corrupt_file_stays_unfinished() {
    let w = synced(12);
    corrupt(&w, 1);
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    initialize(&w, "sdf");
    restore(&w);
    assert_eq!(run(&w).state, RecoveryState::Incomplete);
    let left = parity_state::is_unfinished(&w.env());
    accept(&w);
    let s = w.sync();
    println!("実際: 作り直しが残っている={left}、sync={:?} {}、一覧={:?}、次の操作={}", s.outcome(), s.reason(), s.files(), s.next());
    assert!(left && !s.is_success());
    assert!(s.files() == ["d2: photos/0001.jpg"] && s.next().contains("置き直すか削除"));
    fs::remove_file(at(&w, 1)).unwrap();
    w.sync_pool();
    assert!(w.sync().is_success());
}

/// fstab を書けなくても、欠けたら書き込みを止める（INV-0215）。
#[test]
fn missing_disk_stops_writes_even_if_fstab_fails() {
    let w = World::built();
    w.with(|s| s.findmnt_verify_error = Some("parse error at line 9".into()));
    w.unplug(&w.name_of("d2"));
    let e = text_of(w.pool().inspect());
    println!("実際: 結果={e}、プール={}", w.pool_mode());
    assert!(e.contains("parse error") && w.pool_mode() == "ro");
}

/// 欠けた HDD が無いという誤りだけなら書き換え、ほかの誤りが 1 つでも混じれば元に戻す。
#[test]
fn unreachable_disk_does_not_hide_other_errors() {
    let w = World::built();
    w.unplug(&w.name_of("d2"));
    w.on("findmnt --verify", 9, |_| {
        Some(Ok(kuramori::foundation::domain::port::Output {
            code: 1,
            stdout: "   [E] unreachable on boot required source: UUID=x\n   [E] unreachable on boot required target: /mnt\n".into(),
            stderr: String::new(),
        }))
    });
    let e = text_of(w.pool().inspect());
    println!("実際: 結果={e}");
    assert!(e.contains("required target"));
}

/// 故障した HDD を外す途中のどこで電源が切れても、構築済みにならず、続きから進められる（INV-0219）。
#[test]
fn power_cut_while_dropping_a_failed_disk() {
    for part in ["findmnt --verify", "umount"] {
        let w = World::with_disks();
        w.pooled();
        w.unplug(&w.name_of("d3"));
        w.pool().inspect().unwrap();
        w.cut_power_at(part);
        w.until_power_cut(|| w.build().drop_failed(slot("d3")));
        w.start_service();
        drop_and_finish(&w, part);
    }
}

/// 割り当てだけを保存し、対応表から外す前に電源が切れた。
#[test]
fn power_cut_between_the_two_files() {
    let w = World::with_disks();
    w.pooled();
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    let register = fs::read_to_string(w.paths().var("register.json")).unwrap();
    w.build().drop_failed(slot("d3")).unwrap();
    let copies = ["d1", "d2", "d4"].map(|s| w.paths().disk(s).join(".kuramori-register.json"));
    copies.into_iter().chain([w.paths().var("register.json")]).for_each(|p| fs::write(p, &register).unwrap());
    w.reboot();
    w.start_service();
    drop_and_finish(&w, "保存の間");
}

fn drop_and_finish(w: &World, part: &str) {
    let state = w.build().current().unwrap().unwrap().state;
    println!("実際: {part} の後の段階={state:?}");
    assert_ne!(state, BuildState::Configured);
    if w.inventory().register().unwrap().unwrap().disks.contains_key(&slot("d3")) {
        w.build().drop_failed(slot("d3")).unwrap();
    }
    w.plug("sdf", "NEW", "N1", 2 * TB, "2-1.7");
    w.survey();
    w.initialize("d3", "sdf", Purpose::Build).unwrap();
    w.build().mount_pool().unwrap();
    w.build().configure().unwrap();
    assert_eq!(w.pool_mode(), "rw");
}

/// 構築の途中で外れて戻った HDD を、画面から確認して続けられる（INV-0216）。
#[test]
fn returned_before_the_build_is_done() {
    let w = World::with_disks();
    w.pooled();
    let d3 = w.name_of("d3");
    w.unplug(&d3);
    w.pool().inspect().unwrap();
    w.replug(&d3);
    w.pool().inspect().unwrap();
    let e = text_of(w.build().configure());
    println!("実際: 確認の前={e}");
    assert!(e.contains("d3") && e.contains("戻ったことを確認"));
    w.replacement().confirm_returned("").unwrap();
    w.build().configure().unwrap();
    assert_eq!(w.pool_mode(), "rw");
}

/// 書き込む直前に、名前が別の HDD に付け替わっていれば、書き込まない（INV-0210）。
#[test]
fn renamed_disk_is_not_formatted() {
    for part in ["smartctl", "sgdisk --zap-all"] {
        let w = World::with_disks();
        w.build().assign(&w.survey().propose().unwrap().0).unwrap();
        let i = w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build).unwrap();
        w.init().confirm(&i.id, &w.code(), &w.disk("sdd").serial).unwrap();
        w.on(part, 1, |w| {
            w.edit("sdd", |d| d.serial = "ANOTHER".into());
            None
        });
        w.clear_log();
        let e = text_of(w.init().run(&i.id));
        println!("実際: {part}：{e}、wipefs={} 回、mkfs={} 回", w.ran("wipefs --all"), w.ran("mkfs"));
        assert!(e.contains("確認した HDD"));
        assert_eq!((w.ran("wipefs --all"), w.ran("mkfs")), (0, 0));
        assert_eq!(w.ran("sgdisk --zap-all"), usize::from(part != "smartctl"));
    }
}

/// 初期化が動いている間は、取り消しも、故障の扱いもできない。
#[test]
fn running_initialization_cannot_be_cancelled() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w.initialize("d1", "sdd", Purpose::Build).unwrap();
    let i = w.init().request(slot("d2"), &w.key("sda"), Purpose::Build).unwrap();
    w.init().confirm(&i.id, &w.code(), &w.disk("sda").serial).unwrap();
    let id = i.id.clone();
    w.on("mkfs", 1, move |w| {
        let why = kuramori::foundation::domain::problem::Problem::new("x", "y");
        let all = [text_of(w.init().cancel(&id)), text_of(w.init().abandon(&id, &why)), text_of(w.build().drop_failed(slot("d1")))];
        println!("実際: {all:?}");
        assert!(all[0].contains("取り消せません") && all[1].contains("取り消せません") && all[2].contains("初期化が終わっていない"));
        None
    });
    w.init().run(&i.id).unwrap();
}

/// 登録のときに smartctl が動かなかった HDD も、読めなくなったら止める（INV-0316）。
#[test]
fn smart_unknown_at_registration() {
    let w = World::with_disks();
    w.on("smartctl", 1000, |_| Some(Err("時間切れ".into())));
    w.pooled();
    w.build().configure().unwrap();
    w.clear_hooks();
    w.health().check().unwrap();
    w.edit(&w.name_of("d2"), |d| d.smart.readable = false);
    let s = w.sync();
    println!("実際: 結果={:?}、理由={}", s.outcome(), s.reason());
    assert!(s.outcome() == OperationOutcome::Held && s.reason().contains("SMART を読めなくなった"));
}

/// 総合判定の不合格だけが分かったときは、兆候を示し、SMART を読めたとはしない（POL-0101-HEALTH）。
#[test]
fn verdict_only_is_not_readable() {
    let w = synced(4);
    w.on("smartctl", 1000, |_| Some(ok(r#"{"smart_status": {"passed": false}}"#)));
    let h = w.inventory().health(&BTreeMap::new()).unwrap().remove(&slot("d2")).unwrap();
    println!("実際: 状態={:?}、読めた={}", h.status, h.smart_readable);
    assert!(h.status == HealthStatus::Sign && h.signs[0].kind == SignKind::SmartFailed && !h.smart_readable);
}

/// UUID を読めなかった起動の I/O エラーも、その HDD の兆候にする（INV-0316）。
#[test]
fn io_error_while_uuid_was_unreadable() {
    let w = synced(4);
    w.reboot();
    let d2 = w.name_of("d2");
    let uuid = w.uuid_of("d2");
    w.edit(&d2, |d| d.uuid.clear());
    w.survey();
    w.kernel(&format!("I/O error, dev {d2}, sector 2048 op 0x0:(READ)"));
    w.edit(&d2, |d| d.uuid = uuid);
    w.reboot();
    let all = w.inventory().health(&BTreeMap::new()).unwrap();
    println!("実際: d2={:?}、d1={:?}", all[&slot("d2")].signs, all[&slot("d1")].signs);
    assert!(all[&slot("d2")].signs.iter().any(|s| s.kind == SignKind::IoError) && all[&slot("d1")].signs.is_empty());
}

/// 前の接続位置で起きた切断を、登録し直しても見落とさない。登録し直した後のその端子の切断は、別の HDD のもの。
#[test]
fn disconnect_at_the_former_port() {
    let w = synced(4);
    let d2 = w.name_of("d2");
    let old = w.disk(&d2).port;
    w.kernel(&format!("usb {old}: USB disconnect, device number 5"));
    w.edit(&d2, |d| d.port = "2-3.4".into());
    w.kernel("usb 2-3.4: new SuperSpeed USB device number 6");
    w.inventory().update_ports(&w.survey()).unwrap();
    let count = |w: &World| {
        let all = w.inventory().health(&BTreeMap::new()).unwrap();
        all[&slot("d2")].signs.iter().filter(|s| s.kind == SignKind::UsbDisconnect).count()
    };
    let first = count(&w);
    w.kernel(&format!("usb {old}: USB disconnect, device number 9"));
    println!("実際: 切断={first} 件、別の HDD の切断の後={} 件", count(&w));
    assert_eq!((first, count(&w)), (1, 1));
}

/// 読めないコピーは「コピーが無い」とせず、初期化の対象から外す（INV-0103）。
#[test]
fn unreadable_copy_is_not_absent() {
    let w = World::with_disks();
    w.fill("sda", &[(".kuramori-register.json", "x")]);
    w.edit("sda", |_| ());
    fs::write(w.disk("sda").content.join(".kuramori-register.json"), [0xff, 0xfe, 0x00]).unwrap();
    let s = w.survey();
    let d = s.disks.iter().find(|d| d.device == "/dev/sda").unwrap();
    println!("実際: 印={:?}、理由={:?}", d.mark, s.refusal(d));
    assert!(d.mark == Some(Mark::OldNas) && s.refusal(d).is_some());
}

/// microSD を交換より前のバックアップに戻しても、いま使っている HDD を消さず、示した手順で元に戻せる（REQ-0001-03）。
/// 交換したときに時計が戻っていても、見分けられる。
#[test]
fn older_register_does_not_free_the_disk_in_use() {
    for (name, size, clock) in [("d2", 2 * TB, 60), ("parity1", 4 * TB, 60), ("d2", 2 * TB, -90_000)] {
        let w = synced(12);
        let before = fs::read_to_string(w.paths().var("register.json")).unwrap();
        w.advance(clock);
        begin_missing(&w, name, "sdf", size);
        initialize(&w, "sdf");
        restore(&w);
        assert_eq!(now(&w).state, ReplacementState::Completed);
        let copy = w.paths().disk("d1").join(".kuramori-register.json");
        let kept = fs::read_to_string(&copy).unwrap();
        fs::write(w.paths().var("register.json"), before).unwrap();
        w.start_service();

        let s = w.survey();
        let d = s.disks.iter().find(|d| d.device == "/dev/sdf").unwrap();
        println!("実際: {name} の印={:?}、理由={:?}", d.mark, s.refusal(d));
        assert!(d.mark == Some(Mark::OldNas) && s.refusal(d).is_some());
        assert!(w.inventory().rewrite_copies().is_err() && w.inventory().update_ports(&s).is_err());
        assert_eq!(fs::read_to_string(&copy).unwrap(), kept);

        let steps = w.build().update_register_commands().unwrap();
        println!("実際: 手順={steps:?}");
        w.shell(&steps);
        assert_eq!(w.uuid_of(name), w.disk("sdf").uuid);
        assert!(w.build().update_register_commands().unwrap().is_empty());
        w.health().check().unwrap();
        w.replacement().confirm_returned(&w.health().last().unwrap().id).unwrap();
        assert_eq!(w.pool_mode(), "rw");
    }
}

/// OS を入れ直した Pi に、前に外した HDD も接続されているとき、いちばん新しいコピーから戻す。
#[test]
fn restores_from_the_latest_copy() {
    let w = synced(12);
    let old = w.name_of("d2");
    begin_missing(&w, "d2", "sdf", 2 * TB);
    initialize(&w, "sdf");
    restore(&w);
    w.edit(&old, |d| d.port = "2-3.4".into());
    w.replug(&old);
    w.reboot();
    fs::remove_dir_all(w.root().join("var/lib/kuramori")).unwrap();
    fs::write(w.root().join("etc/fstab"), "").unwrap();
    w.reboot();
    let steps = w.build().readopt_commands(&w.survey());
    println!("実際: 手順={steps:?}");
    w.shell(&steps);
    assert_eq!(w.uuid_of("d2"), w.disk("sdf").uuid);
}

/// microSD に書けなくても、欠けたら書き込みを止める（INV-0215）。
#[test]
fn missing_disk_stops_writes_without_the_state_folder() {
    let w = World::built();
    let path = w.paths().var("runs");
    fs::remove_dir_all(&path).unwrap();
    fs::write(&path, "").unwrap();
    w.unplug(&w.name_of("d2"));
    let e = text_of(w.pool().inspect());
    println!("実際: 結果={e}、プール={}", w.pool_mode());
    assert!(e != "受け付けた" && w.pool_mode() == "ro");
}

/// やり直しの確認が期限切れになっても、動かしていない復元を履歴に加えない（INV-0413）。
#[test]
fn expired_retry_is_not_a_run() {
    let w = synced(12);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    w.restore().request(&["photos/0000.jpg".into()]).unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.on(" fix", 1, |w| {
        break_history(w);
        Some(Err("途中で止まった".into()))
    });
    let _ = w.restore().execute();
    mend_history(&w);
    // 起動し直さずにやり直しても、前の中断は残る。
    w.restore().retry().unwrap();
    assert_eq!(w.outcomes(OperationKind::Restore), [OperationOutcome::Interrupted]);
    w.advance(601);
    w.tick();
    w.start_service();
    println!("実際: 記録={:?}", w.outcomes(OperationKind::Restore));
    assert_eq!(w.outcomes(OperationKind::Restore), [OperationOutcome::Interrupted]);
    w.restore().retry().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    assert_eq!(w.outcomes(OperationKind::Restore), [OperationOutcome::Interrupted, OperationOutcome::Succeeded]);
}

/// 期限切れに気づくのが遅れても、期限の切れた時刻で残す。
#[test]
fn expiry_is_recorded_at_the_deadline() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build).unwrap();
    let deadline = w.state().now.plus_seconds(600);
    w.advance(86_400);
    w.start_service();
    let all = w.records(OperationKind::Confirmation);
    println!("実際: 記録={:?}、期限={}", all.iter().map(|r| r.at.display()).collect::<Vec<_>>(), deadline.display());
    assert_eq!(all.iter().map(|r| (r.outcome, r.at)).collect::<Vec<_>>(), [(OperationOutcome::Expired, deadline)]);
}

/// 送信に時間がかかっても、送り直すまでの間を空ける（INV-0605）。
#[test]
fn slow_failure_still_waits() {
    let w = World::new();
    w.journal().set_webhook("https://discord.com/api/webhooks/1/a").unwrap();
    let run = w.journal().begin("test", OperationKind::Sync, "", "").unwrap();
    w.journal().finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).unwrap();
    w.on("curl", 1, |w| {
        w.advance(20);
        Some(fail(28, "timed out"))
    });
    w.journal().deliver_due().unwrap();
    w.advance(5);
    w.journal().deliver_due().unwrap();
    let early = w.ran("curl");
    w.advance(5);
    w.journal().deliver_due().unwrap();
    println!("実際: 5 秒後={early} 回、10 秒後={} 回", w.ran("curl"));
    assert_eq!((early, w.ran("curl")), (1, 2));
}

/// 割り当て案は、接続している HDD の数で決める（INV-0105）。
#[test]
fn proposal_counts_every_disk() {
    let w = World::with_disks();
    w.plug("sdf", "OLD", "O1", 2 * TB, "2-1.7");
    w.fill("sdf", &[(".kuramori-register.json", "{ broken")]);
    let e = w.survey().propose().unwrap_err();
    println!("実際: 理由={e}");
    assert!(e.contains("いまは 6 台"));
}

/// 停止を保存できないまま始まっていても、復元と取り外しの案内の前に、停止を付け直す（INV-0401・INV-0409）。
#[test]
fn hold_is_restored_before_going_on() {
    let w = synced(12);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    w.restore().request(&["photos/0000.jpg".into()]).unwrap();
    fs::remove_file(w.paths().var("hold.json")).unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.on(" fix", 1, |w| {
        assert!(!w.hold().load().unwrap().reasons.is_empty());
        None
    });
    w.restore().execute().unwrap();

    let w = synced(4);
    signs(&w, "d2", 5);
    let sync = kuramori::protection::infrastructure::snapraid::attempt(&w.env()).unwrap().unwrap();
    w.replacement().begin(slot("d2")).unwrap();
    fs::remove_file(w.paths().var("hold.json")).unwrap();
    drop(sync);
    assert!(now(&w).can_unplug && held(&w));
}

/// 前の復元と交換の停止を解除できていなければ、次を始める前に解除する（INV-0416）。
#[test]
fn earlier_work_is_settled_first() {
    let w = registered();
    restore(&w);
    let r = now(&w);
    assert_eq!(r.state, ReplacementState::Completed);
    w.hold().raise_recovering(&r.id).unwrap();
    for name in ["replacement.json", "recovery.json"] {
        edit_json(&w, name, |v| v["settled"] = false.into());
    }
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    w.replacement().begin(slot("d3")).unwrap();
    let reasons = format!("{:?}", w.hold().load().unwrap().reasons);
    println!("実際: 停止の理由={reasons}");
    assert!(!reasons.contains(&r.id));
}

/// 交換が終わっていない間は、ファイルの復元を始められない（INV-0411）。
#[test]
fn files_wait_for_the_replacement() {
    let w = registered();
    w.replacement().request_restore().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    // 停止は解除したが、交換はまだ終わりを保存していない。
    assert!(w.hold().load().unwrap().reasons.is_empty());
    assert_eq!(w.replacement().current().unwrap().unwrap().state, ReplacementState::Restoring);
    delete(&w, 0..1);
    let e = text_of(w.restore().search().and_then(|_| w.restore().request(&["photos/0000.jpg".into()])));
    println!("実際: 結果={e}");
    assert!(e.contains("終わっていない交換があります"));
}

/// 復元の終わりを履歴に残せなくても、次に起動したときに残す。
#[test]
fn unrecorded_end_of_restore_is_recorded_later() {
    let w = synced(12);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    w.restore().request(&["photos/0000.jpg".into()]).unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.on(" fix", 1, |w| {
        break_history(w);
        Some(Err("途中で止まった".into()))
    });
    let _ = w.restore().execute();
    mend_history(&w);
    assert_eq!(run(&w).state, RecoveryState::Interrupted);
    let ended = w.state().now;
    w.advance(3600);
    w.start_service();
    let all = w.records(OperationKind::Restore);
    println!("実際: 記録={:?}", all.iter().map(|r| (&r.outcome, r.at.display())).collect::<Vec<_>>());
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].outcome, all[0].at), (OperationOutcome::Interrupted, ended));
}

/// 所有者を変える前に、検証の結果を保存する。
#[test]
fn result_is_saved_before_the_owner_changes() {
    let w = synced(12);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    w.restore().request(&["photos/0000.jpg".into()]).unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.cut_power_at("chown");
    w.until_power_cut(|| w.restore().execute());
    let r = w.restore().current().unwrap().unwrap();
    println!("実際: 対象={:?}", r.targets);
    assert_eq!(r.targets[0].state, TargetState::Verified);
    w.start_service();
    w.restore().retry().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    assert!(at(&w, 0).exists() && run(&w).state == RecoveryState::Verified);
}

/// 検証の結果は、HDD に書き終えてから保存する。その後に無くなったファイルは、もう一度復元する（INV-0404）。
#[test]
fn verified_only_after_writing_to_the_disk() {
    let w = synced(12);
    delete(&w, 0..1);
    w.restore().search().unwrap();
    w.restore().request(&["photos/0000.jpg".into()]).unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.on("sync --file-system", 1, |w| {
        println!("実際: 書き終える前の対象={:?}", run(w).targets[0].state);
        assert!(w.ran("-a -d d1") == 0 && run(w).targets[0].state == TargetState::Pending);
        None
    });
    w.cut_power_at("chown");
    w.until_power_cut(|| w.restore().execute());
    assert!(w.ran("sync --file-system") > 0);
    fs::remove_file(at(&w, 0)).unwrap();
    w.start_service();
    w.restore().retry().unwrap();
    w.restore().confirm(&w.code()).unwrap();
    w.restore().execute().unwrap();
    println!("実際: もう一度復元した={}", at(&w, 0).exists());
    assert!(at(&w, 0).exists() && run(&w).state == RecoveryState::Verified);
}

/// HDD に書き終えられなければ、復元を成功にしない。
#[test]
fn failed_flush_is_not_verified() {
    for part in ["d2", "parity1"] {
        let w = synced(12);
        begin_missing(&w, part, "sdf", if part == "d2" { 2 * TB } else { 4 * TB });
        initialize(&w, "sdf");
        w.on("sync --file-system", 1, |_| Some(fail(1, "sync: Input/output error")));
        restore(&w);
        assert_eq!(run(&w).state, RecoveryState::Interrupted);
    }
}

/// 登録した直後に起動し直しても、新しい HDD を「欠けている」と記録しない。
#[test]
fn restart_right_after_registration() {
    let w = synced(12);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    w.replacement().choose(&w.key("sdf")).unwrap();
    let id = now(&w).initialization_id;
    w.init().confirm(&id, &w.code(), &w.disk("sdf").serial).unwrap();
    w.init().run(&id).unwrap();
    w.cut_power_at("smartctl");
    w.until_power_cut(|| w.replacement().advance());
    let before = w.records(OperationKind::Pool).len();
    w.start_service();
    w.pool().inspect().unwrap();
    println!("実際: 交換={:?}、マウント={}、記録の増えた数={}", now(&w).state, w.is_mounted(&w.mount_point("d2")), w.records(OperationKind::Pool).len() - before);
    assert!(now(&w).state == ReplacementState::Initialized && w.is_mounted(&w.mount_point("d2")));
    assert_eq!(w.records(OperationKind::Pool).len(), before);
}

/// 替え直している間に再起動しても、外すように案内した HDD をマウントしたままにしない（INV-0409）。
#[test]
fn replacing_again_keeps_the_disk_detached() {
    let w = registered();
    w.replacement().replace_again().unwrap();
    assert!(now(&w).can_unplug);
    w.reboot();
    w.start_service();
    println!("実際: d2 のマウント={}", w.is_mounted(&w.mount_point("d2")));
    assert!(!w.is_mounted(&w.mount_point("d2")));
}

/// 戻った HDD の確認は、USB の切断だけを確認済みにする。ほかの兆候の停止は残す。
#[test]
fn returned_disk_does_not_hide_other_signs() {
    let w = synced(4);
    signs(&w, "d2", 5);
    let d3 = w.name_of("d3");
    w.kernel(&format!("usb {}: USB disconnect, device number 5", w.disk(&d3).port));
    w.unplug(&d3);
    w.pool().inspect().unwrap();
    w.replug(&d3);
    w.pool().inspect().unwrap();
    w.health().check().unwrap();
    let shown = w.health().last().unwrap().id;
    w.replacement().confirm_returned(&shown).unwrap();
    let left = w.hold().load().unwrap().describe();
    println!("実際: 残った停止={left}、プール={}", w.pool_mode());
    assert!(left.contains("d2") && !left.contains("USB の切断") && held(&w) && w.pool_mode() == "rw");
}

/// 中断を記録できていない構築は、続きの実行に使わない。成功を中断と記録しない。
#[test]
fn interrupted_build_starts_a_new_run() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w.reboot();
    let e = without_history(&w, || w.start_service());
    println!("実際: 起動の誤り={e:?}");
    w.pooled();
    w.build().configure().unwrap();
    assert_eq!(w.outcomes(OperationKind::Build), [OperationOutcome::Interrupted, OperationOutcome::Succeeded]);
}

/// 初期化の成功を履歴に残せなくても、次に起動したとき、取り消しではなく成功と記録する。
#[test]
fn unrecorded_initialization_is_a_success() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    let i = w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build).unwrap();
    w.init().confirm(&i.id, &w.code(), &w.disk("sdd").serial).unwrap();
    // 状態を保存した直後に電源が切れて、終わり方も履歴も残っていないところに戻す。
    let file = w.paths().var("runs").join("provisioning").join(format!("{}.json", i.run_id));
    let open = fs::read_to_string(&file).unwrap();
    let history = fs::read_to_string(w.paths().var("history.jsonl")).unwrap_or_default();
    w.init().run(&i.id).unwrap();
    fs::write(file, open).unwrap();
    fs::write(w.paths().var("history.jsonl"), history).unwrap();
    w.start_service();
    let all = w.outcomes(OperationKind::Initialization);
    println!("実際: 記録={all:?}");
    assert_eq!(all, [OperationOutcome::Succeeded]);
}

/// 送る前に回数を保存する。送った後に止まっても、上限を超えて送り続けない（INV-0605）。
#[test]
fn attempts_are_saved_before_sending() {
    let w = World::new();
    w.journal().set_webhook("https://discord.com/api/webhooks/1/a").unwrap();
    let run = w.journal().begin("test", OperationKind::Sync, "", "").unwrap();
    w.journal().finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).unwrap();
    let mut sent = 0;
    for _ in 0..10 {
        let before = w.ran("curl");
        w.clear_hooks();
        w.on("curl", 1, |_| std::panic::panic_any(PowerCut));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.journal().deliver_due()));
        sent += w.ran("curl") - before;
        w.advance(400);
    }
    println!("実際: 送信={sent} 回、状態={:?}", w.journal().notifications().unwrap()[0].state);
    assert_eq!(sent, 4);
}

/// 確認の終わりの記録が遅れても、終わった時刻で残す。
#[test]
fn late_record_keeps_the_time() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    let i = w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build).unwrap();
    let ended = w.state().now;
    let _ = without_history(&w, || w.confirmation().cancel(&i.confirmation_id, "取り消し"));
    w.advance(3600);
    w.start_service();
    let all = w.records(OperationKind::Confirmation);
    println!("実際: 記録={:?}", all.iter().map(|r| r.at.display()).collect::<Vec<_>>());
    assert_eq!(all.iter().map(|r| r.at).collect::<Vec<_>>(), [ended]);
}

/// 前の NAS から残ったタイマーを、試験の間は動かさない（INV-0301）。
#[test]
fn trial_disables_old_timers() {
    let w = World::built();
    w.enable_timers();
    w.trial().start().unwrap();
    println!("実際: タイマー={:?}", w.state().timers);
    assert!(w.state().timers.is_empty());
}

/// すべての割り当て名で、欠けている間も交換を最後まで進められる。
#[test]
fn every_slot_can_be_replaced() {
    for s in DiskSlot::INITIAL {
        let w = synced(8);
        begin_missing(&w, &s.name(), "sdf", w.disk(&w.name_of(&s.name())).size);
        initialize(&w, "sdf");
        restore(&w);
        println!("実際: {s}={:?}、プール={}", now(&w).state, w.pool_mode());
        assert_eq!((now(&w).state, w.pool_mode()), (ReplacementState::Completed, "rw"));
    }
}
