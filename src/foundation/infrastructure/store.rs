//! 状態の保存。書きかけのファイルを残さず、壊れたファイルを「無い」とみなさない。

use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

fn write_error(path: &Path, e: std::io::Error) -> Problem {
    Problem::new(format!("{} に書き込めません: {e}", path.display()), "空き容量と、root で動いているかを確認してください。")
}

/// 一時ファイルに書いてから名前を変え、電源が切れても前の内容か新しい内容のどちらかが残るようにする。
pub fn write_atomic(path: &Path, content: &[u8], mode: u32) -> Outcome<()> {
    let attempt = || -> std::io::Result<()> {
        let folder = path.parent().expect("フォルダのあるパス");
        fs::create_dir_all(folder)?;
        let temp = folder.join(format!(
            ".{}.{}.tmp",
            path.file_name().unwrap_or_default().to_string_lossy(),
            super::env::random_hex(4)
        ));
        let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&temp)?;
        let written = file.write_all(content).and_then(|_| file.sync_all()).and_then(|_| fs::rename(&temp, path));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written?;
        File::open(folder)?.sync_all()
    };
    attempt().map_err(|e| write_error(path, e))
}

pub fn read_text(path: &Path) -> Outcome<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(broken(path, &e.to_string())),
    }
}

/// 壊れた状態のファイルを直す、端末のコマンド。
pub fn fix_commands(path: &Path) -> Vec<String> {
    vec![format!("sudo mv {0} {0}.broken", path.display()), "sudo systemctl restart kuramori".to_string()]
}

/// 読めない・壊れているファイルの誤り。端末で直す手順を添える。
pub fn broken(path: &Path, detail: &str) -> Problem {
    let mut steps = fix_commands(path);
    let register = path.file_name().is_some_and(|n| n == "register.json");
    if register {
        steps.insert(1, format!("sudo cp <データ用の HDD のマウント先>/.kuramori-register.json {}", path.display()));
    }
    let trial = path.file_name().is_some_and(|n| n == "trial.json");
    let after = if trial { " その後、動作の試験を最初からやり直してください。合格するまで、毎晩の sync は動きません。" } else { "" };
    Problem::new(
        format!("状態のファイルを読めません: {}（{detail}）", path.display()),
        format!(
            "Pi の端末で、次の順に実行してください。{} 終わっていない復元か交換があれば、sync の停止とプールの読み取り専用は、起動したときに自動で付け直されます。{after}",
            steps.iter().enumerate().map(|(i, s)| format!("({}) {s}", i + 1)).collect::<Vec<_>>().join(" ")
        ),
    )
}

pub fn load<T: DeserializeOwned>(path: &Path) -> Outcome<Option<T>> {
    match read_text(path)? {
        None => Ok(None),
        Some(text) => serde_json::from_str(&text).map(Some).map_err(|e| broken(path, &e.to_string())),
    }
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> Outcome<()> {
    save_mode(path, value, 0o600)
}

pub fn save_mode<T: Serialize>(path: &Path, value: &T, mode: u32) -> Outcome<()> {
    let text = serde_json::to_string_pretty(value).expect("JSON にできる型");
    write_atomic(path, text.as_bytes(), mode)
}

pub fn remove(path: &Path) -> Outcome<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(write_error(path, e)),
        _ => Ok(()),
    }
}

/// 既にあるファイルを、日時の付いた名前でコピーする。無ければ何もしない。
pub fn backup(path: &Path, now: &Timestamp) -> Outcome<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let base = format!("{}.kuramori-{}", path.display(), now.compact());
    let mut to = PathBuf::from(&base);
    let mut n = 1;
    while to.exists() {
        n += 1;
        to = PathBuf::from(format!("{base}-{n}"));
    }
    fs::copy(path, &to).map_err(|e| write_error(&to, e))?;
    Ok(Some(to))
}

/// プロセスが終わると自動で外れるロック。
pub struct Lock {
    file: File,
}

impl Drop for Lock {
    /// 閉じるだけでは、同じときに起動した子プロセスが、起動し終わるまでロックを持ち続けることがある。
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn open_lock(path: &Path) -> Outcome<File> {
    let attempt = || {
        fs::create_dir_all(path.parent().expect("フォルダのあるパス"))?;
        OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path)
    };
    attempt().map_err(|e| write_error(path, e))
}

impl Lock {
    pub fn wait(path: &Path) -> Outcome<Lock> {
        let file = open_lock(path)?;
        file.lock().map_err(|e| write_error(path, e))?;
        Ok(Lock { file })
    }

    /// ほかが持っていれば None を返す。
    pub fn attempt(path: &Path) -> Outcome<Option<Lock>> {
        let file = open_lock(path)?;
        if file.try_lock().is_err() {
            return Ok(None);
        }
        Ok(Some(Lock { file }))
    }
}
