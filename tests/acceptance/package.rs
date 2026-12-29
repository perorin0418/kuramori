//! RPM の導入と更新。本物の rpm・systemctl・firewall-offline-cmd を、展開した Fedora の中で動かす。
//!
//! systemd と firewalld のデーモンは動いていない。動いているときの動きは、実機での確認が要る。

use crate::world::{World, tree};
use kuramori::foundation::infrastructure::env::random_hex;
use kuramori::protection::domain::change_limit::ChangeLimit;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

const REPO: &str = env!("CARGO_MANIFEST_DIR");
const TIMERS: [&str; 2] = ["kuramori-sync.timer", "kuramori-scrub.timer"];
const OLD: &str = "0.0.1";
const NEW: &str = "0.0.2";

fn repo(path: &str) -> PathBuf {
    Path::new(REPO).join(path)
}

/// 中身は同じでバージョンの違う 2 つの RPM を、配布と同じスクリプトで作る。
fn rpm(version: &str) -> PathBuf {
    static OUT: OnceLock<PathBuf> = OnceLock::new();
    let out = OUT.get_or_init(|| {
        assert!(repo(".tools/fedora.tar").exists(), "先に tests/prepare.sh を実行してください");
        let out = std::env::temp_dir().join(format!("kuramori-rpm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        for v in [OLD, NEW] {
            let made = Command::new(repo("packaging/build-rpm.sh"))
                .arg(std::env::consts::ARCH)
                .env("RPMBUILD", "tests/in-fedora.sh .tools/fedora.tar rpmbuild")
                .env("KURAMORI_BINARY", env!("CARGO_BIN_EXE_kuramori"))
                .env("KURAMORI_VERSION", v)
                .env("KURAMORI_OUT", &out)
                .output()
                .unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
        out
    });
    out.join(format!("kuramori-{version}-1.{}.rpm", std::env::consts::ARCH))
}

/// RPM を入れる先の Fedora。
struct Pi {
    root: PathBuf,
}

impl Drop for Pi {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Pi {
    fn new() -> Self {
        rpm(OLD);
        let root = std::env::temp_dir().join(format!("kuramori-pi-{}", random_hex(4)));
        fs::create_dir(&root).unwrap();
        let unpacked = Command::new("tar").arg("-xf").arg(repo(".tools/fedora.tar")).arg("-C").arg(&root).status();
        assert!(unpacked.unwrap().success());
        Self { root }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(repo("tests/in-fedora.sh")).arg(&self.root).args(args).output().unwrap()
    }

    fn must(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{args:?}: {said}");
        said
    }

    /// 標準出力だけ。
    fn read(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// 入れるか、更新する。足りないパッケージがあれば失敗する。
    fn install(&self, version: &str) {
        let said = self.must(&["rpm", "--upgrade", "--nosignature", rpm(version).to_str().unwrap()]);
        assert!(!said.contains("warning") && !said.contains("rror"), "{said}");
        assert_eq!(self.must(&["rpm", "-q", "--qf", "%{VERSION}", "kuramori"]), version);
    }

    fn enabled(&self, unit: &str) -> String {
        String::from_utf8_lossy(&self.run(&["systemctl", "is-enabled", unit]).stdout).trim().to_string()
    }

    fn firewall(&self) -> Vec<String> {
        self.read(&["firewall-offline-cmd", "--list-all-zones"]).lines().map(str::to_string).collect()
    }

    /// 動いている firewalld の代わりに、受け取った引数を残すコマンドを置く。
    fn fake_running_firewalld(&self) {
        let at = self.root.join("usr/bin/firewall-cmd");
        fs::remove_file(&at).unwrap();
        fs::write(&at, "#!/bin/sh\necho \"$*\" >> /firewall.log\n").unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn firewall_log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.root.join("firewall.log")).unwrap_or_default();
        log.lines().filter(|l| *l != "--state").map(str::to_string).collect()
    }
}

/// 設定と状態の、パス・権限・中身。
fn kept(root: &Path) -> Vec<(String, String, u32)> {
    ["etc/kuramori", "var/lib/kuramori"]
        .iter()
        .flat_map(|dir| {
            let at = root.join(dir);
            tree(&at).into_iter().map(move |(path, hash)| {
                let mode = fs::metadata(at.join(&path)).unwrap().permissions().mode() & 0o777;
                (format!("{dir}/{path}"), hash, mode)
            })
        })
        .collect()
}

#[test]
fn ac_0002_08_upgrade_keeps_state() {
    let w = World::built();
    w.limits().change(ChangeLimit { max_removed: 50, ..ChangeLimit::default() }).unwrap();
    w.journal().set_webhook("https://discord.com/api/webhooks/123456/token").unwrap();
    w.hold().raise_recovering("work-1").unwrap();

    let pi = Pi::new();
    pi.install(OLD);
    for dir in ["etc/kuramori", "var/lib/kuramori"] {
        let from = format!("{}/.", w.root().join(dir).display());
        assert!(Command::new("cp").arg("-a").arg(from).arg(pi.root.join(dir)).status().unwrap().success());
    }
    pi.must(&["systemctl", "enable", "kuramori.service", TIMERS[0], TIMERS[1]]);
    let before = kept(&pi.root);
    for file in ["etc/kuramori/config.toml", "etc/kuramori/discord-webhook", "var/lib/kuramori/hold.json"] {
        assert!(before.iter().any(|(p, _, _)| p == file), "{file} が無い: {before:?}");
    }

    pi.install(NEW);
    let after = kept(&pi.root);
    let timers = TIMERS.map(|t| pi.enabled(t));
    let config = fs::read_to_string(pi.root.join("etc/kuramori/config.toml")).unwrap();
    println!("実際: 残ったファイル={}、変わらない={}、タイマー={timers:?}、設定={config:?}", after.len(), before == after);
    assert_eq!(before, after);
    assert!(config.contains("max_removed = 50"));
    assert_eq!(timers, ["enabled", "enabled"]);
    assert_eq!(pi.enabled("kuramori.service"), "enabled");

    // 更新した後の、入っている実行ファイルで sync する。
    let sync = pi.run(&["/usr/bin/kuramori", "sync"]);
    let said = String::from_utf8_lossy(&sync.stderr);
    println!("実際: 終了コード={:?}、出力={said}", sync.status.code());
    assert_eq!(sync.status.code(), Some(1));
    assert!(said.contains("復元"), "{said}");
}

#[test]
fn ac_0002_09_timers_stay_disabled() {
    let pi = Pi::new();
    for version in [OLD, NEW] {
        pi.install(version);
        let timers = TIMERS.map(|t| pi.enabled(t));
        println!("実際: {version} を入れた後のタイマー={timers:?}");
        assert_eq!(timers, ["disabled", "disabled"]);
    }
}

#[test]
fn ac_0013_07_opens_only_the_port() {
    let pi = Pi::new();
    let before = pi.firewall();
    pi.install(OLD);
    pi.must(&["systemctl", "enable", "kuramori.service"]);
    let after = pi.firewall();
    let zone = pi.read(&["firewall-offline-cmd", "--get-default-zone"]);
    let ports = pi.read(&["firewall-offline-cmd", "--service=kuramori", "--get-ports"]);
    let changed: Vec<_> = before.iter().zip(&after).filter(|(b, a)| b != a).collect();
    println!("実際: ゾーン={}、変わった行={changed:?}、kuramori のポート={ports}", zone);
    assert_eq!((before.len(), changed.len(), ports.as_str()), (after.len(), 1, "8470/tcp"));
    let added: Vec<_> = changed[0].1.split_whitespace().filter(|s| !changed[0].0.split_whitespace().any(|b| b == *s)).collect();
    assert_eq!(added, ["kuramori"]);
    assert_eq!(pi.run(&["firewall-offline-cmd", "--query-service=kuramori"]).status.code(), Some(0));
}

/// firewalld が動いていれば、いま有効な設定にも加える。更新では触らず、人が閉じたポートを開け直さない。
#[test]
fn ac_0013_07_running_firewalld() {
    let pi = Pi::new();
    pi.fake_running_firewalld();
    pi.install(OLD);
    let first = pi.firewall_log();
    pi.install(NEW);
    println!("実際: 導入での操作={first:?}、更新での追加の操作={}", pi.firewall_log().len() - first.len());
    assert_eq!(first, ["--quiet --permanent --add-service=kuramori", "--quiet --add-port=8470/tcp"]);
    assert_eq!(pi.firewall_log(), first);
}

/// 削除しても、設定と、復元に要る HDD の対応表は残す。
#[test]
fn removal_keeps_settings() {
    let w = World::built();
    let pi = Pi::new();
    pi.install(OLD);
    let from = format!("{}/.", w.root().join("var/lib/kuramori").display());
    assert!(Command::new("cp").arg("-a").arg(from).arg(pi.root.join("var/lib/kuramori")).status().unwrap().success());
    let before = kept(&pi.root);
    pi.must(&["rpm", "--erase", "kuramori"]);
    assert!(!before.is_empty());
    assert_eq!(before, kept(&pi.root));
    assert!(!pi.root.join("usr/bin/kuramori").exists());
    assert_ne!(pi.run(&["firewall-offline-cmd", "--query-service=kuramori"]).status.code(), Some(0));
}

#[test]
fn units_are_valid() {
    let pi = Pi::new();
    pi.install(OLD);
    let units = [
        "kuramori.service",
        "kuramori-sync.service",
        "kuramori-sync.timer",
        "kuramori-scrub.service",
        "kuramori-scrub.timer",
        "kuramori-purge.service",
        "kuramori-purge.timer",
    ];
    let out = pi.run(&[&["systemd-analyze", "verify", "--man=no"], &units[..]].concat());
    let said = String::from_utf8_lossy(&out.stderr);
    println!("実際: 終了コード={:?}、出力={said:?}", out.status.code());
    assert!(out.status.success() && !said.contains("kuramori"), "{said}");
}

#[test]
fn ac_0015_31_purge_timer() {
    // 共有を始めると、アプリがタイマーを有効にする。
    let w = crate::share::ready();
    crate::share::set_password(&w, crate::share::PASSWORD).unwrap();
    assert!(w.commands().iter().any(|c| c == "systemctl enable --now kuramori-purge.timer"));

    let pi = Pi::new();
    pi.install(NEW);
    assert_eq!(pi.enabled("kuramori-purge.timer"), "disabled");
    pi.must(&["systemctl", "enable", "kuramori-purge.timer"]);
    let timer = fs::read_to_string(pi.root.join("usr/lib/systemd/system/kuramori-purge.timer")).unwrap();
    let service = fs::read_to_string(pi.root.join("usr/lib/systemd/system/kuramori-purge.service")).unwrap();
    let next = pi.must(&["systemd-analyze", "calendar", "*-*-* 05:00:00"]);
    println!("実際: タイマー={}、次の日時={next}", pi.enabled("kuramori-purge.timer"));
    assert_eq!(pi.enabled("kuramori-purge.timer"), "enabled");
    assert!(timer.contains("OnCalendar=*-*-* 05:00:00") && timer.contains("Persistent=true"));
    assert!(next.contains("Next elapse") && next.contains("05:00:00"));
    let command = service.lines().find_map(|l| l.strip_prefix("ExecStart=")).unwrap();
    let out = pi.must(&command.split(' ').collect::<Vec<_>>());
    println!("実際: {command} → {out}");
    assert!(out.contains("0 件を消しました"));
}
