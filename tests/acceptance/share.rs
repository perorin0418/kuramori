//! 共有フォルダ（FEAT-0014）の試験。

use crate::smb::{Share, Smb};
use crate::steps::{slot, text_of};
use crate::web::Browser;
use crate::world::{World, fail};
use kuramori::entry::startup::Ticker;
use kuramori::foundation::infrastructure::env::text;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::sharing::application::sharing::Sharing;
use std::fs;
use std::os::unix::fs::MetadataExt;

pub const PASSWORD: &str = "Ie-no-nas-2027!";

pub fn sharing(w: &World) -> Sharing {
    Sharing::new(w.env())
}

/// 構築が済み、samba が入っている環境。
pub fn ready() -> World {
    kuramori::entry::startup::wire();
    let w = World::built();
    w.samba();
    w
}

/// パスワードの依頼から、確認コードの照合、設定までを行う。
pub fn set_password(w: &World, password: &str) -> Result<(), String> {
    let s = sharing(w);
    let id = s.request_password(password).map_err(|p| p.to_string())?;
    let confirmed = s.confirm_password(&id, &w.code()).map_err(|p| p.to_string())?;
    s.set_password(confirmed).map_err(|p| p.to_string())
}

/// 偽のコマンドで共有を始めた環境。
pub fn shared() -> World {
    let w = ready();
    set_password(&w, PASSWORD).unwrap();
    w.clear_log();
    w
}

/// 構築と sync を済ませた環境で、共有を始める。
pub fn enable(w: &World) {
    kuramori::entry::startup::wire();
    w.samba();
    set_password(w, PASSWORD).unwrap();
}

/// 本物の smbd で共有を始めた環境。
pub fn real() -> (World, Share) {
    let w = ready();
    let share = Share::start(&w);
    set_password(&w, PASSWORD).unwrap();
    (w, share)
}

pub fn conf(w: &World) -> String {
    fs::read_to_string(w.paths().at("/etc/samba/smb.conf")).unwrap()
}

/// プールを読み取り専用にする（d3 を外して、点検する）。
pub fn degrade(w: &World) -> String {
    let d3 = w.name_of("d3");
    w.unplug(&d3);
    w.tick();
    assert_eq!(w.pool_mode(), "ro");
    d3
}

fn put(share: &Share, path: &str, data: &str) {
    let at = share.with(|s| s.pool()).join(path);
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    fs::write(at, data).unwrap();
}

fn read(share: &Share, path: &str) -> Option<String> {
    fs::read_to_string(share.with(|s| s.pool()).join(path)).ok()
}

fn client(share: &Share, password: &str, commands: &str) -> i32 {
    share.with(|s| s.client(password, commands)).code
}

#[test]
fn ac_0014_01_shares_the_pool() {
    let (_w, share) = real();
    put(&share, "movie.mp4", "x");
    let out = share.with(|s| s.client(PASSWORD, "ls"));
    assert!(out.code == 0 && out.stdout.contains("movie.mp4"));
}

/// 戻った d3 を確認して、書き込みを再開する。
fn resume(w: &World, d3: &str) {
    w.replug(d3);
    w.tick();
    w.pool().confirm_return(&[slot("d3")]).unwrap();
    assert_eq!(w.pool_mode(), "rw");
}

fn history(w: &World) -> Vec<(String, OperationOutcome)> {
    w.records(OperationKind::Share).into_iter().map(|r| (r.target, r.outcome)).collect()
}

fn is_available(w: &World) -> (bool, bool) {
    let c = conf(w);
    (c.contains("available = yes"), c.contains("read only = yes"))
}

#[test]
fn ac_0014_02_not_ready() {
    kuramori::entry::startup::wire();
    let unbuilt = World::with_disks();
    unbuilt.samba();
    let no_samba = World::built();
    let no_password = ready();
    let unmounted = ready();
    unmounted.pool().unmount_for_trial(slot("d3")).unwrap();
    for (w, word) in [(&unbuilt, "構築"), (&no_samba, "samba"), (&no_password, "パスワード"), (&unmounted, "マウント")] {
        let before = fs::read_to_string(w.paths().at("/etc/samba/smb.conf")).ok();
        let e = text_of(sharing(w).enable());
        println!("実際: {e}");
        assert!(e.contains(word), "{e}");
        assert_eq!(fs::read_to_string(w.paths().at("/etc/samba/smb.conf")).ok(), before);
    }
}

#[test]
fn ac_0014_03_survives_restart() {
    let (w, share) = real();
    share.with(Smb::restart);
    w.start_service();
    assert_eq!(client(&share, PASSWORD, "ls"), 0);
    assert!(w.commands().iter().any(|c| c.contains("systemctl enable smb")));
}

#[test]
fn ac_0014_04_rejects_others() {
    let (_w, share) = real();
    let other = share.with(|s| s.connect(&format!("-U 'alice%{PASSWORD}'"), "ls"));
    let anonymous = share.with(|s| s.connect("-N", "ls"));
    let wrong = client(&share, "chigau-pass-1", "ls");
    assert!(other.code != 0 && anonymous.code != 0 && wrong != 0);
    assert_eq!(client(&share, PASSWORD, "ls"), 0);
}

#[test]
fn ac_0014_05_password_rule() {
    let w = ready();
    for bad in ["1234567", &"a".repeat(65), "pass word1", "ａｂｃｄｅｆｇｈ"] {
        let e = text_of(sharing(&w).request_password(bad));
        println!("実際: {bad:?} → {e}");
        assert!(e.contains("8〜64"));
        assert!(w.confirmation().waiting().unwrap().is_none());
    }
}

#[test]
fn ac_0014_28_control_characters() {
    let w = ready();
    for bad in ["abcd\nefgh1", "abcd\tefgh1"] {
        let e = text_of(sharing(&w).request_password(bad));
        println!("実際: {bad:?} → {e}");
        assert!(e.contains("ルール"));
        assert!(w.confirmation().waiting().unwrap().is_none());
    }
}

#[test]
fn ac_0014_06_lengths_at_bounds() {
    let (w, share) = real();
    for password in ["Ab!\"#$%&".to_string(), format!("{}'\\;:", "x".repeat(60))] {
        set_password(&w, &password).unwrap();
        println!("実際: 長さ={}", password.len());
        assert_eq!(client(&share, &password, "ls"), 0);
    }
}

#[test]
fn ac_0014_07_needs_the_code() {
    let (w, share) = real();
    let s = sharing(&w);
    let id = s.request_password("atarashii-pass-2").unwrap();
    assert!(s.confirm_password(&id, "").is_err());
    let code = w.code();
    let wrong = if code == "00000000" { "00000001" } else { "00000000" };
    assert!(s.confirm_password(&id, wrong).is_err());
    // 確認を依頼した後にメモリの値が替わっても、前の依頼の ID では設定できない。
    let second = {
        w.confirmation().cancel_waiting(&id).unwrap();
        s.request_password("betsu-no-pass-3").unwrap()
    };
    assert!(s.confirm_password(&id, &code).is_err());
    assert_ne!(id, second);
    assert_eq!(client(&share, PASSWORD, "ls"), 0);
    assert_ne!(client(&share, "atarashii-pass-2", "ls"), 0);
}

#[test]
fn ac_0014_08_change_disconnects() {
    let (w, share) = real();
    share.with(|s| s.hold_session(PASSWORD));
    let b = Browser::new(&w);
    let new = "atarashii-pass-2";
    b.ok("/share/password", &[("password", new), ("again", new)]);
    let code = w.code();
    b.send_shown_form("/share", "/share/password/confirm", &[("code", &code)]);
    let left = share.with(Smb::sessions);
    println!("実際: 残った接続={left}");
    assert_eq!(left, 0);
    assert_ne!(client(&share, PASSWORD, "ls"), 0);
    assert_eq!(client(&share, new, "ls"), 0);
}

/// NT ハッシュ（UTF-16LE の MD4）。
fn nt_hash(password: &str) -> String {
    let mut data: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let bits = (data.len() as u64) * 8;
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend(bits.to_le_bytes());
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in data.chunks(64) {
        let x: Vec<u32> = block.chunks(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
        let [mut a, mut b, mut c, mut d] = h;
        let rounds: [(u32, [usize; 16], [u32; 4]); 3] = [
            (0, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], [3, 7, 11, 19]),
            (0x5a82_7999, [0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15], [3, 5, 9, 13]),
            (0x6ed9_eba1, [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15], [3, 9, 11, 15]),
        ];
        for (round, (k, order, shifts)) in rounds.into_iter().enumerate() {
            for i in 0..16 {
                let f = match round {
                    0 => (b & c) | (!b & d),
                    1 => (b & c) | (b & d) | (c & d),
                    _ => b ^ c ^ d,
                };
                let t = a.wrapping_add(f).wrapping_add(x[order[i]]).wrapping_add(k).rotate_left(shifts[i % 4]);
                (a, d, c, b) = (d, c, b, t);
            }
        }
        h = [h[0].wrapping_add(a), h[1].wrapping_add(b), h[2].wrapping_add(c), h[3].wrapping_add(d)];
    }
    h.iter().flat_map(|v| v.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

/// /var/lib/kuramori と /etc の下のファイルの中身。
fn saved(w: &World) -> String {
    let mut out = String::new();
    let mut folders = vec![w.paths().at("/var"), w.paths().at("/etc"), w.paths().at("/run")];
    while let Some(folder) = folders.pop() {
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                folders.push(e.path());
            } else {
                out += &String::from_utf8_lossy(&fs::read(e.path()).unwrap_or_default());
            }
        }
    }
    out
}

#[test]
fn ac_0014_09_password_is_not_kept() {
    assert_eq!(nt_hash("password"), "8846f7eaee8fb117ad06bdd830b7586c");
    let w = ready();
    let b = Browser::new(&w);
    b.ok("/share/password", &[("password", PASSWORD), ("again", PASSWORD)]);
    let waiting = b.get("/share");
    let id = w.confirmation().waiting().unwrap().unwrap().id;
    b.ok("/share/password/confirm", &[("id", &id), ("code", &w.code())]);
    assert!(sharing(&w).state().unwrap().enabled);
    let screens: String = ["/", "/share", "/history"].iter().map(|p| b.get(p)).collect();
    let args: String = w.state().log.iter().map(|c| c.line()).collect();
    let said = w.state().said.join("\n");
    let notices = format!("{:?}", w.journal().notifications().unwrap());
    let all = [waiting, screens, args, said, notices, saved(&w)].join("\n");
    let hash = nt_hash(PASSWORD);
    let found = [all.contains(PASSWORD), all.to_lowercase().contains(&hash)];
    println!("実際: パスワード={}、NT ハッシュ={}、調べた量={} 文字", found[0], found[1], all.len());
    assert_eq!(found, [false, false]);
}

#[test]
fn ac_0014_29_compare_value_is_random() {
    let w = ready();
    sharing(&w).request_password(PASSWORD).unwrap();
    let first = w.confirmation().waiting().unwrap().unwrap();
    w.confirmation().cancel_waiting(&first.id).unwrap();
    sharing(&w).request_password(PASSWORD).unwrap();
    let second = w.confirmation().waiting().unwrap().unwrap().operation.key;
    let text = saved(&w);
    println!("実際: 照合用の値={} と {second}", first.operation.key);
    assert_ne!(first.operation.key, second);
    assert!(!text.contains(PASSWORD) && !text.to_lowercase().contains(&nt_hash(PASSWORD)));
}

#[test]
fn ac_0014_30_restart_drops_the_request() {
    let w = shared();
    let id = sharing(&w).request_password("atarashii-pass-2").unwrap();
    let code = w.code();
    w.start_service();
    w.clear_log();
    let e = text_of(sharing(&w).confirm_password(&id, &code).map(|_| ()));
    println!("実際: {e}、smbpasswd={} 回", w.ran("smbpasswd"));
    assert!(e != "受け付けた" && w.ran("smbpasswd") == 0);
}

#[test]
fn ac_0014_10_owner_of_saved_files() {
    let (_w, share) = real();
    put(&share, "mae.txt", "owner");
    // smbclient の終了コードは最後のコマンドのものだけなので、1 つずつ実行する。
    let pool = share.with(|s| s.pool());
    assert_eq!(client(&share, PASSWORD, "put /etc/group mae.txt"), 0);
    assert_ne!(fs::read_to_string(pool.join("mae.txt")).unwrap(), "owner", "上書き");
    for command in ["del mae.txt", "put /etc/group atarashii.txt", "mkdir shashin", "put /etc/group shashin/a.txt"] {
        assert_eq!(client(&share, PASSWORD, command), 0, "{command}");
    }
    assert!(!pool.join("mae.txt").exists(), "削除");
    let owner = fs::metadata(&pool).unwrap().uid();
    let owners = ["atarashii.txt", "shashin", "shashin/a.txt"].map(|p| fs::metadata(pool.join(p)).unwrap().uid());
    println!("実際: プールの所有者={owner}、保存したもの={owners:?}");
    assert_eq!(owners, [owner; 3]);
}

/// AC-0014-11-READONLY, AC-0014-12-BACK
#[test]
fn ac_0014_11_12_read_only_and_back() {
    let (w, share) = real();
    put(&share, "a.txt", "a");
    share.with(|s| s.hold_session(PASSWORD));
    let d3 = degrade(&w);
    assert_eq!(share.with(Smb::sessions), 0);
    assert_eq!(client(&share, PASSWORD, "get a.txt /tmp/got"), 0);
    let saved = client(&share, PASSWORD, "put /etc/group b.txt");
    let deleted = client(&share, PASSWORD, "del a.txt");
    assert!(saved != 0 && read(&share, "b.txt").is_none());
    println!("実際: 保存={saved}、削除={deleted}");
    assert!(read(&share, "a.txt").is_some());
    share.with(|s| s.hold_session(PASSWORD));
    resume(&w, &d3);
    assert_eq!(share.with(Smb::sessions), 0);
    assert_eq!(client(&share, PASSWORD, "put /etc/group b.txt"), 0);
}

#[test]
fn ac_0014_13_refused_while_unmounted() {
    let (w, share) = real();
    w.pool().unmount_for_trial(slot("d3")).unwrap();
    assert_ne!(client(&share, PASSWORD, "put /etc/group a.txt"), 0);
    // 通知が届かず、設定が前のままでも、接続のたびの確認で拒否する。
    let stale = conf(&w).replace("available = no", "available = yes").replace("read only = yes", "read only = no");
    fs::write(w.paths().at("/etc/samba/smb.conf"), stale).unwrap();
    share.with(|s| {
        s.unmount_pool();
        s.restart();
    });
    assert_ne!(client(&share, PASSWORD, "put /etc/group a.txt"), 0);
    // 箱の中で、マウントが外れた後のフォルダ（microSD にあたる）と、外れた先を数える。
    let folder = text(&w.paths().pool());
    let inside = share.with(|s| s.sh(&format!("ls -A '{folder}' | wc -l"))).stdout.trim().parse::<usize>().unwrap();
    let written = inside + fs::read_dir(share.with(|s| s.pool())).unwrap().count();
    println!("実際: 書き込まれたもの={written} 件");
    assert_eq!(written, 0);
}

/// 通知を受け取らないまま、記録と違う設定になっている状態を作る。
fn stale(w: &World) {
    let wrong = conf(w).replace("read only = no", "read only = yes");
    fs::write(w.paths().at("/etc/samba/smb.conf"), wrong).unwrap();
}

#[test]
fn ac_0014_14_periodic_check() {
    let (w, share) = real();
    let mut ticker = Ticker::default();
    ticker.tick(&w.env());
    share.with(|s| s.hold_session(PASSWORD));
    stale(&w);
    w.advance(299);
    ticker.tick(&w.env());
    assert_eq!(share.with(Smb::sessions), 1);
    w.advance(1);
    ticker.tick(&w.env());
    let left = share.with(Smb::sessions);
    println!("実際: 残った接続={left}、(接続できる, 読み取りだけ)={:?}", is_available(&w));
    assert_eq!((left, is_available(&w)), (0, (true, false)));
}

#[test]
fn ac_0014_24_follows_at_startup() {
    let (w, share) = real();
    share.with(|s| s.hold_session(PASSWORD));
    stale(&w);
    w.start_service();
    let left = share.with(Smb::sessions);
    println!("実際: 残った接続={left}");
    assert_eq!((left, is_available(&w)), (0, (true, false)));
}

#[test]
fn ac_0014_25_retries_the_disconnect() {
    let w = shared();
    w.on("systemctl restart smb", 1, |_| Some(fail(1, "Failed to restart smb.service")));
    w.unplug(&w.name_of("d3"));
    w.pool().inspect().unwrap();
    assert!(sharing(&w).state().unwrap().unapplied);
    w.clear_log();
    sharing(&w).check().unwrap();
    let again = w.ran("systemctl restart smb");
    println!("実際: もう一度の切断={again} 回");
    assert_eq!(again, 1);
    assert!(!sharing(&w).state().unwrap().unapplied);
}

#[test]
fn ac_0014_26_unmount_disconnects() {
    let (w, share) = real();
    share.with(|s| s.hold_session(PASSWORD));
    w.pool().unmount_for_trial(slot("d3")).unwrap();
    assert_eq!(share.with(Smb::sessions), 0);
}

#[test]
fn ac_0014_15_keeps_other_settings() {
    let w = ready();
    set_password(&w, PASSWORD).unwrap();
    sharing(&w).enable().unwrap();
    let c = conf(&w);
    let backups = fs::read_dir(w.paths().at("/etc/samba")).unwrap().flatten();
    let backups = backups.filter(|e| e.file_name().to_string_lossy().starts_with("smb.conf.kuramori-")).count();
    println!("実際: pool の設定={} 個、バックアップ={backups}", c.matches("[pool]").count());
    assert!(c.contains("[scans]\n   path = /tmp\n") && c.matches("[pool]").count() == 1 && backups >= 1);
}

#[test]
fn ac_0014_16_bad_settings_are_undone() {
    let w = ready();
    let before = conf(&w);
    w.on("testparm", 1, |_| Some(fail(1, "Error loading services.")));
    let e = set_password(&w, PASSWORD).unwrap_err();
    println!("実際: {e}");
    assert!(e.contains("検査") && !sharing(&w).state().unwrap().enabled);
    assert_eq!(conf(&w), before);
}

#[test]
fn ac_0014_17_only_what_is_needed() {
    let w = ready();
    set_password(&w, PASSWORD).unwrap();
    let ran = w.commands();
    let firewall: Vec<&String> = ran.iter().filter(|c| c.starts_with("firewall-cmd") && c.contains("--add")).collect();
    println!("実際: firewall={firewall:?}");
    assert!(!firewall.is_empty() && firewall.iter().all(|c| c.contains("--add-service=samba")));
    assert!(ran.iter().any(|c| c == "setsebool -P samba_share_fusefs on"));
    assert!(!ran.iter().any(|c| c.starts_with("setenforce") || c.contains("--remove") || c.contains("permissive")));
}

#[test]
fn ac_0014_18_admin_files_are_hidden() {
    let (_w, share) = real();
    let files = [".kuramori-register.json", ".kuramori-keep-d1", ".snapraid.content", "snapraid.content"];
    for f in files {
        put(&share, f, "kanri");
    }
    put(&share, "miseru.txt", "x");
    let listed = share.with(|s| s.client(PASSWORD, "ls")).stdout;
    assert!(listed.contains("miseru.txt") && files.iter().all(|f| !listed.contains(f)));
    for f in files {
        let got = client(&share, PASSWORD, &format!("get {f} /tmp/got"));
        client(&share, PASSWORD, &format!("del {f}"));
        println!("実際: {f} を開く={got}");
        assert!(got != 0 && read(&share, f).as_deref() == Some("kanri"));
    }
}

#[test]
fn ac_0014_19_screen_shows_how_to_connect() {
    let w = shared();
    let b = Browser::new(&w);
    let page = b.see("/share");
    println!("実際: {page}");
    for word in ["smb://192.168.1.10/pool", "kuramori", "開くことも、保存もできます"] {
        assert!(page.contains(word), "{word}");
    }
    assert!(!b.get("/share").contains(PASSWORD));
    degrade(&w);
    assert!(b.see("/share").contains("開くことだけができます"));
}

#[test]
fn ac_0014_20_history_and_notice() {
    let w = shared();
    w.on("smbpasswd", 1, |_| Some(fail(1, "failed")));
    assert!(set_password(&w, "atarashii-pass-2").is_err());
    let records = history(&w);
    let notices = format!("{:?}", w.journal().notifications().unwrap());
    println!("実際: {records:?}");
    let ok = OperationOutcome::Succeeded;
    let expected = [("パスワードの設定", ok), ("共有の開始", ok), ("パスワードの変更", OperationOutcome::Failed)];
    assert_eq!(records, expected.map(|(t, o)| (t.to_string(), o)));
    assert!(notices.contains("パスワードの変更") && !notices.contains("atarashii-pass-2"));
}

#[test]
fn ac_0014_21_switch_disconnects_at_once() {
    let w = shared();
    degrade(&w);
    let restarts = w.ran("systemctl restart smb");
    println!("実際: 切断={restarts} 回、(接続できる, 読み取りだけ)={:?}", is_available(&w));
    assert_eq!((restarts, is_available(&w)), (1, (true, true)));
}

#[test]
fn ac_0014_22_tells_the_state_after_a_failure() {
    let w = shared();
    let d3 = degrade(&w);
    w.replug(&d3);
    w.tick();
    // 書き込める状態でのマウントが失敗する。
    w.on("systemd-run", 1, |_| Some(fail(32, "mount failed")));
    let result = w.pool().confirm_return(&[slot("d3")]);
    println!("実際: 切り替え={}、プール={}、接続できる={}", text_of(result.clone()), w.pool_mode(), is_available(&w).0);
    assert!(result.is_err());
    assert_eq!((w.pool_mode(), is_available(&w).0), ("unmounted", false));
}

#[test]
fn ac_0014_23_failure_of_follow_is_logged() {
    let w = shared();
    w.on("testparm", 1, |_| Some(fail(1, "Error loading services.")));
    w.clear_log();
    degrade(&w);
    // 書き換えられなくても、接続中の端末は切断する。
    assert!(w.ran("systemctl restart smb") >= 1);
    let said = w.state().said.join("\n");
    println!("実際: プール={}", w.pool_mode());
    assert!(said.contains("ファイル共有に反映できませんでした"));
}

#[test]
fn ac_0014_27_creates_the_user() {
    let w = ready();
    set_password(&w, PASSWORD).unwrap();
    let made = w.commands().into_iter().find(|c| c.starts_with("useradd")).unwrap();
    println!("実際: {made}");
    assert!(made.contains("--shell /sbin/nologin") && made.ends_with(" kuramori"));
}

#[test]
fn ac_0014_31_lan_only() {
    let (w, share) = real();
    let file = text(&w.paths().at("/etc/samba/smb.conf"));
    let cases = [
        ("192.168.1.20", true),
        ("10.0.0.5", true),
        ("172.16.0.5", true),
        ("fd00::5", true),
        ("fe80::1", true),
        ("203.0.113.5", false),
        ("2001:db8::20", false),
    ];
    for (address, allowed) in cases {
        let out = share.with(|s| s.sh(&format!("testparm -s '{file}' host {address} 2>&1 | grep -i 'connection.*pool'"))).stdout;
        println!("実際: {address} → {}", out.trim());
        assert_eq!(out.starts_with("Allow"), allowed, "{address}");
    }
}

#[test]
fn ac_0002_90_installs_after_consent() {
    kuramori::entry::startup::wire();
    let w = World::built();
    let b = Browser::new(&w);
    let page = b.see("/share");
    println!("実際: {page}");
    assert!(page.contains("samba") && page.contains("policycoreutils"));
    assert_eq!(w.ran("dnf"), 0);
    b.ok("/share/install", &[]);
    let installed = w.state().installed.clone();
    let both = ["samba", "policycoreutils"].map(|p| installed.contains_key(p));
    println!("実際: 了承の後={both:?}");
    assert_eq!(both, [true, true]);
}

#[test]
fn ac_0002_91_not_needed_elsewhere() {
    // 構築。
    let w = World::built();
    // sync。
    assert!(w.sync().is_success());
    // 交換。
    w.unplug(&w.name_of("parity1"));
    w.tick();
    w.replacement().begin(slot("parity1")).unwrap();
    let asked = w.commands().iter().filter(|c| c.contains("samba")).count();
    println!("実際: samba を使うコマンド={asked} 件");
    assert_eq!(asked, 0);
    assert!(!w.state().installed.contains_key("samba"));
}

/// ENV-0008-SAMBA：本物の testparm と smbd が、書いた設定のとおりに動く。
#[test]
fn env_0008_samba_behaves_as_assumed() {
    let (w, share) = real();
    let file = share.with(|s| s.pool()).join("shashin/a.jpg");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "naka").unwrap();
    let before = fs::metadata(&file).unwrap();
    let checked = share.with(|s| s.sh(&format!("testparm -s '{}' 2>&1", text(&w.paths().at("/etc/samba/smb.conf")))));
    let wrong = client(&share, "chigau-pass-1", "ls");
    let mut codes = vec![client(&share, PASSWORD, "del shashin/a.jpg")];
    fs::write(&file, "naka").unwrap();
    codes.push(client(&share, PASSWORD, "del shashin/a.jpg"));
    let trash = share.with(|s| s.pool()).join("ごみ箱/shashin");
    let kept: Vec<_> = fs::read_dir(&trash).unwrap().flatten().map(|e| e.metadata().unwrap()).collect();
    let first = fs::metadata(trash.join("a.jpg")).unwrap();
    println!("実際: testparm={}、違うパスワード={wrong}、削除={codes:?}、ごみ箱={} 件", checked.code, kept.len());
    println!("実際: 更新時刻={} → {}、アクセス時刻={}", before.mtime(), first.mtime(), first.atime());
    assert!(checked.code == 0 && wrong != 0 && codes == [0, 0] && kept.len() == 2);
    assert_eq!((first.mtime(), first.uid()), (before.mtime(), before.uid()));
    assert!(first.atime() >= before.mtime());
}

/// ごみ箱が使えないときは始めない。使えないまま始めると、削除したファイルが完全に消える（INV-0713）。
#[test]
fn refuses_to_start_with_unusable_trash() {
    let file = ready();
    file.disk_write("d2", "ごみ箱", "フォルダではない");
    let link = ready();
    std::os::unix::fs::symlink(link.paths().disk("d1"), link.paths().disk("d2").join("ごみ箱")).unwrap();
    let missing = ready();
    missing.unplug(&missing.name_of("d3"));
    missing.tick();
    let global = ready();
    let conf_path = global.paths().at("/etc/samba/smb.conf");
    let written = format!("[global]\n  Hosts Allow = 0.0.0.0/0\n{}", conf(&global));
    fs::write(&conf_path, written).unwrap();
    for (w, word) in [(&file, "ごみ箱に使えません"), (&link, "ごみ箱に使えません"), (&missing, "d3"), (&global, "hosts allow")] {
        let e = set_password(w, PASSWORD).err().unwrap_or_default();
        println!("実際: {e}");
        assert!(e.contains(word), "{e}");
        assert!(!sharing(w).state().unwrap().enabled && !conf(w).contains("[pool]"));
    }
}

/// 開始が途中で失敗したら、共有を公開したままにしない。
#[test]
fn failed_start_is_not_published() {
    let w = ready();
    w.on("systemctl restart smb", 1, |_| Some(fail(1, "Failed to restart smb.service")));
    let e = set_password(&w, PASSWORD).err().unwrap_or_default();
    println!("実際: {e}、smb.conf に pool={}", conf(&w).contains("[pool]"));
    assert!(!e.is_empty() && !conf(&w).contains("[pool]") && !sharing(&w).state().unwrap().enabled);
}

/// AC-0014-32-INTERRUPTED：開始の途中で電源が切れたら、起動したときに残りの手順を行う。
#[test]
fn ac_0014_32_resumes_an_interrupted_start() {
    let w = ready();
    w.cut_power_at("systemctl enable");
    w.until_power_cut(|| set_password(&w, PASSWORD));
    let before = sharing(&w).state().unwrap();
    // 公開した後に削除されたファイルがあっても、続きを行える。
    w.disk_write("d1", "ごみ箱/a.txt", "x");
    w.clear_log();
    sharing(&w).check().unwrap();
    let after = sharing(&w).state().unwrap();
    let commands = w.commands();
    let enabled = commands.iter().any(|c| c.starts_with("systemctl enable") && c.contains("kuramori-purge.timer"));
    println!("実際: 起動前={before:?}、起動後={after:?}、有効化={enabled}");
    assert!(before.starting && !before.enabled);
    assert!(after.enabled && !after.starting && enabled && conf(&w).contains("[pool]"));
}

/// 開始の途中で [global] に接続元の制限が足されたら、接続を受け付けず、パスワードの変更は切断の印を残す（INV-0703）。
#[test]
fn interrupted_start_does_not_widen_access() {
    let w = ready();
    w.cut_power_at("systemctl enable");
    w.until_power_cut(|| set_password(&w, PASSWORD));
    let path = w.paths().at("/etc/samba/smb.conf");
    fs::write(&path, format!("[global]\n  hosts allow = 0.0.0.0/0\n{}", conf(&w))).unwrap();
    let checked = sharing(&w).check();
    println!("実際: 成功={}、受け付ける={}", checked.is_ok(), conf(&w).contains("available = yes"));
    assert!(checked.is_err() && !conf(&w).contains("available = yes") && !sharing(&w).state().unwrap().enabled);
}
