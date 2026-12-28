//! 必要なソフトと、mergerfs の RPM の選び方。

use crate::foundation::domain::problem::Outcome;
use serde::{Deserialize, Serialize};

pub const PACKAGES: [&str; 5] = ["snapraid", "mergerfs", "xfsprogs", "smartmontools", "gdisk"];
const MERGERFS_MINIMUM: [u64; 3] = [2, 41, 0];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoftwareStatus {
    Installed,
    Missing,
    TooOld,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoftwareItem {
    pub name: String,
    pub version: Option<String>,
    pub status: SoftwareStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoftwareSetup {
    pub items: Vec<SoftwareItem>,
}

impl SoftwareSetup {
    pub fn judge(name: &str, version: Option<String>) -> SoftwareItem {
        let status = match &version {
            None => SoftwareStatus::Missing,
            Some(v) if name == "mergerfs" && numbers(v) < MERGERFS_MINIMUM.to_vec() => SoftwareStatus::TooOld,
            Some(_) => SoftwareStatus::Installed,
        };
        SoftwareItem { name: name.to_string(), version, status }
    }

    pub fn is_ready(&self) -> bool {
        self.items.iter().all(|i| i.status == SoftwareStatus::Installed)
    }

    pub fn needed(&self) -> Vec<&SoftwareItem> {
        self.items.iter().filter(|i| i.status != SoftwareStatus::Installed).collect()
    }
}

pub fn numbers(version: &str) -> Vec<u64> {
    version.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// mergerfs の RPM の取得元。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RpmSource {
    /// mergerfs の公式のリリース。
    Official,
    /// このアプリのリリース。公式のソースを変えずに作った RPM を置く。
    Own,
}

impl RpmSource {
    pub fn repository(self) -> &'static str {
        match self {
            Self::Official => "trapexit/mergerfs",
            Self::Own => "perorin0418/kuramori",
        }
    }
}

/// 人に示してから入れる、mergerfs の RPM。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergerfsRpm {
    pub source: RpmSource,
    pub asset: ReleaseAsset,
}

impl MergerfsRpm {
    /// 示したものと、入れるものが同じかを比べる値。
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.source.repository(), self.asset.name, self.asset.digest.as_deref().unwrap_or("-"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    /// 公開の日時（RFC 3339 の UTC。文字列の順が、日時の順になる）。
    pub published: String,
    pub prerelease: bool,
    pub name: String,
    pub url: String,
    pub digest: Option<String>,
}

impl ReleaseAsset {
    /// mergerfs のバージョン。このアプリのリリースのタグは kuramori のバージョンなので、ファイル名から読む。
    pub fn version(&self) -> Vec<u64> {
        numbers(self.name.trim_start_matches("mergerfs-").split('-').next().unwrap_or_default())
    }
}

/// 公式を先にし、その一覧を読めて、合うものが無いと確かめたときだけ、このアプリのリリースから選ぶ（INV-0202）。
/// `read` は、一覧を読めなければ誤りを返す。そのときは切り替えずに中止する。
pub fn choose_mergerfs(fedora: &str, arch: &str, read: impl Fn(RpmSource) -> Outcome<Vec<ReleaseAsset>>) -> Outcome<Option<MergerfsRpm>> {
    for source in [RpmSource::Official, RpmSource::Own] {
        if let Some(asset) = pick_mergerfs(&read(source)?, fedora, arch) {
            return Ok(Some(MergerfsRpm { source, asset: asset.clone() }));
        }
    }
    Ok(None)
}

/// 正式版のうち、2.41.0 以上で、Fedora のバージョンと CPU の種類の両方に合う、いちばん新しい RPM。
/// 同じバージョンが複数あれば、後から公開したもの。
fn pick_mergerfs<'a>(assets: &'a [ReleaseAsset], fedora: &str, arch: &str) -> Option<&'a ReleaseAsset> {
    let suffix = format!(".fc{fedora}.{arch}.rpm");
    assets
        .iter()
        .filter(|a| !a.prerelease && a.name.starts_with("mergerfs-") && a.name.ends_with(&suffix))
        .filter(|a| !a.name.contains("debuginfo") && !a.name.contains("debugsource"))
        .filter(|a| a.version() >= MERGERFS_MINIMUM.to_vec())
        .max_by_key(|a| (a.version(), a.published.clone()))
}
