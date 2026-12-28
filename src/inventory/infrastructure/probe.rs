//! ディスクを読み取り専用で調べるコマンドの実行と、出力の読み取り。

use crate::foundation::domain::port::{Cmd, Output};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, text};
use crate::inventory::domain::disk_health::{Sign, SignKind, SmartValues};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// lsblk の 1 台。`parts` は、パーティションや暗号化の中まで含めた子孫。
#[derive(Clone, Debug, Default)]
pub struct Block {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub kind: String,
    pub fstype: String,
    pub uuid: String,
    pub model: String,
    pub serial: String,
    pub mountpoints: Vec<String>,
    pub parts: Vec<Block>,
}

fn string(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().trim().to_string()
}

fn block(v: &Value) -> Block {
    let mut parts = Vec::new();
    for child in v["children"].as_array().into_iter().flatten() {
        let mut b = block(child);
        let nested = std::mem::take(&mut b.parts);
        parts.push(b);
        parts.extend(nested);
    }
    Block {
        name: string(v, "name"),
        path: string(v, "path"),
        size: v["size"].as_u64().or_else(|| v["size"].as_str().and_then(|s| s.parse().ok())).unwrap_or(0),
        kind: string(v, "type"),
        fstype: string(v, "fstype"),
        uuid: string(v, "uuid").to_lowercase(),
        model: string(v, "model"),
        serial: string(v, "serial"),
        mountpoints: v["mountpoints"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(String::from)).collect(),
        parts,
    }
}

impl Block {
    pub fn all_mounts(&self) -> Vec<String> {
        self.mountpoints.iter().chain(self.parts.iter().flat_map(|p| &p.mountpoints)).cloned().collect()
    }

    pub fn holds_os(&self) -> bool {
        self.all_mounts().iter().any(|m| m == "/" || m == "/boot" || m.starts_with("/boot/") || m == "[SWAP]" || m == "/usr")
    }

    /// 中身の種類が分からないパーティションがあるか。
    pub fn has_unknown_part(&self) -> bool {
        self.parts.iter().any(|p| p.kind == "part" && p.fstype.is_empty())
    }

    /// ファイルシステムのある部分（ディスク全体に直接作ったものも含む）。
    pub fn filesystems(&self) -> Vec<&Block> {
        std::iter::once(self).chain(&self.parts).filter(|b| !b.fstype.is_empty()).collect()
    }
}

pub fn blocks(env: &Env) -> Outcome<Vec<Block>> {
    let out = env.must(Cmd::new(
        "lsblk",
        &["--json", "--bytes", "--output", "NAME,PATH,SIZE,TYPE,FSTYPE,UUID,MODEL,SERIAL,MOUNTPOINTS"],
    ))?;
    let v: Value = serde_json::from_str(&out.stdout)
        .map_err(|e| Problem::new(format!("lsblk の出力を読めません: {e}"), "もう一度調べ直してください。"))?;
    Ok(v["blockdevices"]
        .as_array()
        .into_iter()
        .flatten()
        .map(block)
        .filter(|b| b.kind == "disk" && b.size > 0 && !b.name.starts_with("zram") && !b.name.starts_with("ram"))
        .collect())
}

/// 接続位置（USB の差し込み口）。USB でなければ、sysfs の上の場所。
pub fn port(env: &Env, name: &str) -> String {
    let Ok(target) = fs::read_link(env.paths.at("/sys/block").join(name)) else { return String::new() };
    let parts: Vec<String> = target.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if let Some(usb) = parts.iter().rev().find(|p| is_usb_port(p)) {
        return usb.clone();
    }
    parts.iter().rev().nth(1).cloned().unwrap_or_default()
}

fn is_usb_port(text: &str) -> bool {
    let Some((bus, rest)) = text.split_once('-') else { return false };
    !bus.is_empty()
        && bus.chars().all(|c| c.is_ascii_digit())
        && !rest.is_empty()
        && rest.split('.').all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// USB の接続速度（Mbps）。5000 以上なら USB 3。
pub fn speed(env: &Env, port: &str) -> Option<u32> {
    fs::read_to_string(env.paths.at("/sys/bus/usb/devices").join(port).join("speed")).ok()?.trim().parse().ok()
}

pub fn by_id(env: &Env, name: &str) -> String {
    let mut names: Vec<String> = fs::read_dir(env.paths.at("/dev/disk/by-id"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| fs::read_link(e.path()).is_ok_and(|t| t.file_name().is_some_and(|f| f == name)))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.into_iter().next().unwrap_or_default()
}

/// パーティションの表やファイルシステムの印があるか。読めなければ None。
pub fn has_signature(env: &Env, device: &str) -> Option<bool> {
    let out = env.run(Cmd::new("wipefs", &["--no-act", "--noheadings", "--output", "TYPE", device])).ok()?;
    out.ok().then(|| !out.stdout.trim().is_empty())
}

pub struct Contents {
    pub folders: Vec<String>,
    pub used_bytes: u64,
    pub register_copy: Option<String>,
}

pub const REGISTER_COPY: &str = ".kuramori-register.json";

/// 一部でも読めなければ None。
fn read_contents(env: &Env, at: &Path) -> Option<Contents> {
    let entries: Vec<fs::DirEntry> = fs::read_dir(at).ok()?.collect::<Result<_, _>>().ok()?;
    let mut folders: Vec<String> = entries.iter().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    folders.sort();
    let used = env.run(Cmd::new("df", &["--block-size=1", "--output=used"]).arg(text(at))).ok()?;
    let used_bytes = used.stdout.lines().last().and_then(|l| l.trim().parse().ok())?;
    let register_copy = match fs::read_to_string(at.join(REGISTER_COPY)) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        // あるが読めない。無いものとはせず、壊れたコピーとして扱わせる。
        Err(_) => Some(String::new()),
    };
    Some(Contents { folders, used_bytes, register_copy })
}

/// 読み取り専用で一時的にマウントして、中を読む。ジャーナルの再生も止めて、HDD に何も書き込まない（INV-0101）。
pub fn look_inside(env: &Env, part: &Block) -> Option<Contents> {
    if let Some(at) = part.mountpoints.iter().find(|m| m.starts_with('/')) {
        return read_contents(env, Path::new(at));
    }
    let options = match part.fstype.as_str() {
        "xfs" => "ro,norecovery,nouuid",
        "ext3" | "ext4" => "ro,noload",
        "btrfs" => "ro,rescue=nologreplay",
        "swap" | "LVM2_member" | "crypto_LUKS" | "linux_raid_member" => return None,
        _ => "ro",
    };
    let at = env.paths.run("survey");
    fs::create_dir_all(&at).ok()?;
    let mount = Cmd::new("mount", &["-t", &part.fstype, "-o", &format!("{options},nosuid,nodev,noexec"), &part.path]);
    if !env.run(mount.arg(text(&at))).is_ok_and(|o| o.ok()) {
        return None;
    }
    let contents = read_contents(env, &at);
    let gone = env.run(Cmd::new("umount", &[]).arg(text(&at)));
    if !gone.is_ok_and(|o| o.ok()) {
        let _ = env.run(Cmd::new("umount", &["-l"]).arg(text(&at)));
    }
    contents
}

/// smartctl の出力から値を読む。属性の表が無ければ、セクターの数が分からないので None。
pub fn parse_smart(out: &Output) -> Option<SmartValues> {
    let v: Value = serde_json::from_str(&out.stdout).ok()?;
    let passed = v["smart_status"]["passed"].as_bool()?;
    let table = v["ata_smart_attributes"]["table"].as_array().filter(|t| !t.is_empty())?;
    let raw = |id: u64| table.iter().find(|a| a["id"].as_u64() == Some(id)).and_then(|a| a["raw"]["value"].as_u64()).unwrap_or(0);
    Some(SmartValues { failed: !passed, reallocated: raw(5), pending: raw(197), uncorrectable: raw(198), verdict_only: false })
}

fn says_failed(out: &Output) -> bool {
    serde_json::from_str::<Value>(&out.stdout).is_ok_and(|v| v["smart_status"]["passed"] == Value::Bool(false))
}

/// SMART の値。smartctl を起動できなければ Err、動いたが読めなければ None。
pub fn smart(env: &Env, device: &str) -> Outcome<Option<SmartValues>> {
    let plain = env.run(Cmd::new("smartctl", &["--json", "--all", device]))?;
    if let Some(values) = parse_smart(&plain) {
        return Ok(Some(values));
    }
    let sat = env.run(Cmd::new("smartctl", &["--json", "--all", "-d", "sat", device]))?;
    // 属性を読めなくても、総合判定の不合格は見逃さない。
    let failed = || (says_failed(&plain) || says_failed(&sat)).then(|| SmartValues { failed: true, verdict_only: true, ..Default::default() });
    Ok(parse_smart(&sat).or_else(failed))
}

/// カーネルのログの 1 件。
#[derive(Clone, Debug)]
pub struct KernelLine {
    pub message: String,
    pub at: Timestamp,
    pub boot_id: String,
    pub position: String,
}

#[derive(Clone, Debug)]
pub enum Since {
    ThisBoot,
    After(String),
    All,
}

pub fn kernel_log(env: &Env, since: &Since) -> Outcome<Vec<KernelLine>> {
    let mut cmd = Cmd::new("journalctl", &["--quiet", "--no-pager", "--output=json", "_TRANSPORT=kernel"]);
    match since {
        Since::ThisBoot => cmd = cmd.arg("--boot"),
        Since::After(position) if !position.is_empty() => cmd = cmd.arg(format!("--after-cursor={position}")),
        _ => {}
    }
    let out = env.must(cmd)?;
    Ok(parse_kernel_log(&out.stdout, &env.now()))
}

/// いまの、カーネルのログの最後の位置。
pub fn last_position(env: &Env) -> Outcome<String> {
    let out = env.must(Cmd::new("journalctl", &["--quiet", "--no-pager", "--output=json", "--lines=1", "_TRANSPORT=kernel"]))?;
    Ok(parse_kernel_log(&out.stdout, &env.now()).pop().map(|l| l.position).unwrap_or_default())
}

pub fn parse_kernel_log(text: &str, now: &Timestamp) -> Vec<KernelLine> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| {
            Some(KernelLine {
                message: v["MESSAGE"].as_str()?.to_string(),
                at: v["__REALTIME_TIMESTAMP"].as_str()?.parse().ok().and_then(|m| Timestamp::from_micros(m, now))?,
                boot_id: string(&v, "_BOOT_ID"),
                position: string(&v, "__CURSOR"),
            })
        })
        .collect()
}

pub fn boot_id(env: &Env) -> String {
    fs::read_to_string(env.paths.at("/proc/sys/kernel/random/boot_id")).unwrap_or_default().trim().replace('-', "")
}

/// 1 台の HDD に当たる記録だけを取り出す。電圧不足は、どの HDD にも影響するので、すべての HDD の兆候にする。
/// `is_mine` は、起動の ID と sdb などの名前から、この HDD の記録かを答える。
pub fn events_for(lines: &[KernelLine], port: &str, is_mine: impl Fn(&str, &str) -> bool) -> Vec<Sign> {
    lines
        .iter()
        .filter_map(|l| {
            let lower = l.message.to_lowercase();
            let kind = if lower.contains("under-voltage detected") || lower.contains("undervoltage detected") {
                SignKind::UnderVoltage
            } else if !port.is_empty() && lower.starts_with(&format!("usb {port}: usb disconnect")) {
                SignKind::UsbDisconnect
            } else if (lower.contains("i/o error") || lower.contains("critical medium error"))
                && device_names_in(&lower).any(|n| is_mine(&l.boot_id, n))
            {
                SignKind::IoError
            } else {
                return None;
            };
            Some(Sign { kind, value: 1, at: l.at, boot_id: l.boot_id.clone(), position: l.position.clone() })
        })
        .collect()
}

/// 「dev sdb」「[sdb]」「dev sdb1」などに出ている、ディスクの名前。
fn device_names_in(message: &str) -> impl Iterator<Item = &str> {
    message
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit()))
        .filter(|w| w.len() > 2 && w.starts_with("sd") && w.chars().all(|c| c.is_ascii_lowercase()))
}
