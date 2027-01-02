//! 実際の OS で動かすときの、コマンドの実行と時計。

use crate::foundation::domain::port::{Clock, Cmd, Exec, Output};
use crate::foundation::domain::timestamp::Timestamp;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct SystemExec;

impl Exec for SystemExec {
    fn run(&self, cmd: &Cmd) -> Result<Output, String> {
        let mut child = Command::new(&cmd.program)
            .args(&cmd.args)
            .env("LC_ALL", "C.UTF-8")
            .stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{} を起動できません: {e}", cmd.program))?;
        if let (Some(text), Some(mut pipe)) = (&cmd.stdin, child.stdin.take()) {
            let _ = pipe.write_all(text.as_bytes());
        }
        let mut out = child.stdout.take().expect("標準出力をつないでいる");
        let mut err = child.stderr.take().expect("標準エラーをつないでいる");
        let read_out = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.read_to_end(&mut b);
            b
        });
        let read_err = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err.read_to_end(&mut b);
            b
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(status) => break status,
                None if cmd.stop_file.as_ref().is_some_and(|f| f.exists()) => {
                    stop(&mut child);
                    return Err(format!("中止の指示があったので、{} を止めました", cmd.program));
                }
                None if cmd.timeout_seconds > 0 && started.elapsed() > Duration::from_secs(cmd.timeout_seconds) => {
                    // 応答しない HDD を読むコマンドは、kill しても終わらないことがある。待たずに戻る。
                    let _ = child.kill();
                    return Err(format!("{} が {} 秒で終わりません", cmd.program, cmd.timeout_seconds));
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        Ok(Output {
            code: status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&read_out.join().unwrap_or_default()).into_owned(),
            stderr: String::from_utf8_lossy(&read_err.join().unwrap_or_default()).into_owned(),
        })
    }
}

/// 途中の状態を保存して終われるように、まず SIGTERM を送る。終わらなければ強制終了する。
/// 後の処理が同じ HDD に書くので、終わるまで戻らない。
fn stop(child: &mut Child) {
    let asked = Instant::now();
    let _ = Command::new("kill").args(["-TERM", &child.id().to_string()]).status();
    while matches!(child.try_wait(), Ok(None)) && asked.elapsed() < Duration::from_secs(STOP_SECONDS) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// SIGTERM を送ってから、強制終了するまで待つ秒数。
const STOP_SECONDS: u64 = 60;

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::new(chrono::Local::now().fixed_offset())
    }
    fn sleep(&self, seconds: u64) {
        std::thread::sleep(Duration::from_secs(seconds));
    }
}

/// 本物の Pi で動かすときの環境。
pub fn environment() -> super::env::Env {
    super::env::Env { paths: super::env::Paths::new("/"), exec: std::sync::Arc::new(SystemExec), clock: std::sync::Arc::new(SystemClock), secrets: Default::default() }
}
