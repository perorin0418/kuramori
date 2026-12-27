//! dnf と rpm、mergerfs の公式の GitHub Releases。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::provisioning::domain::software_setup::ReleaseAsset;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const RELEASES: &str = "https://api.github.com/repos/trapexit/mergerfs/releases?per_page=30";
const DOWNLOAD: &str = "https://github.com/trapexit/mergerfs/releases/download/";

/// 入っているバージョン。入っていなければ None。
pub fn installed(env: &Env, name: &str) -> Outcome<Option<String>> {
    let out = env.run(Cmd::new("rpm", &["--query", "--queryformat", "%{VERSION}", name]))?;
    Ok(out.ok().then(|| out.stdout.trim().to_string()))
}

pub fn fedora_version(env: &Env) -> Outcome<String> {
    let text = std::fs::read_to_string(env.paths.at("/etc/os-release")).unwrap_or_default();
    let value = |key: &str| {
        text.lines().find_map(|l| l.strip_prefix(key)).map(|v| v.trim_matches('"').to_string()).unwrap_or_default()
    };
    if value("ID=") != "fedora" || value("VERSION_ID=").is_empty() {
        return Err(Problem::new("この OS は Fedora ではありません。", "Raspberry Pi 4 の Fedora で使ってください。"));
    }
    Ok(value("VERSION_ID="))
}

pub fn arch(env: &Env) -> Outcome<String> {
    Ok(env.must(Cmd::new("uname", &["-m"]))?.stdout.trim().to_string())
}

fn curl(url: &str) -> Cmd {
    Cmd::new("curl", &["--silent", "--show-error", "--fail", "--location", "--proto", "=https", "--max-time", "300", "--user-agent", "kuramori", url])
        .timeout(330)
}

pub fn releases(env: &Env) -> Outcome<Vec<ReleaseAsset>> {
    let next = "Pi がインターネットに接続しているかを確認して、もう一度試してください。";
    let out = env.must(curl(RELEASES)).map_err(|p| Problem::new(format!("mergerfs のリリースの一覧を取得できません。\n{}", p.cause), next))?;
    let v: Value = serde_json::from_str(&out.stdout)
        .map_err(|e| Problem::new(format!("mergerfs のリリースの一覧を読めません: {e}"), next))?;
    Ok(parse_releases(&v))
}

pub fn parse_releases(v: &Value) -> Vec<ReleaseAsset> {
    let mut assets = Vec::new();
    for r in v.as_array().into_iter().flatten() {
        for a in r["assets"].as_array().into_iter().flatten() {
            assets.push(ReleaseAsset {
                version: r["tag_name"].as_str().unwrap_or_default().trim_start_matches('v').to_string(),
                prerelease: r["prerelease"].as_bool().unwrap_or(true) || r["draft"].as_bool().unwrap_or(false),
                name: a["name"].as_str().unwrap_or_default().to_string(),
                url: a["browser_download_url"].as_str().unwrap_or_default().to_string(),
                digest: a["digest"].as_str().map(String::from),
            });
        }
    }
    assets
}

/// RPM を取得し、GitHub が示すハッシュ値と一致することを確かめる。
pub fn download(env: &Env, asset: &ReleaseAsset) -> Outcome<PathBuf> {
    let bad = |why: &str| Problem::new(format!("mergerfs の RPM を取得できません。{why}"), "時間をおいて、もう一度試してください。");
    if !asset.url.starts_with(DOWNLOAD) || asset.name.contains('/') {
        return Err(bad("取得元が、公式の GitHub Releases ではありません。"));
    }
    let folder = env.paths.var("downloads");
    std::fs::create_dir_all(&folder).map_err(|e| bad(&e.to_string()))?;
    let to = folder.join(&asset.name);
    env.must(curl(&asset.url).arg("--output").arg(text(&to))).map_err(|p| bad(&p.cause))?;
    if let Some(expected) = asset.digest.as_ref().and_then(|d| d.strip_prefix("sha256:")) {
        let bytes = std::fs::read(&to).map_err(|e| bad(&e.to_string()))?;
        let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if actual != expected {
            let _ = std::fs::remove_file(&to);
            return Err(bad("ハッシュ値が一致しません。"));
        }
    }
    Ok(to)
}

pub fn install(env: &Env, what: &[String]) -> Outcome<()> {
    let mut cmd = Cmd::new("dnf", &["install", "--assumeyes"]).timeout(3600);
    cmd.args.extend(what.iter().cloned());
    let out = env.run(cmd)?;
    if out.ok() {
        return Ok(());
    }
    Err(Problem::new(format!("dnf が失敗しました（終了コード {}）。\n{}", out.code, out.tail(20)), "出力を確認して、もう一度試してください。"))
}
