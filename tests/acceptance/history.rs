use crate::steps::text_of;
use crate::world::World;
use kuramori::journal::application::journal::Ending;
use kuramori::journal::domain::notification::NotificationState;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome, OperationRecord};
use std::os::unix::fs::PermissionsExt;

const URL: &str = "https://discord.com/api/webhooks/123456/SECRET-token_1";

fn end(w: &World, kind: OperationKind, outcome: OperationOutcome) {
    let j = w.journal();
    let run = j.begin("test", kind, "対象", "").unwrap();
    j.finish("test", &run, outcome, Ending::because("理由の文").next("次の操作")).unwrap();
}

fn record(id: &str, kind: OperationKind, outcome: OperationOutcome, w: &World, days_ago: i64) -> OperationRecord {
    let at = w.state().now.plus_seconds(-days_ago * 86400);
    OperationRecord { id: id.into(), kind, outcome, at, target: String::new(), reason: String::new(), next: String::new(), work_id: String::new(), files: vec![] }
}

fn logged(w: &World, part: &str) -> Vec<String> {
    w.state().said.iter().filter(|l| l.contains(part)).cloned().collect()
}

fn sent(w: &World) -> usize {
    w.state().log.iter().filter(|c| c.program == "curl").count()
}

#[test]
fn ac_0012_03_same_run_is_recorded_once() {
    let w = World::new();
    let j = w.journal();
    let run = j.begin("test", OperationKind::Sync, "", "").unwrap();
    for _ in 0..2 {
        j.finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).unwrap();
    }
    println!("実際: 履歴={} 件、通知={} 件", j.history().unwrap().records.len(), j.notifications().unwrap().len());
    assert_eq!((j.history().unwrap().records.len(), j.notifications().unwrap().len()), (1, 1));
}

#[test]
fn ac_0012_05_notifies_everywhere() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Skipped);
    w.journal().deliver_due().unwrap();
    let body = w.state().log.iter().find(|c| c.program == "curl").unwrap().stdin.clone().unwrap();
    println!("実際: 送信={} 件、画面の通知={} 件、本文={}", sent(&w), w.journal().notifications().unwrap().len(), body.replace(URL, "<URL>"));
    assert_eq!((sent(&w), w.journal().notifications().unwrap().len()), (1, 1));
    let logged = logged(&w, "sync：見送り");
    println!("実際: ログ={logged:?}");
    assert_eq!(logged.len(), 1);
    for part in ["見送り", "理由の文", "次の操作"] {
        assert!(body.contains(part) && logged[0].contains(part), "{part} が無い");
    }
    assert!(body.contains("2026-12-27 12:00"));
    // 送り先の URL は、ほかの人が見られるコマンドの引数に出さない。
    assert!(!w.commands().iter().any(|c| c.contains("SECRET")));
}

#[test]
fn ac_0012_06_without_webhook() {
    let w = World::new();
    end(&w, OperationKind::Sync, OperationOutcome::Failed);
    w.journal().deliver_due().unwrap();
    println!("実際: 送信={} 件、画面の通知={} 件", sent(&w), w.journal().notifications().unwrap().len());
    println!("実際: ログ={:?}", logged(&w, "sync：失敗"));
    assert_eq!((sent(&w), w.journal().notifications().unwrap().len(), logged(&w, "sync：失敗").len()), (0, 1, 1));
}

#[test]
fn ac_0012_07_gives_up_after_three_retries() {
    let w = World::new();
    w.with(|s| s.webhook_status = "500".into());
    w.journal().set_webhook(URL).unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Failed);
    for _ in 0..200 {
        w.journal().deliver_due().unwrap();
        w.advance(5);
    }
    let n = w.journal().notifications().unwrap().remove(0);
    println!("実際: 送信={} 回、状態={:?}、履歴={} 件", sent(&w), n.state, w.journal().history().unwrap().records.len());
    assert_eq!((sent(&w), n.state), (4, NotificationState::Undelivered));
    assert_eq!(w.journal().history().unwrap().records.len(), 1);
}

#[test]
fn ac_0012_08_success_is_quiet() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Succeeded);
    w.journal().deliver_due().unwrap();
    println!("実際: 送信={} 件", sent(&w));
    assert_eq!(sent(&w), 0);
}

#[test]
fn ac_0012_09_webhook_file_mode() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    let mode = std::fs::metadata(w.paths().etc("discord-webhook")).unwrap().permissions().mode() & 0o777;
    println!("実際: 権限={mode:o}、設定済み={}", w.journal().has_webhook().unwrap());
    assert_eq!(mode, 0o600);
    assert!(w.journal().has_webhook().unwrap());
}

#[test]
fn ac_0012_11_rejects_other_urls() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    for bad in ["https://example.com/", "http://127.0.0.1/", ""] {
        let e = text_of(w.journal().set_webhook(bad));
        println!("実際: {bad:?}={e}");
        assert!(e.contains("Discord の Webhook の URL ではありません"));
    }
    assert_eq!(std::fs::read_to_string(w.paths().etc("discord-webhook")).unwrap().trim(), URL);
}

#[test]
fn ac_0012_12_test_message() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    let r = w.journal().test_webhook();
    let body = w.state().log[0].stdin.clone().unwrap();
    println!("実際: 送信={} 件、結果={}", sent(&w), text_of(r.clone()));
    assert!(r.is_ok() && body.contains("試し送信") && sent(&w) == 1);
}

#[test]
fn ac_0012_14_exactly_72_hours() {
    let w = World::new();
    end(&w, OperationKind::Sync, OperationOutcome::Succeeded);
    w.advance(72 * 3600);
    w.journal().daily().unwrap();
    println!("実際: 超過={:?}、通知={} 件", w.journal().overdue_hours().unwrap(), w.journal().notifications().unwrap().len());
    assert_eq!((w.journal().overdue_hours().unwrap(), w.journal().notifications().unwrap().len()), (None, 0));
}

#[test]
fn ac_0012_15_never_synced() {
    let w = World::new();
    end(&w, OperationKind::Build, OperationOutcome::Succeeded);
    w.advance(72 * 3600 + 60);
    w.journal().daily().unwrap();
    println!("実際: 超過={:?} 時間、通知={} 件", w.journal().overdue_hours().unwrap(), w.journal().notifications().unwrap().len());
    assert_eq!((w.journal().overdue_hours().unwrap(), w.journal().notifications().unwrap().len()), (Some(72), 1));
}

#[test]
fn ac_0012_16_prunes_after_a_year() {
    let w = World::new();
    use OperationKind::*;
    use OperationOutcome::*;
    for r in [
        record("built", Build, Succeeded, &w, 500),
        record("synced", Sync, Succeeded, &w, 400),
        record("f366", Sync, Failed, &w, 366),
        record("f365", Sync, Failed, &w, 365),
    ] {
        w.journal().append(r).unwrap();
    }
    w.journal().daily().unwrap();
    let left: Vec<String> = w.journal().history().unwrap().records.into_iter().filter(|r| r.kind != Overdue).map(|r| r.id).collect();
    println!("実際: 残った記録={left:?}");
    assert_eq!(left, ["built", "synced", "f365"]);
}

#[test]
fn ac_0012_22_clears_webhook() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    w.journal().clear_webhook().unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Failed);
    w.journal().deliver_due().unwrap();
    println!("実際: ファイル={}、送信={} 件", w.paths().etc("discord-webhook").exists(), sent(&w));
    assert!(!w.paths().etc("discord-webhook").exists() && sent(&w) == 0);
}

/// 履歴を読めない間は、空とみなして上書きしない。理由はログに残す（INV-0601・INV-0604）。
#[test]
fn unreadable_history_is_never_erased() {
    let w = World::new();
    end(&w, OperationKind::Sync, OperationOutcome::Succeeded);
    let path = w.paths().var("history.jsonl");
    let broken = [std::fs::read(&path).unwrap(), vec![0xff, 0xfe, b'\n']].concat();
    std::fs::write(&path, &broken).unwrap();
    let j = w.journal();
    let run = j.begin("test", OperationKind::Sync, "", "").unwrap();
    let e = text_of(j.finish("test", &run, OperationOutcome::Failed, Ending::because("容量が足りない")));
    let daily = text_of(j.daily());
    println!("実際: 追加={e}\n実際: 1 日 1 回の確認={daily}、ログ={:?}", logged(&w, "容量が足りない"));
    assert!(e.contains("読めません") && daily.contains("読めません"));
    assert_eq!(std::fs::read(&path).unwrap(), broken);
    assert_eq!(logged(&w, "容量が足りない").len(), 1);
}

#[test]
fn damaged_line_is_kept() {
    let w = World::new();
    end(&w, OperationKind::Sync, OperationOutcome::Succeeded);
    let path = w.paths().var("history.jsonl");
    std::fs::write(&path, format!("{{\"id\": \"半分だけ\n{}", std::fs::read_to_string(&path).unwrap())).unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Failed);
    let h = w.journal().history().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    println!("実際: 記録={} 件、読めない行={} 件", h.records.len(), h.damaged.len());
    assert!((h.records.len(), h.damaged.len()) == (2, 1) && text.contains("半分だけ"));
}

#[test]
fn unreadable_notices_are_never_erased() {
    let w = World::new();
    let path = w.paths().var("notifications.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ broken").unwrap();
    let j = w.journal();
    let run = j.begin("test", OperationKind::Sync, "", "").unwrap();
    assert!(j.finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
    // ファイルを直した後に渡し直すと、履歴も通知も 1 件になる。
    std::fs::remove_file(&path).unwrap();
    j.finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).unwrap();
    println!("実際: 直した後の履歴={} 件、通知={} 件", j.history().unwrap().records.len(), j.notifications().unwrap().len());
    assert_eq!((j.history().unwrap().records.len(), j.notifications().unwrap().len()), (1, 1));
}

/// 成功を履歴に残せなかった sync を、後から失敗として記録しない（INV-0308）。
#[test]
fn success_that_could_not_be_saved_stays_a_success() {
    let w = crate::sync::synced(4);
    let path = w.paths().var("history.jsonl");
    let kept = std::fs::read(&path).unwrap();
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    assert!(w.sync().is_success());
    std::fs::write(&path, kept).unwrap();
    w.start_service();
    let r = w.outcomes(OperationKind::Sync);
    println!("実際: 記録={r:?}");
    assert_eq!(r, [OperationOutcome::Succeeded, OperationOutcome::Succeeded]);
}

/// Webhook の設定を読めないときに、送ったことにしない。
#[test]
fn unreadable_webhook_is_not_called_sent() {
    let w = World::new();
    std::fs::create_dir_all(w.paths().etc("")).unwrap();
    std::fs::write(w.paths().etc("discord-webhook"), [0xff, 0xfe]).unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Failed);
    for _ in 0..200 {
        w.journal().deliver_due().unwrap();
        w.advance(5);
    }
    let n = w.journal().notifications().unwrap().remove(0);
    println!("実際: 状態={:?}、ログ={:?}", n.state, logged(&w, "Discord"));
    assert!(n.state == NotificationState::Undelivered && logged(&w, "Discord").len() == 1);
}

/// 理由が長くても、Discord の本文に「次にすること」を残す。
#[test]
fn ac_0012_05_long_reason_keeps_the_next_step() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    let run = w.journal().begin("test", OperationKind::Sync, "", "").unwrap();
    w.journal().finish("test", &run, OperationOutcome::Failed, Ending::because("長".repeat(5000)).next("次の操作")).unwrap();
    let text = kuramori::journal::domain::notification::Notification::message(&w.journal().history().unwrap().records[0]);
    println!("実際: 文字数={}、終わり={}", text.chars().count(), text.lines().last().unwrap());
    assert!(text.chars().count() <= 1800 && text.ends_with("次にすること：次の操作"));
}

/// 1 日 1 回の確認に失敗したら、その日のうちにやり直す。
#[test]
fn ac_0012_13_daily_check_is_repeated_after_failure() {
    let w = World::new();
    end(&w, OperationKind::Sync, OperationOutcome::Succeeded);
    w.advance(72 * 3600 + 60);
    let path = w.paths().var("history.jsonl");
    let kept = std::fs::read(&path).unwrap();
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    let mut ticker = kuramori::entry::startup::Ticker::default();
    assert!(!ticker.tick(&w.env()).is_empty());
    std::fs::write(&path, kept).unwrap();
    w.advance(300);
    for _ in 0..3 {
        ticker.tick(&w.env());
    }
    let n = w.journal().notifications().unwrap().len();
    println!("実際: 通知={n} 件、ログ={:?}", logged(&w, "72 時間"));
    assert_eq!((n, logged(&w, "72 時間").len()), (1, 1));
}
