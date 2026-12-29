//! 本物の smbd と smbclient を、切り離した Fedora の中で動かす。
//!
//! 開発の環境か CI で、パスワードなしの sudo が要る（名前空間を作るため）。

use crate::world::{World, ok};
use kuramori::foundation::domain::port::{Cmd, Output};
use kuramori::foundation::infrastructure::env::{random_hex, text};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

pub struct Smb {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    dir: PathBuf,
    conf: String,
}

impl Drop for Smb {
    fn drop(&mut self) {
        self.input = None;
        let _ = self.child.wait();
    }
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl Smb {
    /// 箱の中でスクリプトを実行し、終了コードと出力を返す。
    pub fn sh(&mut self, script: &str) -> Output {
        let file = self.dir.join(format!("{}.sh", random_hex(6)));
        fs::write(&file, script).unwrap();
        writeln!(self.input.as_mut().unwrap(), "{}", file.display()).unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let stdout = fs::read_to_string(format!("{}.out", file.display())).unwrap_or_default();
        Output { code: line.trim().parse().unwrap_or(-1), stdout, stderr: String::new() }
    }

    /// kuramori として pool に接続し、smbclient のコマンドを実行する。
    pub fn client(&mut self, password: &str, commands: &str) -> Output {
        self.connect(&format!("-U {}", quote(&format!("kuramori%{password}"))), commands)
    }

    pub fn connect(&mut self, who: &str, commands: &str) -> Output {
        let out = self.sh(&format!("smbclient //127.0.0.1/pool {who} -c {} 2>&1", quote(commands)));
        println!("実際: smbclient「{commands}」→ {}：{}", out.code, out.stdout.trim().replace('\n', " / "));
        out
    }

    /// 接続している smbd の子の数。
    pub fn sessions(&mut self) -> usize {
        let out = self.sh(&format!("smbstatus -s {} -b 2>/dev/null | grep -c '^[0-9]'", quote(&self.conf.clone())));
        out.stdout.trim().parse().unwrap_or(0)
    }

    /// 開いたままの接続を 1 つ作る。smbd を止めるまで残る。
    pub fn hold_session(&mut self, password: &str) {
        let user = quote(&format!("kuramori%{password}"));
        self.sh(&format!("(sleep 600 | smbclient //127.0.0.1/pool -U {user} > /tmp/held 2>&1 &) ; sleep 1.5"));
        let n = self.sessions();
        if n != 1 {
            let conf = quote(&self.conf.clone());
            let seen = self.sh(&format!("cat /tmp/held; echo ---; smbstatus -s {conf} -b 2>&1; echo ---; pgrep -a smb 2>&1; grep -l smbclient /proc/[0-9]*/comm"));
            panic!("接続できていない：{n}\n{}", seen.stdout);
        }
    }

    /// `systemctl restart smb` の代わり。smbd をすべて止めてから起動する。
    pub fn restart(&mut self) {
        let conf = quote(&self.conf);
        let pid = quote(&text(&self.dir.join("pid/smbd.pid")));
        let log = quote(&text(&self.dir.join("log.smbd")));
        let out = self.sh(&format!(
            r#"old=$(cat {pid} 2>/dev/null)
if [ -n "$old" ]; then
    kill -- -$old 2>/dev/null
    for i in $(seq 50); do kill -0 -- -$old 2>/dev/null || break; sleep 0.1; done
    kill -9 -- -$old 2>/dev/null
    rm -f {pid}
fi
smbd -D -s {conf} || exit 1
for i in $(seq 100); do [ -s {pid} ] && smbclient -L //127.0.0.1 -N >/dev/null 2>&1 && exit 0; sleep 0.1; done
echo "pid=$(cat {pid} 2>&1)"; smbclient -L //127.0.0.1 -N 2>&1; tail -20 {log}
exit 1"#
        ));
        assert_eq!(out.code, 0, "smbd を起動できない：{}", out.stdout);
    }

    /// 箱の中で、プールをアンマウントする。
    pub fn unmount_pool(&mut self) {
        writeln!(self.input.as_mut().unwrap(), "unmount-pool").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "0", "アンマウントできない");
    }

    pub fn pool(&self) -> PathBuf {
        self.dir.join("pool")
    }
}

/// World の Samba まわりのコマンドを、本物につなぐ。
#[derive(Clone)]
pub struct Share(Arc<Mutex<Smb>>);

impl Share {
    pub fn with<T>(&self, f: impl FnOnce(&mut Smb) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn start(w: &World) -> Self {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let samba = repo.join(".tools/samba");
        assert!(samba.join("usr/bin/smbclient").exists() || samba.join("usr/sbin/smbd").exists(), "先に tests/prepare.sh を実行する");
        let dir = w.root().join("smb");
        for d in ["private", "lock", "state", "cache", "pid"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let b = text(&dir);
        let conf = w.root().join("etc/samba/smb.conf");
        let global = format!(
            "[global]\n   security = user\n   load printers = no\n   disable spoolss = yes\n   map to guest = never\n   passdb backend = tdbsam:{b}/private/passdb.tdb\n   private dir = {b}/private\n   lock directory = {b}/lock\n   state directory = {b}/state\n   cache directory = {b}/cache\n   pid directory = {b}/pid\n   log file = {b}/log.smbd\n\n[scans]\n   path = /tmp\n"
        );
        fs::write(&conf, global).unwrap();
        fs::create_dir_all(w.paths().pool()).unwrap();
        fs::create_dir_all(dir.join("pool")).unwrap();
        let uid = fs::metadata(&dir).unwrap().uid();
        let mut child = Command::new("sudo")
            .args(["-n", "unshare", "--user"])
            .args(["--map-users", "0:0:1000", "--map-users", "1000:1000:1", "--map-users", "1001:1001:64536"])
            .args(["--map-groups", "0:0:1000", "--map-groups", "1000:1000:1", "--map-groups", "1001:1001:64536"])
            .args(["--setuid", "0", "--setgid", "0", "--mount", "--net", "--pid", "--fork", "--kill-child", "bash"])
            .arg(repo.join("tests/smb-box.sh"))
            .args([text(&samba), text(w.root()), b.clone(), text(&w.paths().pool()), uid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("sudo を実行できない");
        let input = child.stdin.take();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut ready = String::new();
        output.read_line(&mut ready).unwrap();
        assert_eq!(ready.trim(), "ready", "smbd を動かす環境を作れない（パスワードなしの sudo が要る）");
        let share = Self(Arc::new(Mutex::new(Smb { child, input, output, dir, conf: text(&conf) })));
        share.wire(w);
        share
    }

    fn wire(&self, w: &World) {
        let me = self.clone();
        w.on("testparm", u32::MAX, move |w| {
            let file = w.state().log.last().unwrap().args.last().unwrap().clone();
            let out = me.with(|s| s.sh(&format!("testparm -s {} 2>&1", quote(&file))));
            Some(Ok(out))
        });
        let me = self.clone();
        w.on("smbpasswd", u32::MAX, move |w| {
            let cmd: Cmd = w.state().log.last().unwrap().clone();
            let conf = me.with(|s| s.conf.clone());
            let args = cmd.args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
            let input = quote(&cmd.stdin.unwrap_or_default());
            Some(Ok(me.with(|s| s.sh(&format!("printf %s {input} | smbpasswd -c {} {args} 2>&1", quote(&conf))))))
        });
        let me = self.clone();
        w.on("systemctl restart smb", u32::MAX, move |_| {
            me.with(Smb::restart);
            Some(ok(""))
        });
    }
}
