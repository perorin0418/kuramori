//! 必要なソフトと、mergerfs の RPM の選び方。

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub version: String,
    pub prerelease: bool,
    pub name: String,
    pub url: String,
    pub digest: Option<String>,
}

/// 正式版のうち、2.41.0 以上で、Fedora のバージョンと CPU の種類の両方に合う、いちばん新しい RPM。
pub fn pick_mergerfs<'a>(assets: &'a [ReleaseAsset], fedora: &str, arch: &str) -> Option<&'a ReleaseAsset> {
    let suffix = format!(".fc{fedora}.{arch}.rpm");
    assets
        .iter()
        .filter(|a| !a.prerelease && a.name.starts_with("mergerfs-") && a.name.ends_with(&suffix))
        .filter(|a| !a.name.contains("debuginfo") && !a.name.contains("debugsource"))
        .filter(|a| numbers(&a.version) >= MERGERFS_MINIMUM.to_vec())
        .max_by_key(|a| numbers(&a.version))
}
