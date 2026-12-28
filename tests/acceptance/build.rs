use crate::steps::{slot, text_of};
use crate::world::{GB, TB, World};
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::provisioning::domain::disk_initialization::Purpose;
use kuramori::provisioning::domain::storage_build::BuildState;
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn fstab(w: &World) -> String {
    fs::read_to_string(w.paths().fstab()).unwrap()
}

fn pool_row(w: &World) -> String {
    fstab(w).lines().find(|l| l.contains(" mergerfs ")).expect("プールの行").to_string()
}

#[test]
fn ac_0005_01_needs_all_disks() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    for (s, d) in [("d1", "sdd"), ("d2", "sda"), ("d3", "sde"), ("d4", "sdc")] {
        w.initialize(s, d, Purpose::Build).unwrap();
    }
    let e = text_of(w.build().mount_pool());
    println!("実際: 結果={e}");
    assert!(e.contains("parity1 の初期化が残っています"));
}

#[test]
fn ac_0005_03_pools_data_disks() {
    let w = World::with_disks();
    w.pooled();
    println!("実際: プール={}、含む HDD={:?}", w.pool_mode(), w.pool_branches());
    assert_eq!(w.pool_mode(), "rw");
    assert_eq!(w.pool_branches(), ["d1", "d2", "d3", "d4"]);
    assert!(!pool_row(&w).split_whitespace().next().unwrap().contains("parity1"));
    assert_eq!(w.ran("chown alice: "), 4);
}

#[test]
fn ac_0005_04_owner_must_exist() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    for bad in ["nobody-here", "root", "", "a b"] {
        let e = text_of(w.build().set_options(bad, 50 * GB as i64));
        println!("実際: {bad:?}={e}");
        assert!(e.contains("一般のユーザー"));
    }
}

#[test]
fn ac_0005_05_default_minfree() {
    let w = World::with_disks();
    w.pooled();
    println!("実際: プールの行={}", pool_row(&w));
    assert!(pool_row(&w).contains("minfreespace=50000000000,"));
}

#[test]
fn ac_0005_07_bad_minfree() {
    let w = World::with_disks();
    w.edit("sdc", |d| d.size = 500 * GB);
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    for bad in [500 * GB as i64, 0, -1] {
        let e = text_of(w.build().set_options("alice", bad));
        println!("実際: {bad}={e}");
        assert!(e.contains("1 GB 以上で、一番小さいデータ用の HDD の容量より小さい整数"));
    }
}

#[test]
fn ac_0005_08_nofail() {
    let w = World::built();
    let rows: Vec<String> = fstab(&w).lines().skip_while(|l| !l.starts_with("# kuramori-begin")).filter(|l| !l.starts_with('#')).map(String::from).collect();
    println!("実際: 行={rows:#?}、検査={} 回", w.ran("findmnt --verify"));
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|r| r.contains("nofail")));
    assert!(w.ran("findmnt --verify") > 0);
}

#[test]
fn ac_0005_09_unmounted_folders_are_locked() {
    let w = World::built();
    let d1 = w.name_of("d1");
    w.unplug(&d1);
    w.start_service();
    let pool = w.paths().pool();
    let locked = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    println!("実際: d1 の権限={:o}、chattr +i={} 回", locked(&w.paths().disk("d1")), w.ran("chattr +i"));
    assert_eq!(locked(&w.paths().disk("d1")), 0);
    assert!(fs::write(w.paths().disk("d1").join("x"), "x").is_err());
    let under = std::path::PathBuf::from(format!("{}.under", pool.display()));
    assert_eq!(locked(&under), 0);
    for f in ["d1", "d2", "d3", "d4", "parity1"] {
        assert!(w.ran(&format!("chattr +i {}", w.mount_point(f))) > 0);
    }
    assert!(w.ran(&format!("chattr +i {}", pool.display())) > 0);
}

#[test]
fn ac_0005_10_boots_without_one_disk() {
    for gone in ["d1", "d2", "d3", "d4", "parity1"] {
        let w = World::built();
        for d in ["d1", "d2", "d3", "d4"] {
            w.disk_write(d, &format!("photos/{d}.txt"), d);
        }
        w.unplug(&w.name_of(gone));
        w.reboot();
        assert_eq!(w.pool_mode(), "unmounted", "OS はプールをマウントしない");
        w.start_service();
        println!("実際: {gone} が欠けた起動の後のプール={}、含む HDD={:?}", w.pool_mode(), w.pool_branches());
        assert_eq!(w.pool_mode(), "ro");
        assert!(!w.pool_branches().contains(&gone.to_string()));
        let read: Vec<&str> = ["d1", "d2", "d3", "d4"].into_iter().filter(|d| w.pool_hash(&format!("photos/{d}.txt")).is_some()).collect();
        println!("実際: 読めたファイル={read:?}");
        assert!(read.iter().all(|d| *d != gone) && read.len() == if gone == "parity1" { 4 } else { 3 });
    }
}

#[test]
fn ac_0005_11_snapraid_conf() {
    let w = World::built();
    let conf = fs::read_to_string(w.paths().snapraid_conf()).unwrap();
    println!("実際: {conf}");
    for d in ["d1", "d2", "d3", "d4"] {
        assert!(conf.contains(&format!("data {d} {}/\n", w.mount_point(d))));
    }
    assert!(!conf.contains("srv/pool"));
    assert_eq!(conf.lines().filter(|l| l.starts_with("content ")).count(), 3);
    assert!(conf.contains("exclude /.kuramori-register.json\n"));
}

#[test]
fn ac_0005_13_keep_files() {
    let w = World::built();
    for d in ["d1", "d2", "d3", "d4"] {
        let at = w.paths().disk(d).join(format!(".kuramori-keep-{d}"));
        let size = fs::metadata(&at).unwrap().len();
        println!("実際: {d} の管理用のファイル={size} バイト");
        assert!(size > 0);
    }
}

#[test]
fn ac_0005_15_backs_up_fstab() {
    let w = World::with_disks();
    let before = fstab(&w);
    w.pooled();
    let mut backups: Vec<_> = fs::read_dir(w.root().join("etc")).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("fstab.kuramori-")).collect();
    backups.sort();
    println!("実際: バックアップ={} 個", backups.len());
    assert!(backups.iter().any(|b| fs::read_to_string(b).unwrap() == before));
    assert!(fstab(&w).starts_with(&before));
}

#[test]
fn ac_0005_16_rolls_back_bad_fstab() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    let before = fstab(&w);
    w.with(|s| s.findmnt_verify_error = Some("parse error at line 9".into()));
    let e = text_of(w.initialize("d1", "sdd", Purpose::Build));
    println!("実際: 結果={e}");
    assert!(e.contains("parse error at line 9") && e.contains("元の内容に戻しました"));
    assert_eq!(before, fstab(&w));
}

#[test]
fn ac_0005_17_swaps_failed_disk() {
    let w = World::with_disks();
    w.pooled();
    let kept: Vec<String> = ["d1", "d2", "d4", "parity1"].iter().map(|s| w.uuid_of(s)).collect();
    let d3 = w.name_of("d3");
    w.unplug(&d3);
    w.pool().inspect().unwrap();
    w.build().drop_failed(slot("d3")).unwrap();
    w.plug("sdf", "NEW", "N1", 2 * TB, "2-1.7");
    w.initialize("d3", "sdf", Purpose::Build).unwrap();
    w.build().mount_pool().unwrap();
    let now: Vec<String> = ["d1", "d2", "d4", "parity1"].iter().map(|s| w.uuid_of(s)).collect();
    println!("実際: ほかの UUID が同じ={}、プール={}", kept == now, w.pool_mode());
    assert_eq!(kept, now);
    assert_eq!(w.pool_mode(), "rw");
}

#[test]
fn ac_0005_18_healthy_slot_cannot_change() {
    let w = World::with_disks();
    w.build().assign(&w.survey().propose().unwrap().0).unwrap();
    w.initialize("d1", "sdd", Purpose::Build).unwrap();
    let other = w.survey().disks[0].identity.clone();
    let (a, b) = (text_of(w.build().assign(&[(slot("d1"), other)].into())), text_of(w.build().drop_failed(slot("d1"))));
    println!("実際: 割り当て={a}、故障の扱い={b}");
    assert!(a.contains("割り当てを変えられません") && b.contains("故障していない"));
}

#[test]
fn ac_0005_19_no_rebuild() {
    let w = World::built();
    w.plug("sdf", "NEW", "N1", 2 * TB, "2-1.7");
    let a = text_of(w.build().assign(&Default::default()));
    let b = text_of(w.init().request(slot("d1"), &w.key("sdf"), Purpose::Build));
    println!("実際: 構築={a}\n実際: 初期化={b}");
    for e in [a, b] {
        assert!(e.contains("構築は済んでいます") && e.contains("sudo umount"));
    }
    assert_eq!(w.disk("sdf").writes, 0);
}

#[test]
fn ac_0005_20_sets_minfree() {
    let w = World::with_disks();
    w.edit("sdc", |d| d.size = 500 * GB);
    w.initialized();
    w.build().set_options("alice", 20 * GB as i64).unwrap();
    w.build().mount_pool().unwrap();
    println!("実際: プールの行={}", pool_row(&w));
    assert!(pool_row(&w).contains("minfreespace=20000000000,"));
}

#[test]
fn ac_0005_21_small_disk_boundary() {
    for (size, noted) in [(TB, false), (TB - 1, true)] {
        let w = World::with_disks();
        w.edit("sdc", |d| d.size = size);
        w.build().assign(&w.survey().propose().unwrap().0).unwrap();
        let small = w.build().current().unwrap().unwrap().small_disks();
        println!("実際: {size} バイトの注意={small:?}");
        assert_eq!(!small.is_empty(), noted);
    }
}

#[test]
fn ac_0005_22_teardown_then_survey() {
    let w = World::built();
    w.shell(&w.build().teardown_commands());
    let s = w.survey();
    println!("実際: 台数={}、データあり={}、割り当て案={}", s.disks.len(), s.disks.iter().filter(|d| d.found.any).count(), s.propose().is_ok());
    assert!(s.disks.iter().all(|d| d.found.any && s.refusal(d).is_none()));
    assert_eq!(s.propose().unwrap().0.len(), 5);
}

#[test]
fn ac_0005_23_policy() {
    let w = World::with_disks();
    w.pooled();
    println!("実際: プールの行={}", pool_row(&w));
    assert!(pool_row(&w).contains("category.create=pfrd,"));
}

#[test]
fn ac_0012_18_interrupted_build_is_recorded() {
    let w = World::with_disks();
    w.initialized();
    w.reboot();
    w.start_service();
    w.advance(3600);
    w.build().mount_pool().unwrap();
    w.build().configure().unwrap();
    let r = w.outcomes(OperationKind::Build);
    println!("実際: 構築の記録={r:?}、段階={:?}", w.build().current().unwrap().unwrap().state);
    assert_eq!(r, [OperationOutcome::Interrupted, OperationOutcome::Succeeded]);
    assert_eq!(w.build().current().unwrap().unwrap().state, BuildState::Configured);
    w.advance(72 * 3600 + 60);
    assert_eq!(w.journal().overdue_hours().unwrap(), Some(72));
}

/// プールを作れなかったら、次の起動で OS がマウントしないように、fstab の行も消す。
#[test]
fn failed_pool_leaves_nothing() {
    let w = World::with_disks();
    w.initialized();
    w.on("chown alice:", 1, |_| Some(crate::world::fail(1, "chown: Input/output error")));
    assert!(w.build().mount_pool().is_err());
    println!("実際: プール={}、fstab のプールの行={}", w.pool_mode(), fstab(&w).contains(" mergerfs "));
    assert!(w.pool_mode() == "unmounted" && !fstab(&w).contains(" mergerfs "));
    w.build().mount_pool().unwrap();
    assert_eq!(w.pool_mode(), "rw");
}

/// プールのマウントの途中で電源が切れ、OS がマウントしたときも、所有者と残す空きを設定する。
#[test]
fn ac_0005_20_settings_after_power_cut() {
    let w = World::with_disks();
    w.initialized();
    w.cut_power_at("chown alice:");
    w.until_power_cut(|| w.build().mount_pool());
    w.start_service();
    w.build().set_options("alice", 20 * GB as i64).unwrap();
    w.clear_log();
    w.build().configure().unwrap();
    println!("実際: 所有者の設定={} 回、プールのマウント={} 回、行={}", w.ran("chown alice:"), w.ran("systemd-run"), pool_row(&w));
    assert!(w.ran("chown alice:") >= 4 && w.ran("systemd-run") == 1 && pool_row(&w).contains("minfreespace=20000000000,"));
}

/// 済んだ段階で割り当てをもう一度保存しても、前の段階に戻らない。
#[test]
fn ac_0005_18_assign_does_not_go_back() {
    let w = World::with_disks();
    w.pooled();
    let e = text_of(w.build().assign(&Default::default()));
    println!("実際: 結果={e}、段階={:?}", w.build().current().unwrap().unwrap().state);
    assert!(e.contains("割り当てを変えられません") && w.build().current().unwrap().unwrap().has_pool());
}

#[test]
fn ac_0005_18_not_while_initializing() {
    let w = World::with_disks();
    let plan = w.survey().propose().unwrap().0;
    w.build().assign(&plan).unwrap();
    w.init().request(slot("d1"), &w.key("sdd"), Purpose::Build).unwrap();
    let e = text_of(w.build().assign(&plan));
    println!("実際: 結果={e}");
    assert!(e.contains("d1 の初期化が終わっていない"));
}

/// SnapRAID が誤りを示したら、設定ファイルを元の内容に戻す（REQ-0005-06）。
#[test]
fn ac_0005_16_rolls_back_bad_snapraid_conf() {
    let w = World::with_disks();
    w.pooled();
    let path = w.paths().snapraid_conf();
    fs::write(&path, "# 前の内容\n").unwrap();
    let shown = path.display().to_string();
    w.on("snapraid -c", 1, move |_| Some(crate::world::fail(1, format!("Invalid command 'x' in '{shown}' at line 5"))));
    let e = text_of(w.build().configure());
    println!("実際: 結果={e}");
    assert!(e.contains("at line 5") && fs::read_to_string(&path).unwrap() == "# 前の内容\n");
    w.build().configure().unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("data d4 "));
}
