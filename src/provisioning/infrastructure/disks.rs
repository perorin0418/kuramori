//! HDD のマウント・点検・初期化と、プールのマウント。

use super::fstab::mergerfs_options;
use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::mounts::{self, Mount};
use crate::inventory::domain::disk_survey::SurveyedDisk;
use crate::inventory::infrastructure::probe;
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::domain::storage_layout::{DiskState, LayoutEntry, StorageLayout};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// 止まっている HDD が回り始めるまでの時間を見込む。
const READ_TIMEOUT: u64 = 60;

/// マウント先のフォルダを作り、マウントされていない間は書き込めないようにする（INV-0206）。
pub fn prepare_mountpoint(env: &Env, folder: &Path) -> Outcome<()> {
    if mounts::at(&mounts::list(env)?, &text(folder)).is_some() {
        return Ok(());
    }
    let failed = |e: std::io::Error| {
        Problem::new(format!("{} を用意できません: {e}", folder.display()), "root で動いているかを確認してください。")
    };
    fs::create_dir_all(folder).map_err(failed)?;
    if fs::metadata(folder).map_err(failed)?.permissions().mode() & 0o777 != 0 {
        if fs::read_dir(folder).map_err(failed)?.next().is_some() {
            return Err(Problem::new(
                format!("マウント先の {} に、既にファイルがあります。", folder.display()),
                "中のファイルを別の場所へ移してから、もう一度実行してください。",
            ));
        }
        fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).map_err(failed)?;
    }
    env.must(Cmd::new("chattr", &["+i"]).arg(text(folder))).map(|_| ()).map_err(|p| {
        Problem::new(
            format!("{} を書き込み禁止にできません。\n{}", folder.display(), p.cause),
            "OS のファイルシステムが chattr +i に対応しているかを確認してください。",
        )
    })
}

/// 正しい UUID でマウントされていて、実際に読めるか。一覧を得られなければ Err。
pub fn states(env: &Env, layout: &StorageLayout) -> Outcome<Vec<(DiskSlot, DiskState)>> {
    let mounted = mounts::list(env)?;
    Ok(layout.entries.iter().map(|(slot, e)| (*slot, state(env, e, &mounted))).collect())
}

fn state(env: &Env, entry: &LayoutEntry, mounted: &[Mount]) -> DiskState {
    match mounts::at(mounted, &entry.mount) {
        None => DiskState::NotMounted,
        Some(m) if m.uuid != entry.uuid => DiskState::WrongUuid(m.uuid.clone()),
        Some(m) => {
            // USB が切れても、マウントの一覧とキャッシュは残ることがある。HDD から直接読んで確かめる。
            let input = format!("if={}", m.source);
            let raw = Cmd::new("dd", &[&input, "of=/dev/null", "bs=4096", "count=1", "iflag=direct", "status=none"]);
            let list = Cmd::new("ls", &["-A", &entry.mount]);
            let ok = [raw, list].into_iter().all(|c| env.run(c.timeout(READ_TIMEOUT)).is_ok_and(|o| o.ok()));
            if ok { DiskState::Ready } else { DiskState::Unreadable }
        }
    }
}

/// マウントした HDD の大きさと、使っている量（バイト）。読めなければ None。
pub fn usage(env: &Env, mount: &str) -> Option<(u64, u64)> {
    let out = env.run(Cmd::new("df", &["--block-size=1", "--output=size,used", mount]).timeout(READ_TIMEOUT)).ok().filter(|o| o.ok())?;
    let mut numbers = out.stdout.lines().last()?.split_whitespace().map(|n| n.parse::<u64>());
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

pub fn mount_disk(env: &Env, entry: &LayoutEntry) -> Outcome<()> {
    env.must(Cmd::new("mount", &[&entry.mount])).map(|_| ())
}

/// 外れた HDD でも必ず切り離す。
pub fn unmount(env: &Env, target: &str) -> Outcome<()> {
    if mounts::at(&mounts::list(env)?, target).is_none() || env.run(Cmd::new("umount", &[target])).is_ok_and(|o| o.ok()) {
        return Ok(());
    }
    env.must(Cmd::new("umount", &["-l", target])).map(|_| ())
}

/// プールを切り離す。`cut_writers` なら、書き込みのために開いているファイルも、その場で使えなくする。
pub fn unmount_pool(env: &Env, cut_writers: bool) -> Outcome<()> {
    let target = text(&env.paths.pool());
    if mounts::at(&mounts::list(env)?, &target).is_none() || env.run(Cmd::new("umount", &[&target])).is_ok_and(|o| o.ok()) {
        return Ok(());
    }
    let how: &[&str] = if cut_writers { &["-f", "-l"] } else { &["-l"] };
    env.must(Cmd::new("umount", how).arg(target)).map(|_| ())
}

/// プールをマウントするコマンド。mergerfs は常駐するので、kuramori のサービスとは別の単位（scope）で動かす。
/// 同じ単位で動かすと、kuramori の停止や更新のときに mergerfs も終了し、プールを使えなくなる。
fn pool_mount(args: &[&str]) -> Cmd {
    Cmd::new("systemd-run", &[&["--scope", "--collect", "--quiet", "--", "mount"], args].concat())
}

/// fstab の行のとおりにマウントする。
pub fn mount_pool(env: &Env) -> Outcome<()> {
    env.must(pool_mount(&[]).arg(text(&env.paths.pool())).timeout(240)).map(|_| ())
}

/// 残った HDD だけを、読み取り専用でまとめる。
pub fn mount_pool_degraded(env: &Env, branches: &[String], minfree: u64) -> Outcome<()> {
    env.must(
        pool_mount(&["-t", "mergerfs", "-o", &mergerfs_options(minfree, true), &branches.join(":")])
            .arg(text(&env.paths.pool())),
    )
    .map(|_| ())
}

/// プールの最上位の所有者を設定する。最上位は、データ用の各 HDD の最上位にある。
pub fn set_owner(env: &Env, layout: &StorageLayout, owner: &str) -> Outcome<()> {
    for slot in layout.entries.keys().copied().filter(DiskSlot::is_data).collect::<Vec<_>>() {
        if let Some(e) = layout.entries.get(&slot) {
            env.must(Cmd::new("chown", &[&format!("{owner}:"), &e.mount]))?;
        }
    }
    Ok(())
}

/// 書き込む直前に、その名前がまだ確認した HDD を指していることを確かめる。
/// USB が切れてつながり直すと、sdb などの名前は別の HDD に付くことがある（INV-0210）。
fn same_disk(env: &Env, disk: &SurveyedDisk) -> Outcome<probe::Block> {
    let i = &disk.identity;
    let same = |b: &probe::Block| {
        (&b.serial, &b.model, b.size) == (&i.serial, &i.model, i.capacity.0) && probe::port(env, &b.name) == i.port && b.all_mounts().is_empty()
    };
    probe::blocks(env)?.into_iter().find(|b| b.path == disk.device).filter(same).ok_or_else(|| {
        Problem::new(
            format!("{} が、確認した HDD ではなくなったので、書き込みを止めました。", disk.device),
            "USB の接続と電源を確認し、HDD を調べ直してから、初期化の依頼からやり直してください。",
        )
    })
}

/// GPT のパーティションを 1 つ作り、割り当て名をラベルにした XFS にする。
pub fn format(env: &Env, disk: &SurveyedDisk, slot: DiskSlot, uuid: &str) -> Outcome<()> {
    let device = disk.device.as_str();
    same_disk(env, disk)?;
    env.must(Cmd::new("sgdisk", &["--zap-all", device]))?;
    same_disk(env, disk)?;
    env.must(Cmd::new("wipefs", &["--all", device]))?;
    same_disk(env, disk)?;
    let name = format!("--change-name=1:{slot}");
    env.must(Cmd::new("sgdisk", &["--new=1:0:0", "--typecode=1:8300", &name, device]))?;
    env.must(Cmd::new("udevadm", &["settle"]))?;
    let part = Some(same_disk(env, disk)?)
        .filter(|b| b.parts.len() == 1)
        .map(|b| b.parts[0].path.clone())
        .ok_or_else(|| Problem::new("作ったパーティションが見つかりません。", "HDD の接続を確認して、もう一度依頼してください。"))?;
    env.must(Cmd::new("mkfs.xfs", &["-f", "-L", &slot.name(), "-m", &format!("uuid={uuid}"), &part]).timeout(1800))?;
    env.must(Cmd::new("udevadm", &["settle"]))?;
    Ok(())
}

/// 管理用のファイル。名前・内容・更新日時は、割り当て名ごとに決まった値にする（INV-0223）。
pub fn write_keep_file(env: &Env, slot: DiskSlot) -> Outcome<()> {
    if slot.is_parity() {
        return Ok(());
    }
    write_keep_file_in(&env.paths.disk(&slot.name()), slot)
}

/// `folder` に番兵ファイルを作る。内容と更新時刻は、割り当て名だけで決まる。
pub fn write_keep_file_in(folder: &std::path::Path, slot: DiskSlot) -> Outcome<()> {
    let path = folder.join(keep_name(slot));
    let content = format!("kuramori {slot}\nこのファイルは消さないでください。{slot} のファイルをすべて削除しても sync できるようにするためのものです。\n");
    // 2020-01-01T00:00:00 UTC に、割り当て名ごとの秒とナノ秒を足す。
    let n = u64::from(slot.number()) + 1;
    let time = std::time::UNIX_EPOCH + std::time::Duration::new(1_577_836_800 + n, 123_456_000 + n as u32);
    let attempt = || {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        std::io::Write::write_all(&mut f, content.as_bytes())?;
        f.set_modified(time)?;
        f.sync_all()
    };
    match attempt() {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            Err(Problem::new(format!("{} を作れません: {e}", path.display()), "HDD の接続を確認してください。"))
        }
        _ => Ok(()),
    }
}

pub fn keep_name(slot: DiskSlot) -> String {
    format!(".kuramori-keep-{slot}")
}
