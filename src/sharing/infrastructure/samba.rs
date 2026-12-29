//! Samba・SELinux・firewalld・systemd の操作。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::store;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

const SERVICE: &str = "smb";
const PURGE_TIMER: &str = "kuramori-purge.timer";

fn conf(env: &Env) -> PathBuf {
    env.paths.at("/etc/samba/smb.conf")
}

pub fn read_conf(env: &Env) -> Outcome<String> {
    store::read_text(&conf(env))?.ok_or_else(|| {
        Problem::new("/etc/samba/smb.conf がありません。", "samba を入れ直してから、もう一度実行してください。")
    })
}

/// 設定を書き換える。前の内容を残し、testparm に通らなければ元に戻す（INV-0704）。
pub fn write_conf(env: &Env, before: &str, after: &str) -> Outcome<()> {
    let path = conf(env);
    store::backup(&path, &env.now())?;
    put_conf(env, after)?;
    let checked = env.must(Cmd::new("testparm", &["-s"]).arg(text(&path)));
    let Err(p) = checked else { return Ok(()) };
    put_conf(env, before)?;
    Err(Problem::new(
        format!("書き換えた smb.conf が検査に通らないので、元の内容に戻しました。\n{}", p.cause),
        "/etc/samba/smb.conf の内容を確認してください。",
    ))
}

/// 前に読んだ内容へ戻す。
pub fn restore_conf(env: &Env, before: &str) -> Outcome<()> {
    put_conf(env, before)
}

/// 端末の smbclient なども読めるように、サービスの UMask に関係なく 0644 にする。
fn put_conf(env: &Env, content: &str) -> Outcome<()> {
    let path = conf(env);
    store::write_atomic(&path, content.as_bytes(), 0o644)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
        .map_err(|e| Problem::new(format!("smb.conf の権限を変えられませんでした：{e}"), "/etc/samba を確認してください。"))
}

pub fn ensure_user(env: &Env, user: &str) -> Outcome<()> {
    if env.run(Cmd::new("getent", &["passwd", user]))?.ok() {
        return Ok(());
    }
    let args = ["--no-create-home", "--home-dir", "/nonexistent", "--shell", "/sbin/nologin", user];
    env.must(Cmd::new("useradd", &args)).map(|_| ())
}

/// パスワードは、引数ではなく標準入力で渡す。
pub fn set_password(env: &Env, user: &str, password: &str) -> Outcome<()> {
    let out = env.run(Cmd::new("smbpasswd", &["-s", "-a", user]).stdin(format!("{password}\n{password}\n")))?;
    if out.ok() {
        return Ok(());
    }
    Err(Problem::new(
        format!("Samba のパスワードを設定できませんでした（終了コード {}）。", out.code),
        "Pi の端末で journalctl -u smb を実行して、内容を確認してください。",
    ))
}

/// 接続中の端末を、認証済みのセッションごと切断して、設定を読み直す。
pub fn restart(env: &Env) -> Outcome<()> {
    env.must(Cmd::new("systemctl", &["restart", SERVICE])).map(|_| ())
}

pub fn enable(env: &Env) -> Outcome<()> {
    env.must(Cmd::new("systemctl", &["enable", SERVICE]))?;
    env.must(Cmd::new("systemctl", &["enable", "--now", PURGE_TIMER])).map(|_| ())
}

/// 共有に要る許可だけを加える。SELinux は無効にしない。
pub fn allow(env: &Env) -> Outcome<()> {
    let enforced = env.run(Cmd::new("getenforce", &[])).is_ok_and(|o| o.ok() && o.stdout.trim() != "Disabled");
    if enforced {
        // プール（mergerfs）は FUSE なので、この許可が無いと smbd は開けない。
        env.must(Cmd::new("setsebool", &["-P", "samba_share_fusefs", "on"]).timeout(600))?;
    }
    if env.run(Cmd::new("firewall-cmd", &["--state"])).is_ok_and(|o| o.ok()) {
        env.must(Cmd::new("firewall-cmd", &["--quiet", "--permanent", "--add-service=samba"]))?;
        env.must(Cmd::new("firewall-cmd", &["--quiet", "--add-service=samba"]))?;
    }
    Ok(())
}
