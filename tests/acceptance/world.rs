//! 試験の環境。HDD・マウント・OS のコマンドの応答をまねる。SnapRAID だけは本物を動かす。
//!
//! 本物の HDD・mkfs・mergerfs・systemd・SMART・SELinux は使っていないので、それらの動きは実機での確認が要る。

use kuramori::foundation::domain::port::{Clock, Cmd, Exec, Output};
use kuramori::foundation::domain::timestamp::Timestamp;
use kuramori::foundation::infrastructure::env::{Env, Paths, Secrets, random_hex, text};
use kuramori::inventory::domain::disk_identity::DiskSlot;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub const GB: u64 = 1_000_000_000;
pub const TB: u64 = 1_000 * GB;

#[derive(Clone, Debug)]
pub struct Smart {
    pub passed: bool,
    pub reallocated: u64,
    pub pending: u64,
    pub uncorrectable: u64,
    pub needs_sat: bool,
    pub readable: bool,
    /// `-d sat` を付けないと、総合判定だけを返す。
    pub verdict_only: bool,
}

impl Default for Smart {
    fn default() -> Self {
        Self { passed: true, reallocated: 0, pending: 0, uncorrectable: 0, needs_sat: false, readable: true, verdict_only: false }
    }
}

#[derive(Clone, Debug)]
pub struct Disk {
    pub name: String,
    pub model: String,
    pub serial: String,
    pub size: u64,
    pub port: String,
    pub speed: u32,
    pub partitioned: bool,
    pub fstype: String,
    pub uuid: String,
    pub label: String,
    pub content: PathBuf,
    pub smart: Smart,
    pub connected: bool,
    pub io_error: bool,
    pub unmountable: bool,
    pub os: bool,
    /// 種類の分からない、2 つ目のパーティションがある。
    pub unknown_part: bool,
    /// 書き込みのあった回数（初期化）。
    pub writes: u32,
}

#[derive(Clone, Debug)]
struct Mounted {
    target: String,
    source: String,
    fstype: String,
    uuid: String,
    options: String,
    branches: Vec<String>,
}

type Reply = Option<Result<Output, String>>;
type Hook = Box<dyn FnMut(&World) -> Reply + Send>;

pub struct State {
    pub disks: Vec<Disk>,
    mounts: Vec<Mounted>,
    pub log: Vec<Cmd>,
    pub mount_options: Vec<String>,
    kernel: Vec<Value>,
    boot: u32,
    pub installed: BTreeMap<String, String>,
    /// 公式の mergerfs のリリースの一覧。
    pub releases: Value,
    /// このアプリのリリースの一覧。
    pub own_releases: Value,
    pub webhook_status: String,
    pub users: BTreeMap<String, u32>,
    pub avc: String,
    /// 有効なタイマーの単位。
    pub timers: BTreeSet<String>,
    pub reboots: u32,
    pub starve: Option<String>,
    pub now: Timestamp,
    pub findmnt_verify_error: Option<String>,
    links: BTreeMap<String, PathBuf>,
    dirs: BTreeSet<String>,
    turn: usize,
    /// 標準出力と標準エラーに出した行（ログ）。
    pub said: Vec<String>,
    hooks: Vec<(String, u32, Hook)>,
    /// HDD の空き（割り当て名ごと）。無ければ 500 GB。
    pub free: BTreeMap<String, u64>,
    /// 画面に出す使用量（割り当て名ごと）。無ければ、ファイルの数から決める。
    pub used: BTreeMap<String, u64>,
    /// `ip -json address show` の応答。
    pub addresses: Value,
}

struct Inner {
    root: PathBuf,
    /// プールの見え方を合わせる処理を、2 つのスレッドで同時に行わない。
    pool: Mutex<()>,
    state: Mutex<State>,
    /// プロセスのメモリ。kuramori か OS を起動し直すと、作り直す。
    secrets: Mutex<Arc<Secrets>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        open_up(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn open_up(at: &Path) {
    let Ok(meta) = fs::symlink_metadata(at) else { return };
    if meta.is_dir() {
        let _ = fs::set_permissions(at, fs::Permissions::from_mode(0o755));
        for e in fs::read_dir(at).into_iter().flatten().flatten() {
            open_up(&e.path());
        }
    }
}

/// 一時的に、モード 000 のフォルダを読めるようにする。書き込みはできないままにする。
struct Readable(Vec<PathBuf>);

impl Readable {
    fn open(under: &Path) -> Self {
        let closed: Vec<PathBuf> = fs::read_dir(under)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.permissions().mode() & 0o777 == 0))
            .collect();
        for p in &closed {
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o555));
        }
        Self(closed)
    }
}

impl Drop for Readable {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o000));
        }
    }
}

#[derive(Clone)]
pub struct World {
    inner: Arc<Inner>,
}

pub fn ok(stdout: impl Into<String>) -> Result<Output, String> {
    Ok(Output { code: 0, stdout: stdout.into(), stderr: String::new() })
}

pub fn fail(code: i32, stderr: impl Into<String>) -> Result<Output, String> {
    Ok(Output { code, stdout: String::new(), stderr: stderr.into() })
}

/// 電源が切れたことにする。`World::survives` で受け止める。
pub struct PowerCut;

impl World {
    /// OS のディスクだけがある環境。
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("kuramori-test-{}", random_hex(8)));
        for d in ["etc", "run", "var/lib", "sys/block", "sys/bus/usb/devices", "dev/disk", "proc/sys/kernel/random", "disks", "srv", "mnt"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::write(root.join("etc/os-release"), "ID=fedora\nVERSION_ID=45\n").unwrap();
        fs::write(root.join("proc/sys/kernel/hostname"), "kura-pi\n").unwrap();
        fs::write(root.join("etc/fstab"), "# 人が書いた行\nUUID=os-root / xfs defaults 0 0\n").unwrap();
        let installed = [("snapraid", "15.0"), ("mergerfs", "2.42.0"), ("xfsprogs", "6.15"), ("smartmontools", "7.5"), ("gdisk", "1.0.10")];
        let state = State {
            disks: vec![],
            mounts: vec![],
            log: vec![],
            mount_options: vec![],
            kernel: vec![],
            boot: 1,
            installed: installed.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            releases: json!([]),
            own_releases: json!([]),
            webhook_status: "204".into(),
            users: [("alice".to_string(), 1000), ("root".to_string(), 0)].into(),
            avc: String::new(),
            timers: BTreeSet::new(),
            reboots: 0,
            starve: None,
            now: Timestamp::parse("2026-12-27T12:00:00+09:00").unwrap(),
            findmnt_verify_error: None,
            links: BTreeMap::new(),
            dirs: BTreeSet::new(),
            turn: 0,
            said: vec![],
            hooks: vec![],
            free: BTreeMap::new(),
            used: BTreeMap::new(),
            addresses: json!([
                {"ifname": "lo", "addr_info": [{"local": "127.0.0.1", "prefixlen": 8}, {"local": "::1", "prefixlen": 128}]},
                {"ifname": "end0", "addr_info": [{"local": "192.168.1.10", "prefixlen": 24}, {"local": "2001:db8:1::10", "prefixlen": 64}]},
            ]),
        };
        let w = Self { inner: Arc::new(Inner { root, pool: Mutex::new(()), state: Mutex::new(state), secrets: Mutex::default() }) };
        w.plug("mmcblk0", "SD", "OS-SERIAL", 64 * GB, "");
        w.with(|s| {
            s.disks[0].os = true;
            s.disks[0].partitioned = true;
            s.disks[0].fstype = "xfs".into();
            s.disks[0].uuid = "os-root".into();
        });
        w.refresh();
        w
    }

    /// 空の HDD が 5 台ある環境。容量は parity1 用 4 TB、d1〜d4 用 3・2・2・1 TB。
    pub fn with_disks() -> Self {
        let w = Self::new();
        for (i, size) in [2 * TB, 4 * TB, TB, 3 * TB, 2 * TB].into_iter().enumerate() {
            w.plug(&format!("sd{}", (b'a' + i as u8) as char), "WD-Blue", &format!("WX{}", 11 + i), size, &format!("2-1.{}", i + 1));
        }
        w
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state())
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn paths(&self) -> Paths {
        Paths::new(self.root())
    }

    pub fn env(&self) -> Env {
        Env { paths: self.paths(), exec: Arc::new(self.clone()), clock: Arc::new(self.clone()), secrets: self.secrets() }
    }

    pub fn secrets(&self) -> Arc<Secrets> {
        self.inner.secrets.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// kuramori のプロセスが終わった。
    pub fn forget_memory(&self) {
        *self.inner.secrets.lock().unwrap_or_else(|e| e.into_inner()) = Arc::default();
    }

    /// 共有のソフトを入れ、SELinux と firewalld がある状態にする。
    pub fn samba(&self) {
        self.with(|s| {
            s.installed.insert("samba".into(), "4.23".into());
            s.installed.insert("policycoreutils".into(), "3.9".into());
        });
        let conf = self.paths().at("/etc/samba/smb.conf");
        fs::create_dir_all(conf.parent().unwrap()).unwrap();
        if !conf.exists() {
            fs::write(conf, "[global]\n   security = user\n\n[scans]\n   path = /tmp\n").unwrap();
        }
    }

    pub fn advance(&self, seconds: i64) {
        self.with(|s| s.now = s.now.plus_seconds(seconds));
    }

    // ---- HDD ----

    pub fn plug(&self, name: &str, model: &str, serial: &str, size: u64, port: &str) {
        let content = self.root().join("disks").join(random_hex(6));
        fs::create_dir_all(&content).unwrap();
        self.with(|s| {
            s.disks.push(Disk {
                name: name.into(),
                model: model.into(),
                serial: serial.into(),
                size,
                port: port.into(),
                speed: 5000,
                partitioned: false,
                fstype: String::new(),
                uuid: String::new(),
                label: String::new(),
                content,
                smart: Smart::default(),
                connected: true,
                io_error: false,
                unmountable: false,
                os: false,
                unknown_part: false,
                writes: 0,
            })
        });
        self.refresh();
    }

    /// 既にファイルシステムとファイルがある HDD にする。
    pub fn fill(&self, name: &str, files: &[(&str, &str)]) {
        self.edit(name, |d| {
            d.partitioned = true;
            d.fstype = "xfs".into();
            d.uuid = format!("0000-{}", random_hex(4));
        });
        let content = self.disk(name).content;
        for (path, data) in files {
            let to = content.join(path);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, data).unwrap();
        }
        self.refresh();
    }

    pub fn disk(&self, name: &str) -> Disk {
        self.state().disks.iter().find(|d| d.name == name).cloned().unwrap_or_else(|| panic!("{name} が無い"))
    }

    pub fn edit(&self, name: &str, f: impl FnOnce(&mut Disk)) {
        self.with(|s| f(s.disks.iter_mut().find(|d| d.name == name).unwrap()));
        self.refresh();
    }

    /// 割り当て名の HDD の名前（sdb など）。
    pub fn name_of(&self, slot: &str) -> String {
        let uuid = self.uuid_of(slot);
        self.state().disks.iter().find(|d| d.uuid == uuid).map(|d| d.name.clone()).unwrap_or_else(|| panic!("{slot} の HDD が無い"))
    }

    pub fn uuid_of(&self, slot: &str) -> String {
        let register = kuramori::inventory::application::inventory::Inventory::new(self.env()).register().unwrap().unwrap();
        register.disks[&DiskSlot::parse(slot).unwrap()].uuid.clone()
    }

    /// USB から外れた。マウントも無くなる。
    pub fn unplug(&self, name: &str) {
        let targets: Vec<String> = {
            let s = self.state();
            let d = s.disks.iter().find(|d| d.name == name).unwrap();
            s.mounts.iter().filter(|m| m.uuid == d.uuid && !d.uuid.is_empty()).map(|m| m.target.clone()).collect()
        };
        for t in targets {
            self.detach_mount(&t);
        }
        self.edit(name, |d| d.connected = false);
    }

    /// 割り当て名の場所に、別の UUID の HDD がマウントされていることにする。
    pub fn swap_uuid(&self, slot: &str) {
        let target = self.mount_point(slot);
        self.with(|s| s.mounts.iter_mut().find(|m| m.target == target).unwrap().uuid = "other-uuid".into());
    }

    pub fn replug(&self, name: &str) {
        self.edit(name, |d| {
            d.connected = true;
            d.io_error = false;
        });
    }

    /// sysfs と /dev/disk を、いまの HDD に合わせる。
    fn refresh(&self) {
        let disks = self.state().disks.clone();
        let root = self.root();
        for folder in ["sys/block", "sys/bus/usb/devices", "dev/disk/by-id", "dev/disk/by-uuid"] {
            let _ = fs::remove_dir_all(root.join(folder));
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for d in &disks {
            let _ = fs::remove_file(root.join("dev").join(&d.name));
        }
        for d in disks.iter().filter(|d| d.connected) {
            fs::write(root.join("dev").join(&d.name), "").unwrap();
            let port = if d.port.is_empty() { "mmc0".to_string() } else { format!("usb2/2-1/{}/host0", d.port) };
            symlink(format!("../devices/platform/{port}/block/{}", d.name), root.join("sys/block").join(&d.name)).unwrap();
            if !d.port.is_empty() {
                fs::create_dir_all(root.join("sys/bus/usb/devices").join(&d.port)).unwrap();
                fs::write(root.join("sys/bus/usb/devices").join(&d.port).join("speed"), format!("{}\n", d.speed)).unwrap();
            }
            let id = format!("usb-{}_{}-{}", d.model, d.serial, d.port);
            symlink(format!("../../{}", d.name), root.join("dev/disk/by-id").join(id)).unwrap();
            if !d.uuid.is_empty() {
                let _ = symlink(format!("../../{}", d.name), root.join("dev/disk/by-uuid").join(&d.uuid));
            }
        }
        let boot = self.boot_id();
        fs::write(root.join("proc/sys/kernel/random/boot_id"), boot).unwrap();
    }

    fn boot_id(&self) -> String {
        format!("{:032x}", self.state().boot)
    }

    /// カーネルのログに 1 件加える。
    pub fn kernel(&self, message: &str) {
        let at = self.state().now;
        self.kernel_at(message, &at);
    }

    pub fn kernel_at(&self, message: &str, at: &Timestamp) {
        let epoch = Timestamp::parse("1970-01-01T00:00:00+00:00").unwrap();
        let boot = self.boot_id();
        self.with(|s| {
            let n = s.kernel.len() + 1;
            s.kernel.push(json!({
                "MESSAGE": message, "_BOOT_ID": boot, "__CURSOR": format!("c{n}"),
                "__REALTIME_TIMESTAMP": (at.seconds_since(&epoch) * 1_000_000).to_string(),
            }))
        });
    }

    /// HDD のファイルとラベル・UUID をまとめたハッシュ値。1 バイトでも変われば変わる。
    pub fn fingerprint(&self, name: &str) -> String {
        let d = self.disk(name);
        let mut h = Sha256::new();
        h.update(format!("{}{}{}{}{}", d.partitioned, d.fstype, d.uuid, d.label, d.writes));
        for (path, hash) in tree(&d.content) {
            h.update(path);
            h.update(hash);
        }
        hex(&h.finalize())
    }

    // ---- コマンドの記録と、割り込み ----

    /// sync と scrub のタイマーを有効にする。
    pub fn enable_timers(&self) {
        self.with(|s| s.timers.extend(kuramori::protection::infrastructure::system::TIMERS.map(String::from)));
    }

    pub fn commands(&self) -> Vec<String> {
        self.state().log.iter().map(Cmd::line).collect()
    }

    pub fn ran(&self, part: &str) -> usize {
        self.commands().iter().filter(|c| c.contains(part)).count()
    }

    pub fn clear_log(&self) {
        self.with(|s| s.log.clear());
    }

    /// `part` を含むコマンドの `times` 回まで、応答を替えるか、割り込む。None を返せば、そのまま実行する。
    pub fn on(&self, part: &str, times: u32, f: impl FnMut(&World) -> Reply + Send + 'static) {
        self.with(|s| s.hooks.push((part.to_string(), times, Box::new(f))));
    }

    pub fn clear_hooks(&self) {
        self.with(|s| s.hooks.clear());
    }

    /// 実行中の sync のコマンド。
    fn running_sync(&self) -> Cmd {
        self.state().log.iter().rev().find(|c| c.args.last().is_some_and(|a| a == "sync")).cloned().expect("実行中の sync がある")
    }

    /// 実行中の sync を、パリティを書いた後で止めた状態にする。`on` の中で呼ぶ。
    /// 書きかけは、SnapRAID の試験用の指定で、本物の SnapRAID に作らせる。
    pub fn stopped_midway(&self) -> Reply {
        let cmd = self.running_sync();
        assert!(cmd.stop_file.as_ref().is_some_and(|f| f.exists()), "中止の印で止める指定が無い");
        self.run_until_saved();
        Some(Err("中止の指示があったので、snapraid を止めました".into()))
    }

    /// 実行中の sync を、記録を保存した直後に打ち切る。`on` の中で呼ぶ。
    pub fn run_until_saved(&self) {
        let mut cmd = self.running_sync();
        cmd.args.insert(0, "--test-kill-after-sync".into());
        let code = self.answer(&cmd).map(|o| o.code);
        println!("実際: 途中で打ち切った sync の終了コード={code:?}");
    }

    pub fn cut_power_at(&self, part: &str) {
        self.on(part, 1, |_| std::panic::panic_any(PowerCut));
    }

    /// 電源が切れるまで動かし、切れたら OS を起動し直す。
    pub fn until_power_cut<T>(&self, f: impl FnOnce() -> T) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        assert!(result.is_err_and(|e| e.is::<PowerCut>()), "電源が切れるところまで進まなかった");
        self.reboot();
    }

    /// プロセスだけが強制終了されるまで動かす。OS は動き続ける。
    pub fn until_killed<T>(&self, f: impl FnOnce() -> T) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        assert!(result.is_err_and(|e| e.is::<PowerCut>()), "強制終了するところまで進まなかった");
    }

    /// 次の snapraid のコマンドに、決めたログと終了コードを返させる。
    pub fn fake_snapraid(&self, command: &str, code: i32, log: &str) {
        let log = log.to_string();
        self.on(&format!(".log {command}"), 1, move |w| {
            let args = w.state().log.last().unwrap().args.clone();
            let at = args.iter().position(|a| a == "-l").unwrap();
            fs::write(&args[at + 1], &log).unwrap();
            Some(Ok(Output { code, stdout: String::new(), stderr: String::new() }))
        });
    }

    /// OS を起動し直す。fstab のとおりにマウントする。
    pub fn reboot(&self) {
        let targets: Vec<String> = self.state().mounts.iter().map(|m| m.target.clone()).rev().collect();
        for t in targets {
            self.detach_mount(&t);
        }
        self.with(|s| {
            s.boot += 1;
            s.reboots += 1;
        });
        self.forget_memory();
        let _ = fs::remove_dir_all(self.root().join("run"));
        fs::create_dir_all(self.root().join("run")).unwrap();
        self.refresh();
        for row in self.fstab_rows().iter().filter(|r| r[2] == "xfs" && r[1] != "/") {
            let _ = self.mount_row(row);
        }
        for row in self.fstab_rows().iter().filter(|r| r[2] == "mergerfs") {
            let ready = row[3].split(',').filter_map(|o| o.strip_prefix("x-systemd.requires-mounts-for=")).all(|m| self.is_mounted(m));
            if ready {
                let _ = self.mount_row(row);
            }
        }
    }

    /// 画面に示した端末の手順を、sudo を外して順に実行する。
    pub fn shell(&self, commands: &[String]) {
        for line in commands {
            let line = line.strip_prefix("sudo ").unwrap_or(line);
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[0] {
                "mount" | "umount" => {
                    let out = self.run(&Cmd::new(words[0], &words[1..])).unwrap();
                    assert!(out.ok(), "{line}: {}", out.stderr);
                }
                "systemctl" => {
                    if matches!(words[1], "restart" | "start") {
                        self.start_service();
                    }
                }
                _ => {
                    let status = std::process::Command::new("sh").args(["-c", line]).status().unwrap();
                    assert!(status.success(), "{line}");
                }
            }
        }
    }

    /// サービスの起動と、最初の 1 回の処理。
    pub fn start_service(&self) -> Vec<String> {
        self.forget_memory();
        let mut problems = kuramori::entry::startup::recover(&self.env());
        problems.extend(kuramori::entry::startup::Ticker::default().tick(&self.env()));
        problems.into_iter().map(|p| p.to_string()).collect()
    }

    // ---- マウント ----

    pub fn is_mounted(&self, target: &str) -> bool {
        self.state().mounts.iter().any(|m| m.target == target)
    }

    pub fn mount_point(&self, slot: &str) -> String {
        text(&self.paths().disk(slot))
    }

    pub fn pool_mode(&self) -> &'static str {
        let pool = text(&self.paths().pool());
        match self.state().mounts.iter().find(|m| m.target == pool) {
            None => "unmounted",
            Some(m) if m.options.split(',').any(|o| o == "ro") => "ro",
            Some(_) => "rw",
        }
    }

    pub fn pool_branches(&self) -> Vec<String> {
        let pool = text(&self.paths().pool());
        let s = self.state();
        let names = |m: &Mounted| m.branches.iter().map(|b| b.rsplit('/').next().unwrap().to_string()).collect();
        s.mounts.iter().find(|m| m.target == pool).map(names).unwrap_or_default()
    }

    fn fstab_rows(&self) -> Vec<Vec<String>> {
        let text = fs::read_to_string(self.paths().fstab()).unwrap_or_default();
        let rows = text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty());
        rows.map(|l| l.split_whitespace().map(String::from).collect()).collect()
    }

    fn mount_row(&self, row: &[String]) -> Result<Output, String> {
        if row[2] == "mergerfs" { self.attach_pool(&row[0], &row[1], &row[3]) } else { self.attach_disk(&row[0], &row[1], &row[3]) }
    }

    fn attach_disk(&self, source: &str, target: &str, options: &str) -> Result<Output, String> {
        let found = {
            let s = self.state();
            s.disks
                .iter()
                .find(|d| match source.strip_prefix("UUID=") {
                    Some(u) => d.uuid == u,
                    None => source == format!("/dev/{}1", d.name) || source == format!("/dev/{}", d.name),
                })
                .filter(|d| d.connected && !d.unmountable && !d.fstype.is_empty())
                .cloned()
        };
        let Some(d) = found else { return fail(32, format!("mount: {target}: can't find {source}.")) };
        let mode = if options.split(',').any(|o| o == "ro") { "ro" } else { "rw" };
        // 同じファイルシステムを、読み書きの違う状態では重ねてマウントできない。
        if self.state().mounts.iter().any(|m| m.uuid == d.uuid && !m.options.starts_with(mode)) {
            return fail(32, format!("mount: {target}: {source} already mounted or mount point busy."));
        }
        self.put_link(target, &d.content);
        self.with(|s| {
            s.mount_options.push(options.to_string());
            s.mounts.push(Mounted {
                target: target.into(),
                source: format!("/dev/{}1", d.name),
                fstype: d.fstype.clone(),
                uuid: d.uuid.clone(),
                options: format!("{mode},noatime"),
                branches: vec![],
            })
        });
        ok("")
    }

    fn put_link(&self, target: &str, content: &Path) {
        fs::rename(target, format!("{target}.under")).unwrap_or_else(|e| panic!("{target} が無い: {e}"));
        symlink(content, target).unwrap();
    }

    fn attach_pool(&self, branches: &str, target: &str, options: &str) -> Result<Output, String> {
        let branches: Vec<String> = branches.split(':').map(String::from).collect();
        if branches.iter().any(|b| !self.is_mounted(b)) && !options.split(',').any(|o| o == "ro") {
            return fail(1, "mergerfs: branches not mounted within timeout");
        }
        fs::rename(target, format!("{target}.under")).unwrap();
        fs::create_dir(target).unwrap();
        let mode = if options.split(',').any(|o| o == "ro") { "ro" } else { "rw" };
        self.with(|s| {
            s.links.clear();
            s.dirs.clear();
            s.mounts.push(Mounted {
                target: target.into(),
                source: "pool".into(),
                fstype: "fuse.mergerfs".into(),
                uuid: String::new(),
                options: format!("{mode},nosuid"),
                branches,
            })
        });
        self.sync_pool();
        ok("")
    }

    fn detach_mount(&self, target: &str) -> bool {
        self.sync_pool();
        let Some(m) = self.with(|s| s.mounts.iter().rposition(|m| m.target == target).map(|i| s.mounts.remove(i))) else {
            return false;
        };
        if m.branches.is_empty() {
            let _ = fs::remove_file(target);
        } else {
            open_up(Path::new(target));
            let _ = fs::remove_dir_all(target);
        }
        fs::rename(format!("{target}.under"), target).unwrap();
        true
    }

    /// プールの見え方と、各 HDD のファイルを合わせる。新しいファイルは、HDD へ順に振り分ける。
    pub fn sync_pool(&self) {
        let _gate = self.inner.pool.lock().unwrap_or_else(|e| e.into_inner());
        let pool = self.paths().pool();
        let found = self.state().mounts.iter().find(|m| m.target == text(&pool)).cloned();
        let Some(m) = found else { return };
        let read_only = m.options.split(',').any(|o| o == "ro");
        open_up(&pool);
        let (links, dirs) = self.with(|s| (std::mem::take(&mut s.links), std::mem::take(&mut s.dirs)));
        for (rel, at) in &links {
            if fs::symlink_metadata(pool.join(rel)).is_err() {
                let _ = fs::remove_file(at);
            }
        }
        for dir in dirs.iter().rev().filter(|d| !pool.join(d).exists()) {
            for b in &m.branches {
                let _ = fs::remove_dir(Path::new(b).join(dir));
            }
        }
        // HDD の側で消えたフォルダは、プールにも見せない。
        for at in links.keys().map(|rel| pool.join(rel)).filter(|at| at.is_symlink() && fs::metadata(at).is_err()) {
            let _ = fs::remove_file(at);
        }
        for dir in dirs.iter().rev().filter(|d| !m.branches.iter().any(|b| Path::new(b).join(d).exists())) {
            let _ = fs::remove_dir(pool.join(dir));
        }
        let mut seen = vec![];
        walk(&pool, &pool, &mut seen);
        for (rel, meta) in &seen {
            let at = pool.join(rel);
            if meta.is_file() {
                let branch = self.with(|s| {
                    let open: Vec<&String> = m.branches.iter().filter(|b| s.starve.as_ref().is_none_or(|x| !b.ends_with(x.as_str()))).collect();
                    s.turn += 1;
                    open[s.turn % open.len()].clone()
                });
                let to = Path::new(&branch).join(rel);
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::copy(&at, &to).unwrap();
                let time = meta.modified().unwrap();
                fs::File::options().write(true).open(&to).unwrap().set_modified(time).unwrap();
                fs::remove_file(&at).unwrap();
            } else if meta.is_symlink() && fs::metadata(&at).is_err() {
                fs::remove_file(&at).unwrap();
            } else if meta.is_dir() && !m.branches.iter().any(|b| Path::new(b).join(rel).exists()) {
                let _ = fs::create_dir_all(Path::new(&m.branches[0]).join(rel));
            }
        }
        let (mut links, mut dirs) = (BTreeMap::new(), BTreeSet::new());
        for b in &m.branches {
            let mut here = vec![];
            walk(Path::new(b), Path::new(b), &mut here);
            for (rel, meta) in here {
                let at = pool.join(&rel);
                if meta.is_dir() {
                    fs::create_dir_all(&at).unwrap();
                    dirs.insert(rel);
                } else {
                    if fs::symlink_metadata(&at).is_err() {
                        symlink(Path::new(b).join(&rel), &at).unwrap();
                    }
                    links.entry(rel.clone()).or_insert_with(|| Path::new(b).join(rel));
                }
            }
        }
        if read_only {
            for d in dirs.iter().rev() {
                let _ = fs::set_permissions(pool.join(d), fs::Permissions::from_mode(0o555));
            }
            let _ = fs::set_permissions(&pool, fs::Permissions::from_mode(0o555));
        }
        self.with(|s| {
            s.links = links;
            s.dirs = dirs;
        });
    }

    /// 人がプールに書く。
    pub fn pool_write(&self, rel: &str, data: impl AsRef<[u8]>) -> std::io::Result<()> {
        self.sync_pool();
        let at = self.paths().pool().join(rel);
        fs::create_dir_all(at.parent().unwrap())?;
        let written = fs::write(at, data);
        self.sync_pool();
        written
    }

    pub fn pool_hash(&self, rel: &str) -> Option<String> {
        self.sync_pool();
        fs::read(self.paths().pool().join(rel)).ok().map(|b| hex(&Sha256::digest(b)))
    }

    /// 決まった HDD に直接書く。
    pub fn disk_write(&self, slot: &str, rel: &str, data: impl AsRef<[u8]>) {
        let at = self.paths().disk(slot).join(rel);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, data).unwrap();
        self.sync_pool();
    }

    pub fn disk_hashes(&self, slot: &str) -> Vec<(String, String)> {
        let kept = |(p, _): &(String, String)| !p.starts_with(".snapraid") && !p.starts_with(".kuramori-register");
        tree(&self.paths().disk(slot)).into_iter().filter(kept).collect()
    }

    // ---- コマンド ----

    fn answer(&self, cmd: &Cmd) -> Result<Output, String> {
        let a: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        let last = a.last().copied().unwrap_or_default();
        match cmd.program.as_str() {
            "lsblk" => ok(self.lsblk().to_string()),
            "wipefs" if a.contains(&"--no-act") => {
                let d = self.by_device(last);
                ok(if d.partitioned || !d.fstype.is_empty() { "gpt\n" } else { "" })
            }
            "wipefs" => self.erase(last, false),
            "sgdisk" => self.erase(last, a.iter().any(|x| x.starts_with("--new"))),
            "mkfs.xfs" => {
                let name = self.by_device(last).name;
                let uuid = a.iter().find_map(|x| x.strip_prefix("uuid=")).unwrap().to_string();
                let label = a[a.iter().position(|x| *x == "-L").unwrap() + 1].to_string();
                self.edit(&name, |d| {
                    d.fstype = "xfs".into();
                    d.uuid = uuid;
                    d.label = label;
                    d.writes += 1;
                });
                ok("")
            }
            "df" if a.contains(&"--output=avail") => {
                let slot = last.rsplit('/').next().unwrap();
                ok(format!("Avail\n{}\n", self.state().free.get(slot).copied().unwrap_or(500 * GB)))
            }
            "df" if a.contains(&"--output=size,used") => {
                let slot = last.rsplit('/').next().unwrap();
                let size = self.state().mounts.iter().find(|m| m.target == last).map(|m| m.uuid.clone());
                let size = self.state().disks.iter().find(|d| Some(&d.uuid) == size.as_ref()).map_or(0, |d| d.size);
                let used = self.state().used.get(slot).copied().unwrap_or(tree(Path::new(last)).len() as u64 * 1000);
                ok(format!("Size Used\n{size} {used}\n"))
            }
            "ip" => ok(self.state().addresses.to_string()),
            "df" => ok(format!("Used\n{}\n", tree(Path::new(last)).len() * 1000)),
            "mount" => self.mount(&a),
            "systemd-run" => {
                let at = a.iter().position(|x| *x == "--").unwrap();
                self.answer(&Cmd::new(a[at + 1], &a[at + 2..]))
            }
            "umount" => {
                if self.detach_mount(last) { ok("") } else { fail(32, format!("umount: {last}: not mounted.")) }
            }
            "findmnt" if a.contains(&"--verify") => {
                let error = self.state().findmnt_verify_error.clone();
                if let Some(e) = error {
                    fail(1, e)
                } else {
                    // 本物は、nofail を付けていても、つながっていない HDD を誤りとする（util-linux 2.42.4 で確認）。
                    let tab = fs::read_to_string(last).unwrap_or_default();
                    let here: Vec<String> = self.state().disks.iter().filter(|d| d.connected).map(|d| d.uuid.clone()).collect();
                    let lost: Vec<String> = tab
                        .lines()
                        .filter_map(|l| l.strip_prefix("UUID=")?.split_whitespace().next())
                        .filter(|u| !here.iter().any(|h| h == u))
                        .map(|u| format!("   [E] unreachable on boot required source: UUID={u}\n"))
                        .collect();
                    if lost.is_empty() {
                        ok("Success, no errors or warnings detected")
                    } else {
                        Ok(Output { code: 1, stdout: format!("{}\n0 parse errors, {} errors, 0 warnings\n", lost.concat(), lost.len()), stderr: String::new() })
                    }
                }
            }
            "findmnt" => {
                let row = |m: &Mounted| {
                    json!({"target": m.target, "source": m.source, "fstype": m.fstype,
                           "uuid": if m.uuid.is_empty() { Value::Null } else { json!(m.uuid) }, "options": m.options})
                };
                let mut rows = vec![json!({"target": "/", "source": "/dev/mmcblk0p1", "fstype": "xfs", "uuid": "os-root", "options": "rw"})];
                rows.extend(self.state().mounts.iter().map(row));
                ok(json!({ "filesystems": rows }).to_string())
            }
            "dd" => {
                let d = self.by_device(a[0].trim_start_matches("if="));
                if d.connected && !d.io_error { ok("") } else { fail(1, "dd: Input/output error") }
            }
            "ls" => {
                let uuid = self.state().mounts.iter().find(|m| m.target == last).map(|m| m.uuid.clone()).unwrap_or_default();
                let bad = self.state().disks.iter().any(|d| d.uuid == uuid && d.io_error);
                if bad { fail(2, "ls: Input/output error") } else { ok("") }
            }
            "smartctl" => self.smartctl(last, a.contains(&"sat")),
            "journalctl" => self.journalctl(&a),
            "rpm" => match self.state().installed.get(last) {
                Some(v) => ok(v.clone()),
                None => fail(1, format!("package {last} is not installed")),
            },
            "dnf" => {
                self.with(|s| {
                    for p in &a[2..] {
                        let name = if p.contains("mergerfs") { "mergerfs" } else { p };
                        s.installed.insert(name.into(), "99.0".into());
                    }
                });
                ok("Complete!")
            }
            "uname" => ok("aarch64\n"),
            "testparm" | "smbpasswd" | "setsebool" | "firewall-cmd" => ok(""),
            "getenforce" => ok("Enforcing\n"),
            "useradd" => {
                self.with(|s| s.users.insert(last.to_string(), 990));
                ok("")
            }
            "getent" => match self.state().users.get(last) {
                Some(uid) => ok(format!("{last}:x:{uid}:{uid}::/home/{last}:/bin/bash\n")),
                None => fail(2, ""),
            },
            "stat" => ok("alice\n"),
            "curl" if cmd.stdin.is_some() => ok(self.state().webhook_status.clone()),
            "curl" if a.contains(&"--output") => {
                fs::write(last, b"rpm").unwrap();
                ok("")
            }
            "curl" if last.contains("/repos/perorin0418/kuramori/") => ok(self.state().own_releases.to_string()),
            "curl" => ok(self.state().releases.to_string()),
            "ausearch" => {
                let avc = self.state().avc.clone();
                if avc.is_empty() { fail(1, "<no matches>") } else { ok(avc) }
            }
            "systemctl" => {
                let timers = a.iter().filter(|u| u.ends_with(".timer")).map(|u| u.to_string());
                if a.contains(&"enable") {
                    self.with(|s| s.timers.extend(timers));
                } else if a.contains(&"disable") {
                    let gone: Vec<String> = timers.collect();
                    self.with(|s| s.timers.retain(|t| !gone.contains(t)));
                }
                if a.contains(&"list-timers") {
                    return ok(json!([{"unit": "kuramori-sync.timer", "next": 1_798_394_400_000_000u64},
                                     {"unit": "kuramori-scrub.timer", "next": 1_798_945_200_000_000u64}]).to_string());
                }
                ok("")
            }
            "snapraid" => {
                // kuramori は root で SnapRAID を動かすので、マウントしていないフォルダ（モード 000）も調べられる。
                let _root = Readable::open(&self.paths().at("/mnt/disks"));
                let out = std::process::Command::new(snapraid())
                    .arg("--test-skip-device")
                    // 既定では HDD での物理的な並び順でパリティに割り当てるので、同じ位置に来るファイルが環境で変わる。
                    .arg("--test-force-order-alpha")
                    .args(&cmd.args)
                    .output()
                    .map_err(|e| e.to_string())?;
                Ok(Output {
                    code: out.status.code().unwrap_or(-1),
                    stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                })
            }
            "chattr" | "udevadm" | "chown" | "chmod" | "sync" => ok(""),
            other => panic!("代役の無いコマンド: {other} {a:?}"),
        }
    }

    fn by_device(&self, device: &str) -> Disk {
        let name = device.trim_start_matches("/dev/");
        let s = self.state();
        s.disks
            .iter()
            .find(|d| d.connected && (d.name == name || format!("{}1", d.name) == name || format!("{}p1", d.name) == name))
            .or_else(|| s.disks.iter().find(|d| format!("{}1", d.name) == name))
            .cloned()
            .unwrap_or_else(|| panic!("{device} が無い"))
    }

    fn erase(&self, device: &str, partition: bool) -> Result<Output, String> {
        let d = self.by_device(device);
        if !d.connected {
            return fail(2, "No such device");
        }
        assert!(!d.os, "OS のディスクに書き込もうとした");
        let content = self.root().join("disks").join(random_hex(6));
        fs::create_dir_all(&content).unwrap();
        self.edit(&d.name, |d| {
            d.partitioned = partition;
            d.fstype.clear();
            d.uuid.clear();
            d.label.clear();
            d.content = content;
            d.writes += 1;
        });
        ok("")
    }

    fn mount(&self, a: &[&str]) -> Result<Output, String> {
        if a.len() == 1 {
            let row = self.fstab_rows().into_iter().find(|r| r[1] == a[0]);
            return match row {
                Some(r) => self.mount_row(&r),
                None => fail(1, format!("mount: {}: can't find in /etc/fstab.", a[0])),
            };
        }
        let after = |flag: &str| a.iter().position(|x| *x == flag).map(|i| a[i + 1]).unwrap_or_default();
        let (source, target) = (a[a.len() - 2], a[a.len() - 1]);
        if after("-t") == "mergerfs" { self.attach_pool(source, target, after("-o")) } else { self.attach_disk(source, target, after("-o")) }
    }

    fn lsblk(&self) -> Value {
        let s = self.state();
        let mounts_of = |d: &Disk| -> Vec<Value> {
            if d.os {
                return vec![json!("/")];
            }
            let mine = s.mounts.iter().filter(|m| m.source == format!("/dev/{}1", d.name) && m.uuid == d.uuid);
            let found: Vec<Value> = mine.map(|m| json!(m.target)).collect();
            if found.is_empty() { vec![Value::Null] } else { found }
        };
        let fs = |v: &str| if v.is_empty() { Value::Null } else { json!(v) };
        let rows: Vec<Value> = s
            .disks
            .iter()
            .filter(|d| d.connected)
            .map(|d| {
                let mut row = json!({"name": d.name, "path": format!("/dev/{}", d.name), "size": d.size, "type": "disk",
                    "fstype": null, "uuid": null, "model": d.model, "serial": fs(&d.serial), "mountpoints": [null]});
                if d.partitioned {
                    row["children"] = json!([{"name": format!("{}1", d.name), "path": format!("/dev/{}1", d.name), "size": d.size,
                        "type": "part", "fstype": fs(&d.fstype), "uuid": fs(&d.uuid), "model": null, "serial": null,
                        "mountpoints": mounts_of(d)}]);
                    if d.unknown_part {
                        row["children"].as_array_mut().unwrap().push(json!({"name": format!("{}2", d.name),
                            "path": format!("/dev/{}2", d.name), "size": GB, "type": "part", "fstype": null, "uuid": null,
                            "model": null, "serial": null, "mountpoints": [null]}));
                    }
                }
                row
            })
            .collect();
        json!({ "blockdevices": rows })
    }

    fn smartctl(&self, device: &str, sat: bool) -> Result<Output, String> {
        let m = self.by_device(device).smart;
        if !m.readable || (m.needs_sat && !sat) {
            return Ok(Output { code: 2, stdout: json!({"smartctl": {"exit_status": 2}}).to_string(), stderr: String::new() });
        }
        if m.verdict_only && !sat {
            return ok(json!({"smart_status": {"passed": m.passed}}).to_string());
        }
        let row = |id: u64, v: u64| json!({"id": id, "raw": {"value": v}});
        ok(json!({"smart_status": {"passed": m.passed},
            "ata_smart_attributes": {"table": [row(5, m.reallocated), row(197, m.pending), row(198, m.uncorrectable)]}})
        .to_string())
    }

    fn journalctl(&self, a: &[&str]) -> Result<Output, String> {
        let boot = self.boot_id();
        let s = self.state();
        let mut rows: Vec<&Value> = s.kernel.iter().collect();
        if a.contains(&"--boot") {
            rows.retain(|r| r["_BOOT_ID"] == boot.as_str());
        }
        if let Some(c) = a.iter().find_map(|x| x.strip_prefix("--after-cursor=")) {
            let at = rows.iter().position(|r| r["__CURSOR"] == c).map(|i| i + 1).unwrap_or(0);
            rows.drain(..at);
        }
        if a.contains(&"--lines=1") {
            rows = rows.into_iter().rev().take(1).collect();
        }
        ok(rows.iter().map(|r| r.to_string() + "\n").collect::<String>())
    }
}

impl World {
    /// `line` に合う割り込みを 1 つ呼ぶ。応答を替えるなら、それを返す。
    fn interrupt(&self, line: &str) -> Option<Reply> {
        // 割り込みの中で World を使えるように、いったん取り出してから呼ぶ。
        let taken = self.with(|s| {
            let i = s.hooks.iter().position(|(part, times, _)| *times > 0 && line.contains(part.as_str()))?;
            Some(s.hooks.remove(i))
        });
        let (part, times, mut hook) = taken?;
        let reply = hook(self);
        if times > 1 {
            self.with(|s| s.hooks.insert(0, (part, times - 1, hook)));
        }
        Some(reply)
    }
}

impl Exec for World {
    fn copied(&self, temporary: &Path) {
        self.sync_pool();
        self.interrupt(&format!("copied {}", temporary.display()));
        self.sync_pool();
    }

    fn say(&self, line: &str, _warning: bool) {
        println!("{line}");
        self.with(|s| s.said.push(line.to_string()));
    }

    fn run(&self, cmd: &Cmd) -> Result<Output, String> {
        self.sync_pool();
        let line = cmd.line();
        self.with(|s| s.log.push(cmd.clone()));
        if let Some(Some(r)) = self.interrupt(&line) {
            return r;
        }
        let result = self.answer(cmd);
        self.sync_pool();
        result
    }
}

impl Clock for World {
    fn now(&self) -> Timestamp {
        self.state().now
    }
    fn sleep(&self, seconds: u64) {
        self.advance(seconds as i64);
    }
}

/// 本物の SnapRAID。KURAMORI_TEST_SNAPRAID、.tools/snapraid、PATH の順に探す。
fn snapraid() -> PathBuf {
    let local = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tools/snapraid");
    match std::env::var_os("KURAMORI_TEST_SNAPRAID") {
        Some(p) => p.into(),
        None if local.exists() => local,
        None => "snapraid".into(),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn walk(base: &Path, at: &Path, out: &mut Vec<(String, fs::Metadata)>) {
    let mut entries: Vec<_> = fs::read_dir(at).into_iter().flatten().flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        // 検索の権限が無いフォルダの中は、情報を読めない。
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        let dir = meta.is_dir();
        out.push((text(p.strip_prefix(base).unwrap()), meta));
        if dir {
            walk(base, &p, out);
        }
    }
}

/// フォルダの中の、すべてのファイルのパスとハッシュ値。
pub fn tree(at: &Path) -> Vec<(String, String)> {
    let mut all = vec![];
    walk(at, at, &mut all);
    all.into_iter()
        .filter(|(_, m)| !m.is_dir())
        .map(|(p, _)| (p.clone(), hex(&Sha256::digest(fs::read(at.join(&p)).unwrap_or_default()))))
        .collect()
}
