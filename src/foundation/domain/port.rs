//! OS とのやり取りの口。試験では、記録した応答を返すものに替える。

use super::timestamp::Timestamp;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    /// この秒数で終わらなければ中止する。0 なら待ち続ける。
    pub timeout_seconds: u64,
    /// このファイルができたら、コマンドに終了を指示して、終わるのを待つ。
    pub stop_file: Option<PathBuf>,
}

impl Cmd {
    pub fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            stdin: None,
            timeout_seconds: 120,
            stop_file: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn stdin(mut self, text: impl Into<String>) -> Self {
        self.stdin = Some(text.into());
        self
    }

    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout_seconds = seconds;
        self
    }

    pub fn stop_when(mut self, file: impl Into<PathBuf>) -> Self {
        self.stop_file = Some(file.into());
        self
    }

    pub fn line(&self) -> String {
        std::iter::once(self.program.as_str()).chain(self.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0
    }

    /// 標準出力と標準エラーの最後の行。失敗の理由を示すのに使う。
    pub fn tail(&self, lines: usize) -> String {
        let all: Vec<&str> = self.stdout.lines().chain(self.stderr.lines()).filter(|l| !l.trim().is_empty()).collect();
        all[all.len().saturating_sub(lines)..].join("\n")
    }
}

pub trait Exec: Send + Sync {
    /// ファイルの移動で、一時の名前のコピーを書き終えた（一致を確かめる前）。試験で割り込むための口。
    fn copied(&self, _temporary: &std::path::Path) {}

    /// コマンドを起動できなければ Err を返す。
    fn run(&self, cmd: &Cmd) -> Result<Output, String>;

    /// 標準出力か標準エラーに 1 行出す。サービスとタイマーでは、systemd の journal に残る。
    fn say(&self, line: &str, warning: bool) {
        if warning { eprintln!("{line}") } else { println!("{line}") }
    }
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
    fn sleep(&self, seconds: u64);
}
