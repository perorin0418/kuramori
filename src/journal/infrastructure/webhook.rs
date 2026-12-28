//! Discord の Webhook への送信と、URL の保存。

use crate::foundation::domain::port::Cmd;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::journal::domain::notification::MESSAGE_CHARS;
use std::path::PathBuf;

fn path(env: &Env) -> PathBuf {
    env.paths.etc("discord-webhook")
}

/// 設定された URL。無ければ None、読めなければ Err。
pub fn url(env: &Env) -> Outcome<Option<String>> {
    Ok(store::read_text(&path(env))?.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()))
}

/// https://discord.com/api/webhooks/<数字の ID>/<トークン> の形だけを受け付ける。
pub fn is_discord(url: &str) -> bool {
    let Some(rest) = ["https://discord.com/api/webhooks/", "https://discordapp.com/api/webhooks/"]
        .iter()
        .find_map(|p| url.strip_prefix(p))
    else {
        return false;
    };
    let Some((id, token)) = rest.split_once('/') else { return false };
    !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
        && !token.is_empty()
        && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn set(env: &Env, url: &str) -> Outcome<()> {
    let url = url.trim();
    if !is_discord(url) {
        return Err(Problem::new(
            "Discord の Webhook の URL ではありません。",
            "Discord のチャンネルの設定の「連携サービス」で作った、https://discord.com/api/webhooks/ で始まる URL を入力してください。",
        ));
    }
    store::write_atomic(&path(env), format!("{url}\n").as_bytes(), 0o600)
}

pub fn clear(env: &Env) -> Outcome<()> {
    store::remove(&path(env))
}

/// 送信する。URL は、ほかの人が見られるコマンドの引数に出さず、curl の標準入力で渡す。
pub fn send(env: &Env, url: &str, message: &str) -> Result<(), String> {
    let content: String = message.chars().take(MESSAGE_CHARS).collect();
    let body = serde_json::json!({ "content": content, "allowed_mentions": { "parse": [] } }).to_string();
    let config = format!(
        "url = \"{url}\"\nrequest = \"POST\"\nheader = \"Content-Type: application/json\"\ndata-raw = \"{}\"\n",
        body.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let cmd = Cmd::new(
        "curl",
        &["--silent", "--output", "/dev/null", "--write-out", "%{http_code}", "--max-time", "20", "--proto", "=https", "--config", "-"],
    )
    .stdin(config)
    .timeout(30);
    let out = env.exec.run(&cmd)?;
    let status = out.stdout.trim();
    if out.ok() && status.starts_with('2') {
        return Ok(());
    }
    Err(if out.ok() {
        format!("Discord が状態コード {status} を返しました")
    } else {
        format!("Discord に接続できません（curl の終了コード {}）", out.code)
    })
}
