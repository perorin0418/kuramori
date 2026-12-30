use crate::steps::{slot, text_of};
use crate::world::{GB, TB, World};
use kuramori::inventory::domain::disk_health::HealthStatus;
use kuramori::inventory::domain::disk_identity::{DiskCapacity, DiskSlot};
use kuramori::inventory::domain::disk_survey::Mark;
use kuramori::provisioning::domain::disk_initialization::{Purpose, describe_found};
use std::fs;

fn sizes(w: &World) -> Vec<(DiskSlot, u64)> {
    w.survey().propose().unwrap().0.into_iter().map(|(s, d)| (s, d.capacity.0)).collect()
}

#[test]
fn ac_0001_01_lists_disks_without_os_disk() {
    let w = World::with_disks();
    let s = w.survey();
    for d in &s.disks {
        println!("実際: HDD={}、健康状態={:?}", d.identity.describe(), d.health.status);
    }
    assert_eq!(s.disks.len(), 5);
    assert!(s.disks.iter().all(|d| d.identity.serial != "OS-SERIAL"));
    let real = w.state().disks.clone();
    for d in &s.disks {
        let r = real.iter().find(|r| r.serial == d.identity.serial).unwrap();
        assert_eq!((&d.identity.model, d.identity.capacity.0, &d.identity.port), (&r.model, r.size, &r.port));
        assert!(d.health.status == HealthStatus::Normal && d.health.smart_readable);
    }
    let d = &s.disks[0];
    assert_eq!((d.identity.model.as_str(), d.identity.serial.as_str(), d.identity.capacity.0, d.identity.port.as_str()), ("WD-Blue", "WX11", 2 * TB, "2-1.1"));
}

#[test]
fn ac_0001_02_survey_writes_nothing() {
    let w = World::with_disks();
    w.fill("sda", &[("photos/a.jpg", "a")]);
    let before = w.fingerprint("sda");
    w.survey();
    let options = w.state().mount_options.clone();
    println!("実際: 前のハッシュ値={before}、後のハッシュ値={}、マウントのオプション={options:?}", w.fingerprint("sda"));
    assert_eq!(before, w.fingerprint("sda"));
    assert!(options.iter().all(|o| o.contains("ro,norecovery")));
    assert_eq!(w.ran("umount"), 1);
    assert!(!w.is_mounted(&w.paths().run("survey").to_string_lossy()));
}

#[test]
fn ac_0001_03_os_disk_unknown() {
    let w = World::with_disks();
    w.edit("mmcblk0", |d| d.os = false);
    let s = w.survey();
    println!("実際: 理由={:?}、割り当て案={:?}", s.blocked, s.propose());
    assert!(s.disks.iter().all(|d| s.refusal(d).is_some()));
    assert!(s.propose().unwrap_err().contains("判定できない"));
}

#[test]
fn ac_0001_04_usb2_is_noted() {
    let w = World::with_disks();
    w.edit("sdb", |d| d.speed = 480);
    let s = w.survey();
    let slow: Vec<_> = s.disks.iter().filter(|d| d.is_slow()).map(|d| d.identity.serial.clone()).collect();
    println!("実際: 遅い接続の HDD={slow:?}");
    assert_eq!(slow, ["WX12"]);
}

#[test]
fn ac_0001_05_found_data() {
    let w = World::with_disks();
    w.fill("sda", &[("photos/a.jpg", "a"), ("movies/b.mp4", "b")]);
    let s = w.survey();
    let f = &s.disks[0].found;
    println!("実際: フォルダ={:?}、使用={}、データあり={}", f.folders, f.used_bytes, f.any);
    assert_eq!(f.folders, ["movies", "photos"]);
    assert_eq!((f.any, f.readable, f.used_bytes), (true, true, 2000));
}

#[test]
fn ac_0001_06_unreadable_data() {
    let w = World::with_disks();
    w.fill("sda", &[]);
    w.edit("sda", |d| d.unmountable = true);
    let s = w.survey();
    println!("実際: 中身={}", describe_found(&s.disks[0]));
    assert!(s.disks[0].found.any && !s.disks[0].found.readable);
    assert!(describe_found(&s.disks[0]).contains("中を読めません"));
}

/// 構築済みの 5 台を、対応表の無い Pi に、別の端子で接続する。
fn moved_to_new_pi() -> World {
    let w = World::built();
    w.reboot();
    fs::remove_dir_all(w.root().join("var/lib/kuramori")).unwrap();
    fs::remove_dir_all(w.root().join("var/lib/snapraid")).unwrap();
    fs::write(w.root().join("etc/fstab"), "").unwrap();
    fs::remove_file(w.root().join("etc/snapraid.conf")).unwrap();
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.port = d.port.replace("2-1.", "2-2.")));
    w.reboot();
    w
}

#[test]
fn ac_0001_07_old_nas() {
    let w = moved_to_new_pi();
    let s = w.survey();
    let steps = w.build().readopt_commands(&s);
    println!("実際: 印={:?}、手順={steps:?}", s.disks.iter().map(|d| &d.mark).collect::<Vec<_>>());
    assert_eq!(s.disks.iter().filter(|d| d.mark == Some(Mark::OldNas)).count(), 5);
    assert!(s.disks.iter().all(|d| s.refusal(d).is_some()));
    assert!(s.propose().is_err());
    assert!(steps.iter().any(|c| c.contains("register.json")));
}

/// 示された手順を最後まで行うと、前の割り当て名のまま、構築済みになる（合議から引き継いだ確認）。
#[test]
fn old_nas_steps_bring_back_the_settings() {
    let w = moved_to_new_pi();
    let old = w.survey();
    let before: Vec<String> = w.state().disks.iter().filter(|d| !d.os).map(|d| d.uuid.clone()).collect();
    w.shell(&w.build().readopt_commands(&old));
    let build = w.build().current().unwrap().unwrap();
    println!("実際: 構築の段階={:?}、所有者={}、プール={}", build.state, build.owner, w.pool_mode());
    assert!(build.is_configured());
    assert!(DiskSlot::INITIAL.iter().all(|s| w.is_mounted(&w.mount_point(&s.name()))));
    assert_eq!(w.pool_mode(), "rw");
    assert!(DiskSlot::INITIAL.iter().all(|s| before.contains(&w.uuid_of(&s.name()))));
}

#[test]
fn ac_0001_08_serial_clash() {
    let w = World::with_disks();
    w.edit("sdb", |d| d.serial = "WX11".into());
    let s = w.survey();
    let why: Vec<_> = s.disks.iter().filter_map(|d| s.refusal(d)).collect();
    println!("実際: 理由={why:?}");
    assert_eq!(why.len(), 2);
    assert!(why.iter().all(|t| t.contains("取り違え") && t.contains("1 台だけを接続")));
}

/// 同じシリアルの 5 台を、1 台ずつ接続して初期化してから、別の端子に全部接続する。
fn relinked() -> World {
    let w = World::with_disks();
    let names = ["sda", "sdb", "sdc", "sdd", "sde"];
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.serial = "SAME".into()));
    names.iter().for_each(|n| w.unplug(n));
    for (name, to) in [("sdb", "parity1"), ("sdd", "d1"), ("sda", "d2"), ("sde", "d3"), ("sdc", "d4")] {
        w.replug(name);
        w.initialize(to, name, Purpose::Build).unwrap();
        w.unplug(name);
    }
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.port = d.port.replace("2-1.", "2-2.")));
    names.iter().for_each(|n| w.replug(n));
    w
}

#[test]
fn ac_0001_09_relink_by_uuid() {
    let w = relinked();
    let before: Vec<String> = ["sda", "sdb", "sdc", "sdd", "sde"].iter().map(|n| w.fingerprint(n)).collect();
    let s = w.survey();
    let moved = w.inventory().moved_ports(&s);
    let after: Vec<String> = ["sda", "sdb", "sdc", "sdd", "sde"].iter().map(|n| w.fingerprint(n)).collect();
    println!("実際: 接続位置の変化={moved:?}");
    assert_eq!(moved.len(), 5);
    assert_eq!(s.disks.iter().filter(|d| matches!(d.mark, Some(Mark::InUse(_)))).count(), 5);
    assert_eq!(before, after);
}

#[test]
fn ac_0001_10_proposal_by_capacity() {
    let w = World::new();
    for (i, size) in [2 * TB, 4 * TB, TB, 3 * TB, 500 * GB].into_iter().enumerate() {
        w.plug(&format!("sd{}", (b'a' + i as u8) as char), "M", &format!("S{i}"), size, &format!("2-1.{}", i + 1));
    }
    let p = sizes(&w);
    println!("実際: 割り当て案={p:?}");
    assert_eq!(p, [(DiskSlot::D1, 3 * TB), (DiskSlot::D2, 2 * TB), (DiskSlot::D3, TB), (DiskSlot::D4, 500 * GB), (DiskSlot::PARITY1, 4 * TB)]);
}

#[test]
fn ac_0001_11_same_capacity() {
    let w = World::with_disks();
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.size = TB));
    let picks: Vec<String> = (0..2).map(|_| w.survey().propose().unwrap().0[&DiskSlot::PARITY1].serial.clone()).collect();
    println!("実際: parity1={picks:?}");
    assert_eq!(picks, ["WX11", "WX11"]);
}

#[test]
fn ac_0001_12_needs_five() {
    let w = World::with_disks();
    w.unplug("sde");
    let e = w.survey().propose().unwrap_err();
    println!("実際: 理由={e}");
    assert!(e.contains("5 台必要") && e.contains("4 台"));
}

#[test]
fn ac_0001_13_swap_equal() {
    let w = World::with_disks();
    w.edit("sdd", |d| d.size = 4 * TB);
    let mut p = w.survey().propose().unwrap().0;
    let (a, b) = (p[&DiskSlot::PARITY1].clone(), p[&DiskSlot::D1].clone());
    p.insert(DiskSlot::PARITY1, b);
    p.insert(DiskSlot::D1, a);
    let r = w.build().assign(&p);
    println!("実際: 結果={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0001_14_swap_smaller_parity() {
    let w = World::with_disks();
    w.edit("sdd", |d| d.size = 4 * TB - 1);
    let mut p = w.survey().propose().unwrap().0;
    let (a, b) = (p[&DiskSlot::PARITY1].clone(), p[&DiskSlot::D1].clone());
    p.insert(DiskSlot::PARITY1, b);
    p.insert(DiskSlot::D1, a);
    let e = text_of(w.build().assign(&p));
    println!("実際: 結果={e}");
    assert!(e.contains("容量が足りません"));
}

#[test]
fn ac_0001_15_register_again() {
    let w = World::built();
    let uuids: Vec<String> = DiskSlot::INITIAL.iter().map(|s| w.uuid_of(&s.name())).collect();
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.port = d.port.replace("2-1.", "2-2.")));
    w.reboot();
    let r = w.inventory().update_ports(&w.survey()).unwrap();
    let register = w.inventory().register().unwrap().unwrap();
    let copies: Vec<String> = ["d1", "d2", "d3", "d4"].iter().map(|d| fs::read_to_string(w.paths().disk(d).join(".kuramori-register.json")).unwrap()).collect();
    println!("実際: 接続位置={:?}、書けなかったコピー={:?}", register.disks.values().map(|d| &d.identity.port).collect::<Vec<_>>(), r.failed);
    assert!(register.disks.values().all(|d| d.identity.port.starts_with("2-2.")));
    assert_eq!(uuids, DiskSlot::INITIAL.iter().map(|s| w.uuid_of(&s.name())).collect::<Vec<_>>());
    let saved = fs::read_to_string(w.paths().var("register.json")).unwrap();
    assert!(copies.iter().all(|c| *c == saved));
}

#[test]
fn ac_0001_16_one_disk_one_slot() {
    let w = World::with_disks();
    let mut p = w.survey().propose().unwrap().0;
    p.insert(DiskSlot::D2, p[&DiskSlot::D1].clone());
    let e = text_of(w.build().assign(&p));
    println!("実際: 結果={e}");
    assert!(e.contains("2 つの割り当て名に使えません"));
}

#[test]
fn ac_0001_17_slot_is_fixed() {
    let w = World::built();
    let before = w.inventory().register().unwrap().unwrap();
    let e = text_of(w.build().assign(&[(slot("d2"), before.disks[&slot("d1")].identity.clone())].into()));
    println!("実際: 結果={e}");
    assert!(e.contains("構築は済んでいます"));
    assert_eq!(before, w.inventory().register().unwrap().unwrap());
}

#[test]
fn ac_0001_18_copy_fails() {
    let w = World::built();
    use std::os::unix::fs::PermissionsExt;
    let d3 = w.disk(&w.name_of("d3")).content;
    fs::set_permissions(&d3, fs::Permissions::from_mode(0o555)).unwrap();
    let r = w.inventory().update_ports(&w.survey()).unwrap();
    println!("実際: 書けなかったコピー={:?}", r.failed);
    assert_eq!(r.failed, [slot("d3")]);
}

#[test]
fn ac_0001_20_choose_slot_for_single_disk() {
    let w = World::with_disks();
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.serial = "SAME".into()));
    for n in ["sda", "sdc", "sdd", "sde"] {
        w.unplug(n);
    }
    w.initialize("parity1", "sdb", Purpose::Build).unwrap();
    w.unplug("sdb");
    w.replug("sda");
    let r = w.init().request(slot("d2"), &w.key("sda"), Purpose::Build);
    println!("実際: 依頼={}", text_of(r.clone()));
    assert!(r.is_ok());
    w.init().cancel(&r.unwrap().id).unwrap();
    w.unplug("sda");
    w.edit("sdc", |d| d.size = 4 * TB + 1);
    w.replug("sdc");
    let e = text_of(w.init().request(slot("d3"), &w.key("sdc"), Purpose::Build));
    println!("実際: 1 バイト大きい HDD={e}");
    assert!(e.contains("容量が足りません"));
}

#[test]
fn ac_0001_21_old_nas_partly() {
    let w = moved_to_new_pi();
    w.unplug("sda");
    w.plug("sdf", "NEW", "N1", 4 * TB, "2-3.1");
    for n in ["sdb", "sdc", "sdd", "sde"] {
        w.unplug(n);
    }
    w.initialize("d1", "sdf", Purpose::Build).unwrap();
    for n in ["sdb", "sdc", "sdd", "sde"] {
        w.replug(n);
    }
    let s = w.survey();
    let old = s.disks.iter().filter(|d| d.mark == Some(Mark::OldNas)).count();
    println!("実際: この NAS で使っていた HDD={old} 台");
    assert_eq!(old, 4);
    assert!(s.disks.iter().filter(|d| d.mark == Some(Mark::OldNas)).all(|d| s.refusal(d).is_some()));
}

#[test]
fn ac_0001_22_broken_register() {
    let w = World::built();
    fs::write(w.paths().var("register.json"), "{ broken").unwrap();
    fs::write(w.root().join("etc/fstab"), "").unwrap();
    w.reboot();
    let s = w.survey();
    let why = s.blocked.clone().unwrap();
    println!("実際: 理由={why}");
    assert!(why.contains("register.json") && why.contains(".kuramori-register.json"));
    assert!(s.propose().is_err() && s.disks.iter().all(|d| s.refusal(d).is_some()));
}

#[test]
fn ac_0001_23_capacity_format() {
    let shown = DiskCapacity(3_600_000_000_000).to_string();
    println!("実際: 表示={shown}");
    assert_eq!(shown, "3.6 TB");
}

/// 1 つでも種類の分からないパーティションがあれば、「読めた」とは示さない（INV-0103）。
#[test]
fn ac_0001_06_unknown_partition() {
    let w = World::with_disks();
    w.fill("sda", &[("photos/a.jpg", "a")]);
    w.edit("sda", |d| d.unknown_part = true);
    let s = w.survey();
    let text = describe_found(&s.disks[0]);
    println!("実際: 中身={text}、形式={:?}", s.disks[0].found.filesystems);
    assert!(!s.disks[0].found.readable && text.contains("photos") && text.contains("中を読めない部分"));
}

#[test]
fn ac_0001_06_unknown_size() {
    let w = World::with_disks();
    w.fill("sda", &[("photos/a.jpg", "a")]);
    w.on("--output=used", 1, |_| Some(crate::world::fail(1, "df: Input/output error")));
    let s = w.survey();
    println!("実際: 中身={}", describe_found(&s.disks[0]));
    assert!(s.disks[0].found.any && !s.disks[0].found.readable);
}

/// コピーが壊れていても、前の NAS の HDD を初期化の対象にしない。
#[test]
fn ac_0001_07_broken_copy() {
    let w = moved_to_new_pi();
    for d in w.state().disks.iter().filter(|d| !d.os) {
        let copy = d.content.join(".kuramori-register.json");
        if copy.exists() {
            fs::write(copy, "{ broken").unwrap();
        }
    }
    let s = w.survey();
    let old = s.disks.iter().filter(|d| d.mark == Some(Mark::OldNas) && s.refusal(d).is_some()).count();
    println!("実際: この NAS で使っていた HDD={old} 台、手順={:?}", w.build().readopt_commands(&s));
    // パリティ用の HDD には、コピーが無いので見分けられない。
    assert_eq!(old, 4);
    assert!(s.propose().is_err() && w.build().readopt_commands(&s).is_empty());
}

/// ログを読めないときに、兆候が無いと示さない。
#[test]
fn survey_fails_without_the_log() {
    let w = World::with_disks();
    w.on("journalctl", 1, |_| Some(crate::world::fail(1, "Failed to open journal")));
    let r = w.inventory().survey();
    println!("実際: 調査={}", text_of(r.clone().map(|_| ())));
    assert!(r.is_err());
}

/// 2 つの調査を同時に始めても、マウント先を取り合わない。
#[test]
fn two_surveys_at_once() {
    let w = World::with_disks();
    for n in ["sda", "sdb", "sdc"] {
        w.fill(n, &[("photos/a.jpg", "a")]);
    }
    let runs: Vec<_> = (0..2).map(|_| w.inventory()).map(|i| std::thread::spawn(move || i.survey().unwrap())).collect();
    let read: Vec<usize> = runs.into_iter().map(|r| r.join().unwrap().disks.iter().filter(|d| d.found.folders == ["photos"]).count()).collect();
    println!("実際: 中を読めた台数={read:?}");
    assert_eq!(read, [3, 3]);
}

/// 新しい HDD を割り当てた後に、前の NAS の設定を戻す手順を行っても、前の構成に戻る。
#[test]
fn old_nas_steps_after_assigning_a_new_disk() {
    let w = moved_to_new_pi();
    let d1 = w.state().disks.iter().find(|d| d.label == "d1").unwrap().uuid.clone();
    for n in ["sda", "sdb", "sdc", "sdd", "sde"] {
        w.unplug(n);
    }
    w.plug("sdf", "NEW", "N1", 4 * TB, "2-3.1");
    w.initialize("d1", "sdf", Purpose::Build).unwrap();
    for n in ["sda", "sdb", "sdc", "sdd", "sde"] {
        w.replug(n);
    }
    w.shell(&w.build().readopt_commands(&w.survey()));
    let build = w.build().current().unwrap().unwrap();
    println!("実際: 段階={:?}、d1 が前の HDD={}、プール={}", build.state, w.uuid_of("d1") == d1, w.pool_mode());
    assert!(build.is_configured() && w.uuid_of("d1") == d1 && w.pool_mode() == "rw");
    assert!(w.pool().states().unwrap().iter().all(|(_, s)| s.is_ready()));
}
