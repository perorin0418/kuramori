//! SnapRAID の実行と、ログの読み取り。人向けの表示ではなく、-l で書かせるログを読む。

use crate::foundation::domain::port::{Cmd, Output};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex, text};
use crate::foundation::infrastructure::store::Lock;
use crate::protection::domain::change_set::{Change, ChangeKind};
use std::collections::BTreeMap;
use std::path::Path;

/// 1 回の実行の結果。
#[derive(Clone, Debug)]
pub struct Report {
    pub output: Output,
    /// ログの行を「:」で区切ったもの。パスの中の記号は、元に戻してある。
    pub log: Vec<Vec<String>>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.output.ok()
    }

    /// 最後まで調べ終えたか。check と fix は、読み取りの誤り（I/O エラー）が出るとそこで止まる。
    pub fn is_complete(&self) -> bool {
        self.ok() || (self.summary("exit").is_some() && self.summary("error_io") == Some("0"))
    }

    fn summary(&self, name: &str) -> Option<&str> {
        self.log.iter().rev().find(|l| l.len() >= 3 && l[0] == "summary" && l[1] == name).map(|l| l[2].as_str())
    }

    /// 誤りがあったと報告された、データ用の HDD のファイル（HDD の名前とパス）。
    /// fix では、直す前に読めなかっただけのファイルも含む。
    pub fn damaged(&self) -> Vec<(String, String)> {
        self.files(|kind| kind.starts_with("error") || kind.starts_with("unrecoverable"))
    }

    /// fix で直せなかったファイル。
    pub fn unrecoverable(&self) -> Vec<(String, String)> {
        self.files(|kind| kind.starts_with("unrecoverable"))
    }

    fn files(&self, wanted: impl Fn(&str) -> bool) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = self
            .log
            .iter()
            .filter_map(|l| match l[0].as_str() {
                "status" if l.len() >= 4 && matches!(l[1].as_str(), "unrecoverable" | "damaged") => Some((l[2].clone(), l[3].clone())),
                kind if wanted(kind) && l.len() >= 4 => Some((l[2].clone(), l[3].clone())),
                _ => None,
            })
            .filter(|(disk, path)| disk.len() == 2 && disk.starts_with('d') && !path.is_empty())
            .collect();
        files.sort();
        files.dedup();
        files
    }

    /// 失敗の原因と次の操作。強制のオプションを求められたときは、意味と手順を示す（INV-0307）。
    pub fn failure(&self, what: &str) -> Problem {
        let tail = self.output.tail(20);
        let cause = format!("snapraid {what} が失敗しました（終了コード {}）。\n{tail}", self.output.code);
        let all = format!("{}\n{}", self.output.stdout, self.output.stderr);
        let asked = ["--force-empty", "--force-zero", "--force-uuid"].into_iter().find(|f| all.contains(f));
        let Some(option) = asked else {
            return Problem::new(cause, "HDD の接続と空き容量を確認して、もう一度実行してください。");
        };
        let meaning = match option {
            "--force-empty" => "ある HDD のファイルが、すべて無くなっています。HDD の取り違えか、中身が消えたおそれがあります。",
            "--force-zero" => "前は中身のあったファイルが、0 バイトになっています。ファイルが壊れたおそれがあります。",
            _ => "2 台以上の HDD の UUID が変わっています。HDD を取り違えているおそれがあります。",
        };
        Problem::new(
            cause,
            format!(
                "SnapRAID が、データを守るために中止しました。{meaning}Pi の端末で sudo snapraid diff を実行して、消えたファイルを確かめてください。意図しない変化なら、画面の「復元」か「交換」を使ってください。意図した変化だと確かめたときだけ、sudo snapraid {option} sync を実行してください（消えたファイルは復元できなくなります）。"
            ),
        )
    }
}

/// SnapRAID の実行権。プロセスが終わると自動で外れる（INV-0306）。
pub fn wait(env: &Env) -> Outcome<Lock> {
    Lock::wait(&env.paths.run("snapraid.lock"))
}

/// 動いているものがあれば None。
pub fn attempt(env: &Env) -> Outcome<Option<Lock>> {
    Lock::attempt(&env.paths.run("snapraid.lock"))
}

/// 実行権を取ってから呼ぶ。強制のオプションは、渡されても付けない。
pub fn run(env: &Env, args: &[String]) -> Outcome<Report> {
    assert!(!args.iter().any(|a| a.starts_with("--force")), "強制のオプションは付けない");
    execute(env, args, None)
}

/// 構成の変更の中の sync だけが、決まった強制のオプションを付ける（INV-0X82DCT0-CHANGE-SYNC）。
/// `stop` のファイルができたら、途中で止める。
pub fn run_change(env: &Env, flags: &[&str], command: &str, stop: Option<&Path>) -> Outcome<Report> {
    assert!(flags.iter().all(|f| ["--force-full", "--force-empty"].contains(f)), "変更で使わないオプション");
    let mut list = args(flags);
    list.push(command.to_string());
    execute(env, &list, stop)
}

fn execute(env: &Env, args: &[String], stop: Option<&Path>) -> Outcome<Report> {
    let log = env.paths.run(&format!("snapraid-{}.log", random_hex(6)));
    std::fs::create_dir_all(log.parent().expect("フォルダのあるパス"))
        .map_err(|e| Problem::new(format!("ログを置くフォルダを作れません: {e}"), "root で動いているかを確認してください。"))?;
    let mut cmd = Cmd::new("snapraid", &["-c"]).arg(text(&env.paths.snapraid_conf())).arg("-l").arg(text(&log)).timeout(0);
    for a in args {
        cmd = cmd.arg(a.clone());
    }
    cmd.stop_file = stop.map(Path::to_path_buf);
    let output = env.run(cmd);
    let lines = std::fs::read(&log).map(|b| parse_log(&String::from_utf8_lossy(&b))).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    Ok(Report { output: output?, log: lines })
}

pub fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| a.to_string()).collect()
}

fn parse_log(text: &str) -> Vec<Vec<String>> {
    text.lines().map(|l| l.split(':').map(unescape).collect()).collect()
}

fn unescape(field: &str) -> String {
    let mut out = String::new();
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('d') => out.push(':'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// 共有の直下の、消したファイルを移すフォルダ。
mod trash {
    use super::{Change, ChangeKind};
    use crate::protection::domain::shared::TrashBin;

    /// ごみ箱の中にあったファイルが消えても、件数の上限と照合には数えない（INV-0320）。
    pub fn drop_emptied(changes: &mut Vec<Change>) {
        changes.retain(|c| c.kind != ChangeKind::Removed || !inside(&c.path));
    }

    fn inside(path: &str) -> bool {
        path.strip_prefix(TrashBin::FOLDER).is_some_and(|rest| rest.starts_with('/'))
    }

    /// ごみ箱の外にあったファイルがごみ箱へ移っていれば、元のパスの削除に数える。
    pub fn apply(changes: &mut Vec<Change>, log: &[Vec<String>]) {
        for l in log.iter().filter(|l| l.first().is_some_and(|f| f == "scan")) {
            let moved = match (l.get(1).map(String::as_str), l.len()) {
                (Some("move"), 5) => Some((&l[2], &l[3], &l[4])),
                (Some("relocate"), 6) => Some((&l[2], &l[3], &l[5])),
                _ => None,
            };
            if let Some((disk, from, to)) = moved
                && !inside(from)
                && inside(to)
            {
                changes.push(Change { kind: ChangeKind::Removed, disk: disk.clone(), path: from.clone() });
            }
        }
        changes.sort();
        changes.dedup();
    }
}

/// パスを、ほかのファイルに当たらない -f の指定にする。
pub fn filter(path: &str) -> String {
    let mut out = String::from("/");
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub struct Diff {
    /// 削除と書き換え。
    pub changes: Vec<Change>,
    /// 追加や移動も含めて、何も変わっていない。
    pub unchanged: bool,
}

/// sync で数える変更。ごみ箱を空にした分は含めない。
pub fn diff_for_sync(env: &Env) -> Outcome<Diff> {
    let mut found = diff(env)?;
    trash::drop_emptied(&mut found.changes);
    Ok(found)
}

/// 最後の sync から後の変更。件数を読み取れなければ Err（INV-0304）。
pub fn diff(env: &Env) -> Outcome<Diff> {
    let report = run(env, &args(&["diff"]))?;
    if !matches!(report.output.code, 0 | 2) {
        return Err(report.failure("diff"));
    }
    let mut changes: Vec<Change> = report
        .log
        .iter()
        .filter(|l| l.len() >= 4 && l[0] == "scan")
        .filter_map(|l| {
            let kind = match l[1].as_str() {
                "remove" => ChangeKind::Removed,
                "update" => ChangeKind::Updated,
                _ => return None,
            };
            Some(Change { kind, disk: l[2].clone(), path: l[3].clone() })
        })
        .collect();
    changes.sort();
    for (kind, name) in [(ChangeKind::Removed, "removed"), (ChangeKind::Updated, "updated")] {
        let counted = report.summary(name).and_then(|n| n.parse::<usize>().ok());
        if counted != Some(changes.iter().filter(|c| c.kind == kind).count()) {
            return Err(Problem::new(
                "snapraid diff の結果から、削除と書き換えの件数を読み取れません。",
                "Pi の端末で sudo snapraid diff を実行し、表示を確かめてください。snapraid を更新した直後なら、kuramori も新しいバージョンに更新してください。",
            ));
        }
    }
    trash::apply(&mut changes, &report.log);
    let unchanged = report.summary("exit") == Some("equal");
    Ok(Diff { changes, unchanged })
}

/// 直近に成功した sync の時点の、HDD ごとのファイルの合計（バイト）。
pub fn file_sizes(env: &Env) -> Outcome<BTreeMap<String, u64>> {
    let report = run(env, &args(&["status"]))?;
    let sizes: BTreeMap<String, u64> = report
        .log
        .iter()
        .filter(|l| l.len() >= 4 && l[0] == "summary" && l[1] == "disk_file_size")
        .filter_map(|l| Some((l[2].clone(), l[3].parse().ok()?)))
        .collect();
    if sizes.is_empty() { Err(report.failure("status")) } else { Ok(sizes) }
}

/// 一度でも sync したか。OS を入れ直しても分かるように、HDD にある content も見る。
pub fn has_content(env: &Env) -> bool {
    env.paths.at("/var/lib/snapraid/snapraid.content").exists()
        || std::fs::read_dir(env.paths.at("/mnt/disks")).into_iter().flatten().flatten().any(|d| d.path().join(".snapraid.content").exists())
}
