use kuramori::inventory::domain::disk_identity::{DiskCapacity, DiskIdentity};
use kuramori::inventory::infrastructure::probe;
use crate::steps::{slot, text_of};
use crate::world::{TB, World, fail};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::provisioning::domain::disk_initialization::{InitializationState, Purpose};
use std::fs;

const ALL: [&str; 5] = ["sda", "sdb", "sdc", "sdd", "sde"];

/// 割り当てを決めた環境。d1=sdd、d2=sda、d3=sde、d4=sdc、parity1=sdb。
fn assigned() -> World {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w
}

fn request(w: &World, slot_name: &str, disk: &str) -> String {
    w.init().request(slot(slot_name), &w.key(disk), Purpose::Build).unwrap().id
}

fn confirmed(w: &World, slot_name: &str, disk: &str) -> String {
    let id = request(w, slot_name, disk);
    w.init().confirm(&id, &w.code(), &w.disk(disk).serial).unwrap();
    id
}

fn writes(w: &World) -> u32 {
    w.state().disks.iter().map(|d| d.writes).sum()
}

fn fstab(w: &World) -> String {
    fs::read_to_string(w.paths().fstab()).unwrap()
}

#[test]
fn ac_0004_01_needs_acknowledgement() {
    let w = World::with_disks();
    w.fill("sdd", &[("photos/a", "a")]);
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    let id = request(&w, "d1", "sdd");
    let e = text_of(w.init().confirm(&id, "00000000", "WX14"));
    println!("実際: 結果={e}、待っている依頼={:?}", w.confirmation().waiting().unwrap());
    assert!(e.contains("退避済みか不要"));
    assert!(w.confirmation().waiting().unwrap().is_none());
}

#[test]
fn ac_0004_02_blank_disk_goes_straight_to_code() {
    let w = assigned();
    let id = request(&w, "d1", "sdd");
    let i = w.init().current().unwrap().unwrap();
    println!("実際: 選択が要る={}、コード待ち={}", i.needs_acknowledgement() && i.confirmation_id.is_empty(), w.confirmation().is_waiting(&i.confirmation_id).unwrap());
    assert_eq!(i.id, id);
    assert!(w.confirmation().is_waiting(&i.confirmation_id).unwrap());
}

#[test]
fn ac_0004_03_wrong_serial() {
    let w = World::new();
    for (i, serial) in ["WX12", "WX11", "WX13", "WX14", "WX15"].iter().enumerate() {
        w.plug(ALL[i], "WD", serial, (i as u64 + 1) * TB, &format!("2-1.{i}"));
    }
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    let id = request(&w, "d3", "sdb");
    let e = text_of(w.init().confirm(&id, &w.code(), "WX12"));
    let left = w.confirmation().waiting().unwrap().unwrap().remaining_tries;
    println!("実際: 結果={e}、残り={left} 回、書き込み={}", writes(&w));
    assert_eq!((left, writes(&w)), (4, 0));
}

#[test]
fn ac_0004_04_serial_ignores_case_and_spaces() {
    let w = assigned();
    let id = request(&w, "d1", "sdd");
    let r = w.init().confirm(&id, &w.code(), "  wx14 ");
    println!("実際: 結果={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0004_05_renamed_device() {
    let w = assigned();
    let id = confirmed(&w, "d1", "sdd");
    w.with(|s| {
        for d in &mut s.disks {
            d.name = match d.name.as_str() {
                "sdd" => "sda".into(),
                "sda" => "sdd".into(),
                other => other.into(),
            }
        }
    });
    w.edit("sda", |_| {});
    let other = w.fingerprint("sdd");
    w.init().run(&id).unwrap();
    let (target, untouched) = (w.disk("sda"), w.disk("sdd"));
    println!("実際: 初期化した HDD={} {}、もう 1 台={} 書き込み {}", target.serial, target.label, untouched.serial, untouched.writes);
    assert_eq!((target.serial.as_str(), target.label.as_str()), ("WX14", "d1"));
    assert_eq!(other, w.fingerprint("sdd"));
}

#[test]
fn ac_0004_06_content_changed() {
    let w = assigned();
    let id = confirmed(&w, "d1", "sdd");
    w.fill("sdd", &[("new.txt", "x")]);
    let e = text_of(w.init().run(&id));
    println!("実際: 結果={e}、書き込み={}", writes(&w));
    assert!(e.contains("確認した後に変わりました") && writes(&w) == 0);
}

#[test]
fn ac_0004_07_os_disk() {
    let w = assigned();
    let os = w.disk("mmcblk0");
    let identity = DiskIdentity {
        model: os.model.clone(),
        serial: os.serial.clone(),
        capacity: DiskCapacity(os.size),
        by_id: probe::by_id(&w.env(), "mmcblk0"),
        port: probe::port(&w.env(), "mmcblk0"),
    };
    let e = text_of(w.init().request(slot("d1"), &identity.key(), Purpose::Build));
    println!("実際: 結果={e}");
    assert!(e.contains("OS のディスクは選べません") && writes(&w) == 0);
}

#[test]
fn ac_0004_08_in_use() {
    let w = World::built();
    let d3 = w.name_of("d3");
    w.unplug(&d3);
    w.replug(&d3);
    let before = w.fingerprint(&d3);
    let e = text_of(w.init().request(slot("d2"), &w.key(&d3), Purpose::Replacement("R".into())));
    println!("実際: 結果={e}");
    assert!(e.contains("d3 で使っている HDD") && before == w.fingerprint(&d3));
}

#[test]
fn ac_0004_09_mounted_elsewhere() {
    let w = assigned();
    w.fill("sdd", &[("a", "a")]);
    let at = w.root().join("mnt/usb");
    fs::create_dir_all(&at).unwrap();
    use kuramori::foundation::domain::port::{Cmd, Exec};
    assert!(w.run(&Cmd::new("mount", &["-t", "xfs", "-o", "rw", "/dev/sdd1", &at.to_string_lossy()])).unwrap().ok());
    let e = text_of(w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build));
    println!("実際: 結果={e}");
    assert!(e.contains("mnt/usb にマウントされています"));
}

/// シリアルが重複する 5 台のうち、sda だけを接続した環境。
fn alone() -> World {
    let w = World::with_disks();
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.serial = "SAME".into()));
    ALL[1..].iter().for_each(|n| w.unplug(n));
    w
}

#[test]
fn ac_0004_10_alone_is_allowed() {
    let w = alone();
    let r = w.initialize("d2", "sda", Purpose::Build);
    println!("実際: 結果={}、ラベル={}", text_of(r.clone()), w.disk("sda").label);
    assert!(r.is_ok() && w.disk("sda").label == "d2");
}

#[test]
fn ac_0004_11_not_alone_any_more() {
    let w = alone();
    let id = confirmed(&w, "d2", "sda");
    w.replug("sdb");
    let e = text_of(w.init().run(&id));
    println!("実際: 結果={e}、書き込み={}", writes(&w));
    assert!(e.contains("この 1 台だけを接続して") && writes(&w) == 0);
}

#[test]
fn ac_0004_12_same_identity_as_registered() {
    let w = alone();
    w.initialize("d2", "sda", Purpose::Build).unwrap();
    w.unplug("sda");
    let d = w.disk("sda");
    w.plug("sdf", &d.model, &d.serial, d.size, &d.port);
    let e = text_of(w.init().request(slot("d3"), &w.key("sdf"), Purpose::Build));
    println!("実際: 結果={e}");
    assert!(e.contains("別の USB 端子に接続") && w.disk("sdf").writes == 0);
}

#[test]
fn ac_0004_13_formats_and_registers() {
    let w = assigned();
    w.init().run(&confirmed(&w, "d1", "sdd")).unwrap();
    let d = w.disk("sdd");
    let registered = w.uuid_of("d1");
    println!("実際: ラベル={}、UUID={}、対応表={registered}、マウント={}", d.label, d.uuid, w.is_mounted(&w.mount_point("d1")));
    assert_eq!((d.label.as_str(), &d.uuid), ("d1", &registered));
    assert!(fstab(&w).contains(&format!("UUID={registered} {} xfs", w.mount_point("d1"))));
    assert!(w.is_mounted(&w.mount_point("d1")));
    assert_eq!(w.ran("sgdisk --new=1:0:0"), 1);
}

#[test]
fn ac_0004_14_one_at_a_time() {
    let w = assigned();
    confirmed(&w, "d1", "sdd");
    let e = text_of(w.init().request(slot("d2"), &w.key("sda"), Purpose::Build));
    println!("実際: 結果={e}");
    assert!(e.contains("d1 の初期化が動いています"));
}

#[test]
fn ac_0004_15_copies_register() {
    let w = assigned();
    w.init().run(&confirmed(&w, "d1", "sdd")).unwrap();
    w.init().run(&confirmed(&w, "d2", "sda")).unwrap();
    for d in ["d1", "d2"] {
        let copy = fs::read_to_string(w.paths().disk(d).join(".kuramori-register.json")).unwrap();
        println!("実際: {d} のコピーに 2 台={}", copy.contains(&w.uuid_of("d1")) && copy.contains(&w.uuid_of("d2")));
        assert!(copy.contains(&w.uuid_of("d1")) && copy.contains(&w.uuid_of("d2")));
    }
}

#[test]
fn ac_0004_16_mkfs_fails() {
    let w = assigned();
    let before = fstab(&w);
    w.on("mkfs.xfs", 1, |_| Some(fail(1, "mkfs.xfs: cannot open")));
    let e = text_of(w.init().run(&confirmed(&w, "d1", "sdd")));
    println!("実際: 結果={e}、対応表={:?}", w.inventory().register().unwrap());
    assert!(e.contains("mkfs.xfs"));
    assert_eq!(before, fstab(&w));
    assert!(w.inventory().register().unwrap().is_none());
    assert_eq!(w.init().current().unwrap().unwrap().state, InitializationState::Failed);
}

#[test]
fn ac_0004_17_power_cut_before_register() {
    let w = assigned();
    let id = confirmed(&w, "d1", "sdd");
    w.cut_power_at(&format!("mount {}", w.mount_point("d1")));
    w.until_power_cut(|| w.init().run(&id));
    let uuid = w.disk("sdd").uuid;
    assert!(fstab(&w).contains(&uuid));
    w.start_service();
    let i = w.init().current().unwrap().unwrap();
    println!("実際: 状態={:?}、fstab に残った UUID={}", i.state, fstab(&w).contains(&uuid));
    assert_eq!(i.state, InitializationState::Failed);
    assert!(!fstab(&w).contains(&uuid));
    let again = w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build);
    println!("実際: 新しい依頼={}", text_of(again.clone()));
    assert!(again.is_ok());
}

#[test]
fn ac_0004_18_power_cut_after_register() {
    let w = assigned();
    w.init().run(&confirmed(&w, "d1", "sdd")).unwrap();
    // 対応表への登録は済み、完了の保存だけが済んでいない状態にする。
    let path = w.paths().var("initialization.json");
    fs::write(&path, fs::read_to_string(&path).unwrap().replace("\"mounted\"", "\"formatting\"")).unwrap();
    let writes = w.disk("sdd").writes;
    w.reboot();
    w.start_service();
    println!("実際: 状態={:?}、書き込み={} 回のまま", w.init().current().unwrap().unwrap().state, w.disk("sdd").writes);
    assert_eq!(w.init().current().unwrap().unwrap().state, InitializationState::Mounted);
    assert_eq!(writes, w.disk("sdd").writes);
}

#[test]
fn ac_0004_19_disk_gone() {
    let w = assigned();
    let id = confirmed(&w, "d1", "sdd");
    w.on("mount ", 1, |_| None);
    w.on("dd if=", 1, |w| {
        w.on("umount", 9, |_| Some(fail(32, "target is busy")));
        Some(fail(1, "No such device"))
    });
    let e = text_of(w.init().run(&id));
    println!("実際: 結果={e}");
    assert_eq!(w.init().current().unwrap().unwrap().state, InitializationState::Failed);
    w.clear_hooks();
    w.unplug("sdd");
    w.plug("sdf", "NEW", "N1", 3 * TB, "2-1.7");
    let r = w.init().request(slot("d1"), &w.key("sdf"), Purpose::Build);
    println!("実際: 別の HDD={}", text_of(r.clone()));
    assert!(r.is_ok());
}

#[test]
fn ac_0004_20_no_serial() {
    let w = alone();
    w.edit("sda", |d| d.serial.clear());
    let i = w.init().request(slot("d2"), &w.key("sda"), Purpose::Build).unwrap();
    w.init().confirm(&i.id, &w.code(), "").unwrap();
    w.init().run(&i.id).unwrap();
    println!("実際: シリアルを求める={}、ラベル={}", i.seen.has_serial(), w.disk("sda").label);
    assert!(!i.seen.has_serial() && w.disk("sda").label == "d2");
}

fn refused(w: &World, disk: &str, to: &str) -> String {
    let before = w.fingerprint(disk);
    let e = text_of(w.init().request(slot(to), &w.key(disk), Purpose::Build));
    assert_eq!(before, w.fingerprint(disk));
    e
}

/// 構築の途中（初期化まで）で、5 台ともアンマウントされている環境。
fn five_unmounted() -> World {
    let w = World::with_disks();
    w.initialized();
    fs::write(w.root().join("etc/fstab"), "").unwrap();
    w.reboot();
    w
}

#[test]
fn ac_0004_21_old_nas_disk() {
    let w = five_unmounted();
    let register = w.paths().var("register.json");
    let good = fs::read_to_string(&register).unwrap();
    fs::remove_file(&register).unwrap();
    let none = refused(&w, "sdd", "d1");
    fs::write(&register, "broken").unwrap();
    let broken = refused(&w, "sdd", "d1");
    let mut other: serde_json::Value = serde_json::from_str(&good).unwrap();
    other["disks"].as_object_mut().unwrap().retain(|k, _| k == "d1");
    other["disks"]["d1"]["uuid"] = "ffff-other".into();
    other["disks"]["d1"]["identity"]["serial"] = "OTHER".into();
    fs::write(&register, other.to_string()).unwrap();
    let mismatch = refused(&w, "sda", "d2");
    println!("実際: 対応表なし={none}\n実際: 壊れている={broken}\n実際: 一致しない={mismatch}");
    assert!(none.contains("この NAS で使っていた HDD") && mismatch.contains("この NAS で使っていた HDD"));
    assert!(broken.contains("register.json"));
}

#[test]
fn ac_0004_22_broken_register_and_parity() {
    let w = five_unmounted();
    fs::write(w.paths().var("register.json"), "broken").unwrap();
    let e = refused(&w, "sdb", "parity1");
    println!("実際: 結果={e}");
    assert!(e.contains("register.json"));
}

#[test]
fn ac_0004_23_old_parity() {
    let w = five_unmounted();
    fs::remove_file(w.paths().var("register.json")).unwrap();
    let e = refused(&w, "sdb", "parity1");
    println!("実際: 結果={e}");
    assert!(e.contains("この NAS で使っていた HDD"));
}

#[test]
fn ac_0012_17_interrupted_initialization_is_recorded() {
    let w = assigned();
    let id = confirmed(&w, "d1", "sdd");
    w.cut_power_at("mkfs.xfs");
    w.until_power_cut(|| w.init().run(&id));
    w.start_service();
    w.start_service();
    let r = w.outcomes(OperationKind::Initialization);
    println!("実際: 初期化の記録={r:?}");
    assert_eq!(r, [OperationOutcome::Failed]);
}

/// 2 つの依頼が同時に届いても、受け付けるのは 1 つだけ。
#[test]
fn only_one_request_at_once() {
    let w = assigned();
    let keys = [("d1", w.key("sdd")), ("d2", w.key("sda"))];
    let runs = keys.map(|(s, k)| {
        let init = w.init();
        std::thread::spawn(move || init.request(slot(s), &k, Purpose::Build).is_ok())
    });
    let accepted = runs.into_iter().map(|r| r.join().unwrap()).filter(|ok| *ok).count();
    println!("実際: 受け付けた依頼={accepted}");
    assert_eq!(accepted, 1);
}
