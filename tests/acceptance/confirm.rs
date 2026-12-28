use crate::steps::{slot, text_of};
use crate::world::World;
use kuramori::confirmation::domain::confirmed_operation::{ConfirmedOperation, GuardedOperation};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::provisioning::domain::disk_initialization::Purpose;

fn ask(w: &World, key: &str) -> String {
    w.confirmation()
        .request(ConfirmedOperation { operation: GuardedOperation::Restore, key: key.into(), display: format!("{key} の復元") })
        .unwrap()
}

/// d1 の初期化を依頼し、依頼の ID を返す。
fn ask_init(w: &World) -> String {
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build).unwrap().id
}

fn wrong(code: &str) -> String {
    if code == "00000000" { "11111111".into() } else { "00000000".into() }
}

#[test]
fn ac_0003_01_terminal_shows_code_and_target() {
    let w = World::with_disks();
    ask_init(&w);
    let shown = kuramori::confirmation::presentation::terminal::render(&w.confirmation(), 0).unwrap();
    println!("実際: 表示={}", shown.replace(&w.code(), "<コード>"));
    for part in [w.code().as_str(), "初期化", "WD-Blue", "WX14", "3.0 TB", "d1"] {
        assert!(shown.contains(part), "{part} が無い");
    }
}

#[test]
fn ac_0003_02_only_root() {
    let w = World::new();
    ask(&w, "A");
    let e = text_of(kuramori::confirmation::presentation::terminal::render(&w.confirmation(), 1000));
    println!("実際: 表示={e}");
    let status = kuramori::entry::command::run(&w.env(), &["code".to_string()], 1000);
    println!("実際: 終了コード={status}");
    assert!(e.contains("sudo") && !e.contains(&w.code()) && status != 0);
}

/// 使ったことを履歴に残せなくても、同じ確認コードを 2 回は使えない（INV-0501）。
#[test]
fn ac_0003_12_not_reused_when_the_record_fails() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    w.confirmation().confirm(&id, &code, true).unwrap();
    let path = w.paths().var("history.jsonl");
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    let first = text_of(w.confirmation().consume(&id, GuardedOperation::Restore, "A"));
    std::fs::remove_file(&path).unwrap();
    let second = text_of(w.confirmation().consume(&id, GuardedOperation::Restore, "A"));
    println!("実際: 1 回目={first}\n実際: 2 回目={second}");
    assert!(first.contains("読めません") && second.contains("済んでいません"));
    assert_eq!(w.outcomes(OperationKind::Confirmation), [OperationOutcome::Used]);
}

#[test]
fn ac_0003_11_fifth_mistake_counts_when_the_record_fails() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    for _ in 0..4 {
        let _ = w.confirmation().confirm(&id, &wrong(&code), true);
    }
    let path = w.paths().var("history.jsonl");
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    let _ = w.confirmation().confirm(&id, &wrong(&code), true);
    std::fs::remove_file(&path).unwrap();
    let e = text_of(w.confirmation().confirm(&id, &code, true));
    println!("実際: 6 回目の正しいコード={e}");
    assert!(e.contains("もう使えません"));
}

#[test]
fn ac_0003_04_nothing_waiting() {
    let w = World::new();
    let shown = kuramori::confirmation::presentation::terminal::render(&w.confirmation(), 0).unwrap();
    println!("実際: 表示={shown}");
    assert!(shown.contains("待っている依頼はありません"));
}

#[test]
fn ac_0003_07_within_ten_minutes() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    w.advance(599);
    let r = w.confirmation().confirm(&id, &code, true);
    println!("実際: 結果={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0003_08_expires_at_ten_minutes() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    w.advance(600);
    let e = text_of(w.confirmation().confirm(&id, &code, true));
    println!("実際: 結果={e}");
    assert!(e.contains("依頼からやり直して"));
}

#[test]
fn ac_0003_09_restart_keeps_expiry() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    w.advance(300);
    w.reboot();
    w.confirmation().recover().unwrap();
    assert_eq!(w.confirmation().waiting().unwrap().unwrap().expires_at, w.state().now.plus_seconds(300));
    w.advance(299);
    let r = w.confirmation().confirm(&id, &code, true);
    println!("実際: 結果={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0003_10_four_mistakes() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    for _ in 0..4 {
        assert!(w.confirmation().confirm(&id, &wrong(&code), true).is_err());
    }
    let r = w.confirmation().confirm(&id, &code, true);
    println!("実際: 結果={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0003_11_five_mistakes() {
    let w = World::with_disks();
    let (id, code) = (ask_init(&w), w.code());
    for _ in 0..3 {
        assert!(w.init().confirm(&id, &wrong(&code), "WX14").is_err());
    }
    for _ in 0..2 {
        assert!(w.init().confirm(&id, &code, "WX11").is_err());
    }
    let e = text_of(w.init().confirm(&id, &code, "WX14"));
    println!("実際: 結果={e}");
    assert!(e.contains("もう使えません"));
    assert_eq!(w.disk("sdd").writes, 0);
}

#[test]
fn ac_0003_12_used_once() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    w.confirmation().confirm(&id, &code, true).unwrap();
    w.confirmation().consume(&id, GuardedOperation::Restore, "A").unwrap();
    let e = text_of(w.confirmation().consume(&id, GuardedOperation::Restore, "A"));
    println!("実際: 結果={e}");
    assert!(e.contains("済んでいません"));
}

#[test]
fn ac_0003_13_other_target() {
    let w = World::with_disks();
    let id = ask_init(&w);
    w.init().confirm(&id, &w.code(), "WX14").unwrap();
    // 確認の後で、保存された依頼の割り当て名だけを d2 に変える。
    let path = w.paths().var("initialization.json");
    let changed = std::fs::read_to_string(&path).unwrap().replace("\"slot\": \"d1\"", "\"slot\": \"d2\"");
    std::fs::write(&path, changed).unwrap();
    let e = text_of(w.init().run(&id));
    println!("実際: 結果={e}");
    assert!(e.contains("確認した操作と、実行しようとした操作が違います"));
    assert!(w.state().disks.iter().all(|d| d.writes == 0));
}

#[test]
fn ac_0003_14_one_request_at_a_time() {
    let w = World::new();
    ask(&w, "A");
    let e = text_of(w.confirmation().request(ConfirmedOperation { operation: GuardedOperation::RaiseLimit, key: "B".into(), display: "B".into() }));
    println!("実際: 結果={e}");
    assert!(e.contains("復元") && e.contains("A の復元"));
}

#[test]
fn ac_0003_15_cancel_then_new() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    w.confirmation().cancel(&id, "取り消し").unwrap();
    let new = ask(&w, "B");
    let e = text_of(w.confirmation().confirm(&id, &code, true));
    println!("実際: 前のコード={e}、新しい依頼={}", w.confirmation().is_waiting(&new).unwrap());
    assert!(e.contains("もう使えません"));
    assert!(w.confirmation().is_waiting(&new).unwrap());
}

#[test]
fn ac_0012_21_cancelled_record_has_no_code() {
    let w = World::new();
    let (id, code) = (ask(&w, "A"), w.code());
    for _ in 0..5 {
        let _ = w.confirmation().confirm(&id, &wrong(&code), true);
    }
    let records = w.records(OperationKind::Confirmation);
    println!("実際: 件数={}、終わり方={:?}、理由={}", records.len(), records[0].outcome, records[0].reason);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, OperationOutcome::Cancelled);
    assert!(!serde_json::to_string(&records).unwrap().contains(&code));
}
