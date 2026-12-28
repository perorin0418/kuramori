use crate::steps::text_of;
use crate::world::{World, fail};
use kuramori::foundation::infrastructure::system::SystemExec;
use kuramori::foundation::domain::problem::Outcome;
use kuramori::foundation::infrastructure::store::Lock;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::provisioning::application::software::Software;
use kuramori::provisioning::domain::software_setup::{MergerfsRpm, SoftwareStatus};
use serde_json::{Value, json};

use kuramori::provisioning::infrastructure::packages;
use sha2::{Digest, Sha256};

const OFFICIAL: &str = "trapexit/mergerfs";
const OWN: &str = "perorin0418/kuramori";
const FC45: &str = "mergerfs-2.42.0-1.fc45.aarch64.rpm";

fn software(w: &World) -> Software {
    Software::new(w.env())
}

/// 代役の curl が保存する内容（rpm）のハッシュ値。
fn digest() -> String {
    format!("sha256:{}", Sha256::digest(b"rpm").iter().map(|b| format!("{b:02x}")).collect::<String>())
}

fn release_of(repo: &str, tag: &str, prerelease: bool, names: &[&str]) -> Value {
    let assets: Vec<Value> = names
        .iter()
        .map(|n| json!({"name": n, "digest": digest(), "browser_download_url": format!("https://github.com/{repo}/releases/download/{tag}/{n}")}))
        .collect();
    json!({"tag_name": tag, "prerelease": prerelease, "draft": false, "published_at": "2026-12-01T00:00:00Z", "assets": assets})
}

fn release(version: &str, prerelease: bool, targets: &[&str]) -> Value {
    let names: Vec<String> = targets.iter().map(|t| format!("mergerfs-{version}-1.{t}.rpm")).collect();
    release_of(OFFICIAL, version, prerelease, &names.iter().map(String::as_str).collect::<Vec<_>>())
}

fn without_mergerfs(releases: Value) -> World {
    let w = World::new();
    w.with(|s| {
        s.installed.remove("mergerfs");
        s.releases = releases;
    });
    w
}

/// 公式には fc44 用までしか無く、このアプリのリリースに fc45 用がある。
fn only_own() -> World {
    let w = without_mergerfs(json!([release("2.42.0", false, &["fc44.aarch64"])]));
    w.with(|s| s.own_releases = json!([release_of(OWN, "v0.0.2", false, &[FC45])]));
    w
}

/// 画面のために調べている処理が終わるまで待つ。
pub fn settle(w: &World) {
    drop(Lock::wait(&w.paths().run("mergerfs-rpm.lock")).unwrap());
}

/// 調べ終わった後に、画面に示されるもの。
fn offer(w: &World) -> Outcome<MergerfsRpm> {
    let _ = software(w).offer();
    settle(w);
    software(w).offer().unwrap()
}

/// 画面に示された RPM を了承して、入れる。
fn agree(w: &World, names: &[&str]) -> Result<(), String> {
    let shown = offer(w).map(|o| o.key()).unwrap_or_default();
    install(w, names, &shown)
}

fn install(w: &World, names: &[&str], shown: &str) -> Result<(), String> {
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    software(w).install(&names, shown).map_err(|p| format!("{}\n{}", p.cause, p.next))
}

fn dnf(w: &World) -> Vec<String> {
    w.commands().into_iter().filter(|c| c.starts_with("dnf")).collect()
}

/// 取得した RPM の URL。
fn fetched(w: &World) -> Vec<String> {
    w.commands().into_iter().filter(|c| c.contains("--output")).filter_map(|c| c.split(' ').find(|p| p.starts_with("https://")).map(String::from)).collect()
}

fn unreadable(w: &World, repo: &str) {
    w.on(&format!("/repos/{repo}/"), 99, |_| Some(fail(22, "curl: (22) The requested URL returned error: 403")));
}

#[test]
fn ac_0002_01_shows_missing_and_old() {
    let w = World::new();
    w.with(|s| {
        s.installed.remove("snapraid");
        s.installed.insert("mergerfs".into(), "2.40.2".into());
    });
    let setup = software(&w).check().unwrap();
    println!("実際: {:?}", setup.items);
    let status = |n: &str| setup.items.iter().find(|i| i.name == n).unwrap().status.clone();
    assert_eq!((status("snapraid"), status("mergerfs"), status("gdisk")), (SoftwareStatus::Missing, SoftwareStatus::TooOld, SoftwareStatus::Installed));
}

#[test]
fn ac_0002_02_installs_only_agreed() {
    let w = World::new();
    w.with(|s| {
        s.installed.remove("snapraid");
        s.installed.remove("gdisk");
    });
    install(&w, &["gdisk"], "").unwrap();
    let dnf: Vec<String> = w.commands().into_iter().filter(|c| c.starts_with("dnf")).collect();
    println!("実際: dnf={dnf:?}");
    assert_eq!(dnf, ["dnf install --assumeyes gdisk"]);
}

#[test]
fn ac_0002_03_needs_consent() {
    let w = World::new();
    w.with(|s| s.installed.remove("snapraid"));
    let e = install(&w, &[], "").unwrap_err();
    println!("実際: 結果={e}、dnf の実行={} 回", w.ran("dnf"));
    assert!(e.contains("選ばれていません") && w.ran("dnf") == 0);
}

#[test]
fn ac_0002_04_dnf_failure_stops_build() {
    let w = World::with_disks();
    w.with(|s| s.installed.remove("snapraid"));
    let lines: Vec<String> = (1..=30).map(|i| format!("line{i:02}")).collect();
    w.on("dnf", 1, move |_| Some(fail(1, lines.join("\n"))));
    let e = install(&w, &["snapraid"], "").unwrap_err();
    println!("実際: 結果={e}");
    assert!(e.contains("line11") && e.contains("line30") && !e.contains("line10"));
    let next = text_of(w.build().assign(&w.survey().propose().unwrap().0));
    println!("実際: 次の段階={next}");
    assert!(next.contains("必要なソフトが足りません"));
    assert_eq!(w.outcomes(OperationKind::Software), [OperationOutcome::Failed]);
}

#[test]
fn ac_0002_05_picks_matching_rpm() {
    let targets = ["fc45.aarch64", "fc45.x86_64", "fc44.aarch64"];
    let w = without_mergerfs(json!([release("2.41.0", false, &targets), release("2.42.0", false, &targets)]));
    agree(&w, &["mergerfs"]).unwrap();
    let dnf = w.commands().into_iter().find(|c| c.starts_with("dnf")).unwrap();
    println!("実際: dnf={dnf}");
    assert!(dnf.ends_with("mergerfs-2.42.0-1.fc45.aarch64.rpm"));
}

#[test]
fn ac_0002_06_no_matching_rpm() {
    let w = without_mergerfs(json!([release("2.42.0", false, &["fc44.aarch64", "fc45.x86_64"])]));
    w.with(|s| s.own_releases = json!([release_of(OWN, "v0.0.1", false, &["kuramori-0.0.1-1.aarch64.rpm"])]));
    let e = agree(&w, &["mergerfs"]).unwrap_err();
    println!("実際: 結果={e}");
    assert!(e.contains("公式のリリースにも、kuramori のリリースにもありません"));
    assert!(e.contains("kuramori の新しいリリース") && e.contains("Build"));
    assert_eq!((dnf(&w).len(), fetched(&w).len()), (0, 0));
}

#[test]
fn ac_0002_07_ignores_prerelease() {
    let w = without_mergerfs(json!([release("2.43.0", true, &["fc45.aarch64"])]));
    w.with(|s| s.own_releases = json!([release_of(OWN, "v0.0.2", true, &[FC45])]));
    let e = agree(&w, &["mergerfs"]).unwrap_err();
    println!("実際: 結果={e}");
    assert!(e.contains("kuramori のリリースにもありません") && dnf(&w).is_empty());
}

#[test]
fn ac_0002_10_takes_own_release() {
    let w = only_own();
    agree(&w, &["mergerfs"]).unwrap();
    println!("実際: 取得={:?}、dnf={:?}", fetched(&w), dnf(&w));
    assert_eq!(fetched(&w), [format!("https://github.com/{OWN}/releases/download/v0.0.2/{FC45}")]);
    assert!(dnf(&w)[0].ends_with(FC45));
}

#[test]
fn ac_0002_11_prefers_official() {
    let w = without_mergerfs(json!([release("2.41.0", false, &["fc45.aarch64"])]));
    w.with(|s| s.own_releases = json!([release_of(OWN, "v0.0.2", false, &[FC45])]));
    agree(&w, &["mergerfs"]).unwrap();
    println!("実際: 取得={:?}", fetched(&w));
    assert_eq!(fetched(&w), [format!("https://github.com/{OFFICIAL}/releases/download/2.41.0/mergerfs-2.41.0-1.fc45.aarch64.rpm")]);
}

#[test]
fn ac_0002_12_needs_matching_digest() {
    for own in [false, true] {
        for given in [json!(format!("sha256:{}", "0".repeat(64))), Value::Null] {
            let w = if own { only_own() } else { without_mergerfs(json!([release("2.42.0", false, &["fc45.aarch64"])])) };
            w.with(|s| {
                let list = if own { &mut s.own_releases } else { &mut s.releases };
                list[0]["assets"][0]["digest"] = given.clone();
            });
            let e = agree(&w, &["mergerfs"]).unwrap_err();
            println!("実際: このアプリ={own}、示された値={given}、結果={e}");
            assert!(e.contains("ハッシュ値") && e.contains("もう一度"));
            assert!(dnf(&w).is_empty());
        }
    }
}

#[test]
fn ac_0002_13_official_unreadable() {
    // 通信の失敗と、JSON でない応答と、JSON だが一覧でない応答。
    for answer in [None, Some("<html>"), Some(r#"{"message": "API rate limit exceeded"}"#)] {
        let w = only_own();
        w.on(&format!("/repos/{OFFICIAL}/"), 99, move |_| Some(answer.map_or_else(|| fail(22, "curl: (22)"), crate::world::ok)));
        let e = agree(&w, &["mergerfs"]).unwrap_err();
        println!("実際: 応答={answer:?}、結果={e}");
        assert!(e.contains("公式の mergerfs のリリースの一覧を読めません") && !e.contains("リリースにもありません"));
        assert_eq!((dnf(&w).len(), fetched(&w).len(), w.ran(&format!("/repos/{OWN}/"))), (0, 0, 0));
    }
}

#[test]
fn ac_0002_14_own_unreadable() {
    for answer in [None, Some(r#"{"message": "API rate limit exceeded"}"#)] {
        let w = only_own();
        w.on(&format!("/repos/{OWN}/"), 99, move |_| Some(answer.map_or_else(|| fail(22, "curl: (22)"), crate::world::ok)));
        let e = agree(&w, &["mergerfs"]).unwrap_err();
        println!("実際: 応答={answer:?}、結果={e}");
        assert!(e.contains("kuramori のリリースの一覧を読めません") && !e.contains("リリースにもありません"));
        assert_eq!((dnf(&w).len(), fetched(&w).len()), (0, 0));
    }
}

#[test]
fn ac_0002_15_skips_other_files() {
    let w = only_own();
    let names = ["kuramori-0.0.2-1.fc45.aarch64.rpm", "mergerfs-2.42.0-1.fc45.src.rpm", "mergerfs-debuginfo-2.42.0-1.fc45.aarch64.rpm", FC45, "SHA256SUMS"];
    w.with(|s| s.own_releases = json!([release_of(OWN, "v0.0.2", false, &names)]));
    let found = offer(&w).unwrap();
    println!("実際: 選んだ RPM={}", found.asset.name);
    assert_eq!(found.asset.name, FC45);
}

#[test]
fn ac_0002_17_source_changed() {
    let w = without_mergerfs(json!([release("2.42.0", false, &["fc45.aarch64"])]));
    let shown = offer(&w).unwrap().key();
    w.with(|s| {
        s.releases = json!([release("2.42.0", false, &["fc44.aarch64"])]);
        s.own_releases = json!([release_of(OWN, "v0.0.2", false, &[FC45])]);
    });
    let e = install(&w, &["mergerfs"], &shown).unwrap_err();
    println!("実際: 結果={e}、取得={:?}", fetched(&w));
    assert!(e.contains("変わりました") && dnf(&w).is_empty() && fetched(&w).is_empty());
    // 使い回していた結果も新しくなり、了承し直すと入る。
    let next = offer(&w).unwrap();
    println!("実際: 示し直した取得元={:?}", next.source);
    assert_ne!(next.key(), shown);
    install(&w, &["mergerfs"], &next.key()).unwrap();
    assert_eq!(dnf(&w).len(), 1);
}

#[test]
fn ac_0002_19_rpm_changed() {
    let newer = json!([release("2.43.0", false, &["fc45.aarch64"]), release("2.42.0", false, &["fc45.aarch64"])]);
    let mut rebuilt = json!([release("2.42.0", false, &["fc45.aarch64"])]);
    rebuilt[0]["assets"][0]["digest"] = json!(format!("sha256:{}", "1".repeat(64)));
    for later in [newer, rebuilt] {
        let w = without_mergerfs(json!([release("2.42.0", false, &["fc45.aarch64"])]));
        let shown = offer(&w).unwrap().key();
        w.with(|s| s.releases = later);
        let e = install(&w, &["mergerfs"], &shown).unwrap_err();
        let next = offer(&w).unwrap().key();
        println!("実際: 結果={e}、示し直した RPM={next}");
        assert!(e.contains("変わりました") && dnf(&w).is_empty() && fetched(&w).is_empty());
        assert_ne!(next, shown);
    }
}

#[test]
fn ac_0002_20_stops_together() {
    let w = only_own();
    w.with(|s| s.installed.remove("snapraid"));
    let shown = offer(&w).unwrap().key();
    unreadable(&w, OFFICIAL);
    let e = install(&w, &["snapraid", "mergerfs"], &shown).unwrap_err();
    println!("実際: 結果={e}、dnf={:?}", dnf(&w));
    assert!(e.contains("公式の mergerfs のリリースの一覧を読めません") && dnf(&w).is_empty());
}

#[test]
fn ac_0002_21_skips_old_official() {
    let w = only_own();
    w.with(|s| s.releases = json!([release("2.40.2", false, &["fc45.aarch64"])]));
    let found = offer(&w).unwrap();
    println!("実際: 取得元={:?}、RPM={}", found.source, found.asset.name);
    assert!(found.asset.url.contains(OWN) && found.asset.name == FC45);
}

#[test]
fn ac_0002_22_takes_newest_release() {
    for turned in [false, true] {
        let w = only_own();
        let mut list = vec![release_of(OWN, "v0.0.3", false, &[FC45]), release_of(OWN, "v0.0.2", false, &[FC45])];
        list[0]["published_at"] = json!("2027-01-10T00:00:00Z");
        if turned {
            list.reverse();
        }
        w.with(|s| s.own_releases = json!(list));
        let found = offer(&w).unwrap();
        println!("実際: 取得元={}", found.asset.url);
        assert!(found.asset.url.contains("/v0.0.3/"));
    }
}

/// 画面は 5 秒ごとに読み直されるので、GitHub の上限（1 時間に 60 回）を超えないようにする。
#[test]
fn offers_do_not_exceed_github_limit() {
    for broken in [false, true] {
        let w = only_own();
        if broken {
            unreadable(&w, OWN);
        }
        for _ in 0..720 {
            let _ = offer(&w);
            w.advance(5);
        }
        println!("実際: 読めない={broken}、1 時間に読んだ回数={}", w.ran("api.github.com"));
        assert!(w.ran("api.github.com") <= 30);
    }
}

/// ENV-0001-MERGERFS-RPM：本物の GitHub を読む。通信するので、ふだんの試験では動かさない。
#[test]
#[ignore = "本物の GitHub を読む"]
fn env_0001_mergerfs_rpm_exists() {
    let w = World::new();
    let env = kuramori::foundation::infrastructure::env::Env { exec: std::sync::Arc::new(SystemExec), ..w.env() };
    let found = packages::find_mergerfs(&env, "45", "aarch64").unwrap();
    println!("実際: 取得元={:?}、RPM={}", found.source, found.asset.url);
    let path = packages::download(&env, &found).unwrap();
    let head = std::fs::read(&path).unwrap()[..4].to_vec();
    println!("実際: 先頭の 4 バイト={head:02x?}");
    assert_eq!(head, [0xed, 0xab, 0xee, 0xdb]);
}
