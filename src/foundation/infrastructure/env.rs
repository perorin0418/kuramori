//! ファイルの場所と、OS とのやり取りの口をまとめたもの。試験では、根を一時フォルダに替える。

use crate::foundation::domain::port::{Clock, Cmd, Exec, Output};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    pub fn at(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }
    pub fn etc(&self, name: &str) -> PathBuf {
        self.at("/etc/kuramori").join(name)
    }
    pub fn var(&self, name: &str) -> PathBuf {
        self.at("/var/lib/kuramori").join(name)
    }
    pub fn run(&self, name: &str) -> PathBuf {
        self.at("/run/kuramori").join(name)
    }
    pub fn fstab(&self) -> PathBuf {
        self.at("/etc/fstab")
    }
    pub fn snapraid_conf(&self) -> PathBuf {
        self.at("/etc/snapraid.conf")
    }
    pub fn disk(&self, slot: &str) -> PathBuf {
        self.at("/mnt/disks").join(slot)
    }
    pub fn pool(&self) -> PathBuf {
        self.at("/srv/pool")
    }
}

#[derive(Clone)]
pub struct Env {
    pub paths: Paths,
    pub exec: Arc<dyn Exec>,
    pub clock: Arc<dyn Clock>,
    /// ディスクに残さない値。プロセスが終わると消える。
    pub secrets: Arc<Secrets>,
}

/// パスワードのように、保存してはいけない値を、確認を待つ間だけ持つ。
#[derive(Default)]
pub struct Secrets(Mutex<HashMap<String, String>>);

impl Secrets {
    /// 前に持っていた値は捨てる。待てる依頼は 1 つだけなので、残しておく必要が無い。
    pub fn keep(&self, key: &str, value: &str) {
        let mut kept = self.0.lock().unwrap_or_else(|e| e.into_inner());
        kept.clear();
        kept.insert(key.into(), value.into());
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned()
    }

    pub fn forget(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets")
    }
}

impl Env {
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// うまくいかなかったことを、ログに残す。
    pub fn warn(&self, line: impl AsRef<str>) {
        self.exec.say(line.as_ref(), true);
    }

    pub fn run(&self, cmd: Cmd) -> Outcome<Output> {
        self.exec.run(&cmd).map_err(|e| Problem::new(e, "ソフトが入っているかと、HDD の接続を確認してください。"))
    }

    /// 終了コードが 0 でなければ誤りにする。
    pub fn must(&self, cmd: Cmd) -> Outcome<Output> {
        let line = cmd.line();
        let out = self.run(cmd)?;
        if out.ok() {
            return Ok(out);
        }
        Err(Problem::new(format!("コマンドが失敗しました（終了コード {}）: {line}\n{}", out.code, out.tail(20)), ""))
    }
}

pub fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// 推測できない 16 進の文字列（`bytes` バイト分）。
pub fn random_hex(bytes: usize) -> String {
    random_bytes(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_bytes(bytes: usize) -> Vec<u8> {
    use std::io::Read;
    let mut buffer = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buffer)).expect("/dev/urandom を読める");
    buffer
}
