use crate::steps::text_of;
use crate::world::{World, fail};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::provisioning::application::software::Software;
use kuramori::provisioning::domain::software_setup::SoftwareStatus;
use serde_json::{Value, json};

fn software(w: &World) -> Software {
    Software::new(w.env())
}

fn release(version: &str, prerelease: bool, targets: &[&str]) -> Value {
    let assets: Vec<Value> = targets
        .iter()
        .map(|t| {
            let name = format!("mergerfs-{version}-1.{t}.rpm");
            json!({"name": name, "browser_download_url": format!("https://github.com/trapexit/mergerfs/releases/download/{version}/{name}")})
        })
        .collect();
    json!({"tag_name": version, "prerelease": prerelease, "draft": false, "assets": assets})
}

fn without_mergerfs(releases: Value) -> World {
    let w = World::new();
    w.with(|s| {
        s.installed.remove("mergerfs");
        s.releases = releases;
    });
    w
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
    software(&w).install(&["gdisk".into()]).unwrap();
    let dnf: Vec<String> = w.commands().into_iter().filter(|c| c.starts_with("dnf")).collect();
    println!("実際: dnf={dnf:?}");
    assert_eq!(dnf, ["dnf install --assumeyes gdisk"]);
}

#[test]
fn ac_0002_03_needs_consent() {
    let w = World::new();
    w.with(|s| s.installed.remove("snapraid"));
    let e = text_of(software(&w).install(&[]));
    println!("実際: 結果={e}、dnf の実行={} 回", w.ran("dnf"));
    assert!(e.contains("選ばれていません") && w.ran("dnf") == 0);
}

#[test]
fn ac_0002_04_dnf_failure_stops_build() {
    let w = World::with_disks();
    w.with(|s| s.installed.remove("snapraid"));
    let lines: Vec<String> = (1..=30).map(|i| format!("line{i:02}")).collect();
    w.on("dnf", 1, move |_| Some(fail(1, lines.join("\n"))));
    let e = text_of(software(&w).install(&["snapraid".into()]));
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
    software(&w).install(&["mergerfs".into()]).unwrap();
    let dnf = w.commands().into_iter().find(|c| c.starts_with("dnf")).unwrap();
    println!("実際: dnf={dnf}");
    assert!(dnf.ends_with("mergerfs-2.42.0-1.fc45.aarch64.rpm"));
}

#[test]
fn ac_0002_06_no_matching_rpm() {
    let w = without_mergerfs(json!([release("2.42.0", false, &["fc44.aarch64", "fc45.x86_64"])]));
    let e = text_of(software(&w).install(&["mergerfs".into()]));
    println!("実際: 結果={e}");
    assert!(e.contains("合う mergerfs") && e.contains("Build"));
    assert_eq!((w.ran("dnf"), w.ran("--output")), (0, 0));
}

#[test]
fn ac_0002_07_ignores_prerelease() {
    let w = without_mergerfs(json!([release("2.43.0", true, &["fc45.aarch64"])]));
    let e = text_of(software(&w).install(&["mergerfs".into()]));
    println!("実際: 結果={e}");
    assert!(e.contains("公式のリリースにありません") && w.ran("dnf") == 0);
}
