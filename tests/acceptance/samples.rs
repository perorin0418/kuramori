//! 画面の見本。代役の環境で、いろいろな状態の画面を本物の HTTP で開けるようにする。
//! 動かし方：KURAMORI_SAMPLES=<秒数> cargo test --test acceptance serves_samples -- --ignored --nocapture

use crate::restore::incomplete;
use crate::steps::{body, slot};
use crate::world::{GB, TB, World};
use kuramori::entry::server::answer;
use kuramori::entry::web::Site;
use kuramori::foundation::infrastructure::store;
use kuramori::protection::domain::protection_setup::{ProtectionSetup, SetupState, TrialItem, TrialResult};
use kuramori::provisioning::domain::disk_initialization::Purpose;
use serde_json::json;
use crate::share::{PASSWORD, set_password, sharing};
use std::fs;
use std::sync::Arc;

const FIRST_PORT: u16 = 18470;

fn disks() -> World {
    let w = World::new();
    let all = [
        ("sda", "WDC WD40EZAX-00C8UB0", "WD-WX22D8301K4N", 4 * TB),
        ("sdb", "ST4000DM004-2CV104", "ZFN1QK7X", 4 * TB),
        ("sdc", "TOSHIBA DT01ACA300", "Z8K3R0XGS", 3 * TB),
        ("sdd", "WDC WD20EZBX-00AYRA0", "WD-WXK2A41L9V7E", 2 * TB),
        ("sde", "ST2000DM008-2FR102", "WFL5P0RC", 2 * TB),
    ];
    for (i, (name, model, serial, size)) in all.into_iter().enumerate() {
        w.plug(name, model, serial, size, &format!("2-1.{}", i + 1));
    }
    w
}

fn built() -> World {
    let w = disks();
    w.pooled();
    w.build().configure().unwrap();
    for i in 0..160 {
        let folder = ["写真/2025 夏の旅行", "写真/2026 運動会", "動画/ホームビデオ", "動画/録画"][i / 4 % 4];
        let file = w.paths().disk(["d1", "d2", "d3", "d4"][i % 4]).join(folder).join(format!("{}_{i:04}.{}", if i / 4 % 4 < 2 { "IMG" } else { "MOV" }, if i / 4 % 4 < 2 { "jpg" } else { "mp4" }));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body(i)).unwrap();
    }
    w.with(|s| {
        for (slot, used) in [("d1", 2_310 * GB), ("d2", 1_640 * GB), ("d3", 980 * GB), ("d4", 1_120 * GB), ("parity1", 2_320 * GB)] {
            s.used.insert(slot.into(), used);
        }
    });
    assert!(w.sync().is_success());
    w
}

fn enabled() -> World {
    let w = built();
    store::save(&w.paths().var("trial.json"), &ProtectionSetup { state: SetupState::Enabled, ..Default::default() }).unwrap();
    w.enable_timers();
    w.runner().scrub(false);
    w.advance(6 * 3600);
    w
}

fn remove(w: &World, folder: &str) {
    for d in ["d1", "d2", "d3", "d4"] {
        let _ = fs::remove_dir_all(w.paths().disk(d).join(folder));
    }
    w.sync_pool();
}

fn missing() -> World {
    let w = enabled();
    w.unplug(&w.name_of("d2"));
    w.tick();
    w
}

fn replacing() -> World {
    let w = missing();
    w.replacement().begin(slot("d2")).unwrap();
    w.tick();
    w.plug("sdf", "WDC WD40EZAX-22C8UB0", "WD-WX52DB1H7R0P", 4 * TB, "2-3.1");
    w.plug("sdg", "Hitachi HTS545050A7E380", "TE85313Q2PX0", 500 * GB, "2-3.2");
    w.survey();
    w
}

/// 接続し直した後に調べ、d3 のコピーが無く、履歴の一部が壊れている。
fn moved() -> World {
    let w = enabled();
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.port = d.port.replace("2-1.", "2-2.")));
    w.reboot();
    w.start_service();
    fs::remove_file(w.paths().disk("d3").join(".kuramori-register.json")).unwrap();
    w.survey();
    let history = w.paths().var("history.jsonl");
    fs::write(&history, format!("{{ 途中まで\n{}", fs::read_to_string(&history).unwrap())).unwrap();
    w
}

fn samples() -> Vec<(&'static str, World)> {
    let safe = enabled();
    let fresh = disks();
    fresh.with(|s| {
        s.installed.remove("mergerfs");
        s.installed.remove("snapraid");
    });
    fresh.with(|s| {
        s.own_releases = json!([{"tag_name": "v0.0.2", "prerelease": false, "draft": false, "published_at": "2026-12-28T00:00:00Z", "assets": [
            {"name": "mergerfs-2.42.0-1.fc45.aarch64.rpm", "digest": "sha256:00", "browser_download_url": "https://github.com/perorin0418/kuramori/releases/download/v0.0.2/mergerfs-2.42.0-1.fc45.aarch64.rpm"}
        ]}]);
    });
    let unlisted = disks();
    unlisted.with(|s| {
        s.installed.remove("mergerfs");
        s.installed.remove("snapraid");
    });
    let assign = disks();
    assign.fill("sdb", &[("昔の写真/a.jpg", "x"), ("書類/b.txt", "y")]);
    assign.fill("sdd", &[("バックアップ/c.txt", "z")]);
    assign.edit("sdd", |d| d.unknown_part = true);
    assign.survey();
    let initialize = disks();
    initialize.fill("sdb", &[("昔の写真/a.jpg", "x"), ("書類/b.txt", "y")]);
    let survey = initialize.survey();
    initialize.build().assign(&survey.propose().unwrap().0).unwrap();
    let plan = initialize.build().current().unwrap().unwrap().assigned;
    let name = |w: &World, s: &str| w.state().disks.iter().find(|d| d.port == plan[&slot(s)].port).unwrap().name.clone();
    let first = name(&initialize, "d1");
    initialize.init().request(slot("d1"), &initialize.key(&first), Purpose::Build).unwrap();
    let i = initialize.init().current().unwrap().unwrap();
    if i.needs_acknowledgement() {
        initialize.init().acknowledge(&i.id).unwrap();
    }
    let pool = disks();
    pool.initialized();
    let untested = built();
    let reboot = built();
    let passed = TrialItem::ALL[..5].iter().map(|item| TrialResult { item: *item, passed: true, reason: String::new() }).collect();
    store::save(&reboot.paths().var("trial.json"), &ProtectionSetup { state: SetupState::AwaitingReboot, results: passed, ..Default::default() }).unwrap();
    let skipped = enabled();
    remove(&skipped, "写真");
    remove(&skipped, "動画/録画");
    skipped.sync();
    let choose = enabled();
    remove(&choose, "写真/2026 運動会");
    choose.restore().search().unwrap();
    let confirm = replacing();
    confirm.replacement().choose(&confirm.key("sdf")).unwrap();
    let sign = enabled();
    let d3 = sign.name_of("d3");
    sign.edit(&d3, |d| d.smart.reallocated = 8);
    sign.health().check().unwrap();
    // 共有：始める前（ソフトの導入）・パスワードの入力・確認コード・使っている状態。
    let share_new = built();
    let share_password = built();
    share_password.samba();
    let share_code = built();
    share_code.samba();
    sharing(&share_code).request_password(PASSWORD).unwrap();
    let share = enabled();
    share.samba();
    set_password(&share, PASSWORD).unwrap();
    vec![
        ("safe", safe),
        ("fresh", fresh),
        ("assign", assign),
        ("initialize", initialize),
        ("pool", pool),
        ("untested", untested),
        ("reboot", reboot),
        ("skipped", skipped),
        ("choose", choose),
        ("missing", missing()),
        ("replacing", replacing()),
        ("confirm", confirm),
        ("sign", sign),
        ("incomplete", incomplete()),
        ("moved", moved()),
        ("unlisted", unlisted),
        ("share-new", share_new),
        ("share-password", share_password),
        ("share-code", share_code),
        ("share", share),
    ]
}

#[test]
#[ignore = "画面を人が見るときだけ動かす"]
fn serves_samples() {
    let seconds = std::env::var("KURAMORI_SAMPLES").ok().and_then(|s| s.parse().ok()).unwrap_or(600);
    for (i, (name, world)) in samples().into_iter().enumerate() {
        let port = FIRST_PORT + i as u16;
        let server = tiny_http::Server::http(("127.0.0.1", port)).unwrap();
        println!("見本 {name} http://localhost:{port}/");
        std::thread::spawn(move || {
            let site = Arc::new(Site::new(world.env()));
            for request in server.incoming_requests() {
                answer(&site, request);
            }
            drop(world);
        });
    }
    println!("見本の準備ができました");
    std::thread::sleep(std::time::Duration::from_secs(seconds));
}
