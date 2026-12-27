//! 動作の試験で使う、OS の操作。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, random_bytes, text};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::Path;

pub const TIMERS: [&str; 2] = ["kuramori-sync.timer", "kuramori-scrub.timer"];

pub fn hash_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        match file.read(&mut buffer).ok()? {
            0 => break,
            n => hash.update(&buffer[..n]),
        }
    }
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// 試験用のファイルを作り、ハッシュ値を返す。
pub fn write_random(path: &Path, bytes: usize) -> Outcome<String> {
    let failed = |e: std::io::Error| Problem::new(format!("{} を作れません: {e}", path.display()), "/srv/pool に書き込めるかを確認してください。");
    fs::create_dir_all(path.parent().expect("フォルダのあるパス")).map_err(failed)?;
    let data = random_bytes(bytes);
    fs::write(path, &data).map_err(failed)?;
    Ok(Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect())
}

pub fn free_bytes(env: &Env, at: &str) -> Outcome<u64> {
    let out = env.must(Cmd::new("df", &["--block-size=1", "--output=avail", at]))?;
    out.stdout.lines().last().and_then(|l| l.trim().parse().ok()).ok_or_else(|| {
        Problem::new(format!("{at} の空き容量を読み取れません。"), "HDD の接続を確認してください。")
    })
}

/// `since` より後の、関係する SELinux の拒否。日時の書き方は言語の設定で変わるので、記録の中の秒で比べる。
pub fn selinux_denials(env: &Env, since: &Timestamp) -> Outcome<Vec<String>> {
    let out = env.run(Cmd::new("ausearch", &["--message", "AVC,USER_AVC", "--start", "week-ago", "--raw"]))?;
    if !out.ok() && !format!("{}{}", out.stdout, out.stderr).contains("no matches") {
        return Err(Problem::new(format!("SELinux の記録を調べられません。\n{}", out.tail(5)), "audit が入っていて、auditd が動いているかを確認してください。"));
    }
    let epoch = Timestamp::from_micros(0, since).expect("1970 年の日時");
    let begin = since.seconds_since(&epoch);
    let after = |l: &str| {
        l.split_once("audit(").and_then(|(_, r)| r.split(['.', ':']).next()?.parse::<i64>().ok()).is_none_or(|s| s >= begin)
    };
    let ours = |l: &str| ["kuramori", "snapraid", "mergerfs"].iter().any(|n| l.contains(n));
    Ok(out.stdout.lines().filter(|l| l.contains("denied") && ours(l) && after(l)).map(String::from).collect())
}

pub fn enable_timers(env: &Env) -> Outcome<()> {
    env.must(Cmd::new("systemctl", &["enable", "--now", TIMERS[0], TIMERS[1]])).map(|_| ())
}

/// タイマーと、次に動く日時。
pub fn next_runs(env: &Env) -> Outcome<Vec<(String, Timestamp)>> {
    let out = env.must(Cmd::new("systemctl", &["list-timers", "--all", "--output=json", TIMERS[0], TIMERS[1]]))?;
    let rows: Vec<serde_json::Value> = serde_json::from_str(&out.stdout)
        .map_err(|e| Problem::new(format!("タイマーの状態を読み取れません: {e}"), "sudo systemctl list-timers を実行してください。"))?;
    Ok(rows
        .iter()
        .filter_map(|r| Some((r["unit"].as_str()?.to_string(), Timestamp::from_micros(r["next"].as_i64().filter(|n| *n > 0)?, &env.now())?)))
        .collect())
}

pub fn boot_id(env: &Env) -> String {
    crate::inventory::infrastructure::probe::boot_id(env)
}

pub fn reboot(env: &Env) -> Outcome<()> {
    env.must(Cmd::new("systemctl", &["reboot"])).map(|_| ())
}

pub fn remove_folder(env: &Env, name: &str) -> Outcome<()> {
    let at = env.paths.pool().join(name);
    match fs::remove_dir_all(&at) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(Problem::new(format!("試験用のフォルダ {} を消せません: {e}", text(&at)), "/srv/pool に書き込めるかを確認してください。"))
        }
        _ => Ok(()),
    }
}
