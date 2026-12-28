//! dnf と rpm、mergerfs の RPM を置いた GitHub Releases。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::provisioning::domain::software_setup::{MergerfsRpm, ReleaseAsset, RpmSource, pick_mergerfs};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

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

fn curl(url: &str, seconds: u64) -> Cmd {
    let limit = seconds.to_string();
    Cmd::new("curl", &["--silent", "--show-error", "--fail", "--location", "--proto", "=https", "--max-time", &limit, "--user-agent", "kuramori", url])
        .timeout(seconds + 30)
}

/// 公式のリリースを先に調べ、合う RPM が無いと確かめたときだけ、このアプリのリリースを調べる。
pub fn find_mergerfs(env: &Env, fedora: &str, arch: &str) -> Outcome<MergerfsRpm> {
    for source in [RpmSource::Official, RpmSource::Own] {
        if let Some(asset) = pick_mergerfs(&releases(env, source)?, fedora, arch) {
            return Ok(MergerfsRpm { source, asset: asset.clone() });
        }
    }
    Err(Problem::new(
        format!("Fedora {fedora}（{arch}）に合う mergerfs 2.41.0 以上の RPM が、公式のリリースにも、kuramori のリリースにもありません。"),
        "kuramori の新しいリリース（https://github.com/perorin0418/kuramori/releases）を待って更新するか、公式の手順（https://github.com/trapexit/mergerfs の「Build」）で RPM を作って入れてください。",
    ))
}

fn releases(env: &Env, source: RpmSource) -> Outcome<Vec<ReleaseAsset>> {
    let whose = match source {
        RpmSource::Official => "公式の mergerfs",
        RpmSource::Own => "kuramori",
    };
    let bad = |why: &str| {
        Problem::new(
            format!("{whose} のリリースの一覧を読めません。\n{why}"),
            "Pi がインターネットに接続しているかを確認して、5 分ほど待ってから、もう一度試してください。",
        )
    };
    let url = format!("https://api.github.com/repos/{}/releases?per_page=100", source.repository());
    let out = env.must(curl(&url, 20)).map_err(|p| bad(&p.cause))?;
    let list: Value = serde_json::from_str(&out.stdout).map_err(|e| bad(&e.to_string()))?;
    parse_releases(&list).ok_or_else(|| bad("GitHub の応答が、リリースの一覧ではありません。"))
}

/// 一覧でない応答は None。「合う RPM が無い」と取り違えない。
fn parse_releases(v: &Value) -> Option<Vec<ReleaseAsset>> {
    let mut assets = Vec::new();
    for r in v.as_array()? {
        for a in r["assets"].as_array()? {
            assets.push(ReleaseAsset {
                published: r["published_at"].as_str().unwrap_or_default().to_string(),
                prerelease: r["prerelease"].as_bool().unwrap_or(true) || r["draft"].as_bool().unwrap_or(false),
                name: a["name"].as_str().unwrap_or_default().to_string(),
                url: a["browser_download_url"].as_str().unwrap_or_default().to_string(),
                digest: a["digest"].as_str().map(String::from),
            });
        }
    }
    Some(assets)
}

/// RPM を取得し、GitHub が示すハッシュ値と一致することを確かめる。
pub fn download(env: &Env, rpm: &MergerfsRpm) -> Outcome<PathBuf> {
    let asset = &rpm.asset;
    let bad = |why: &str| Problem::new(format!("mergerfs の RPM を取得できません。{why}何も入れていません。"), "時間をおいて、もう一度試してください。");
    if !asset.url.starts_with(&format!("https://github.com/{}/releases/download/", rpm.source.repository())) || asset.name.contains('/') {
        return Err(bad("取得元が、示した GitHub Releases ではありません。"));
    }
    let expected = asset
        .digest
        .as_ref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or_else(|| bad("GitHub がハッシュ値を示していないので、正しい RPM かを確かめられません。"))?;
    let folder = env.paths.var("downloads");
    std::fs::create_dir_all(&folder).map_err(|e| bad(&format!("{e}\n")))?;
    let to = folder.join(&asset.name);
    env.must(curl(&asset.url, 300).arg("--output").arg(text(&to))).map_err(|p| bad(&format!("{}\n", p.cause)))?;
    let bytes = std::fs::read(&to).map_err(|e| bad(&format!("{e}\n")))?;
    let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        let _ = std::fs::remove_file(&to);
        return Err(bad("ハッシュ値が、GitHub の示す値と一致しません。"));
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
