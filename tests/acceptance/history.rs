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
    println!("実際: 履歴={} 件、通知={} 件", j.history().records.len(), j.notifications().len());
    assert_eq!((j.history().records.len(), j.notifications().len()), (1, 1));
}

#[test]
fn ac_0012_05_notifies_everywhere() {
    let w = World::new();
    w.journal().set_webhook(URL).unwrap();
    end(&w, OperationKind::Sync, OperationOutcome::Skipped);
    w.journal().deliver_due().unwrap();
    let body = w.state().log.iter().find(|c| c.program == "curl").unwrap().stdin.clone().unwrap();
    println!("実際: 送信={} 件、画面の通知={} 件、本文={}", sent(&w), w.journal().notifications().len(), body.replace(URL, "<URL>"));
    assert_eq!((sent(&w), w.journal().notifications().len()), (1, 1));
    for part in ["2026-12-27 12:00", "見送り", "理由の文", "次の操作"] {
        assert!(body.contains(part), "{part} が無い");
    }
}

#[test]
fn ac_0012_06_without_webhook() {
    let w = World::new();
    end(&w, OperationKind::Sync, OperationOutcome::Failed);
    w.journal().deliver_due().unwrap();
    println!("実際: 送信={} 件、画面の通知={} 件", sent(&w), w.journal().notifications().len());
    assert_eq!((sent(&w), w.journal().notifications().len()), (0, 1));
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
    let n = w.journal().notifications().remove(0);
    println!("実際: 送信={} 回、状態={:?}、履歴={} 件", sent(&w), n.state, w.journal().history().records.len());
    assert_eq!((sent(&w), n.state), (4, NotificationState::Undelivered));
    assert_eq!(w.journal().history().records.len(), 1);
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
    println!("実際: 権限={mode:o}、設定済み={}", w.journal().has_webhook());
    assert_eq!(mode, 0o600);
    assert!(w.journal().has_webhook());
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
    println!("実際: 超過={:?}、通知={} 件", w.journal().overdue_hours(), w.journal().notifications().len());
    assert_eq!((w.journal().overdue_hours(), w.journal().notifications().len()), (None, 0));
}

#[test]
fn ac_0012_15_never_synced() {
    let w = World::new();
    end(&w, OperationKind::Build, OperationOutcome::Succeeded);
    w.advance(72 * 3600 + 60);
    w.journal().daily().unwrap();
    println!("実際: 超過={:?} 時間、通知={} 件", w.journal().overdue_hours(), w.journal().notifications().len());
    assert_eq!((w.journal().overdue_hours(), w.journal().notifications().len()), (Some(72), 1));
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
    let left: Vec<String> = w.journal().history().records.into_iter().filter(|r| r.kind != Overdue).map(|r| r.id).collect();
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
