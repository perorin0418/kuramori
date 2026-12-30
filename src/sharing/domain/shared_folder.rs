//! 家の中の端末に見せるフォルダと、smb.conf に書く設定。

use super::share_account::USER;
use super::trash_bin::FOLDER;
use super::shared::PoolAccess;
use crate::provisioning::domain::storage_pool::PoolState;

pub const NAME: &str = "pool";

const BEGIN: &str = "# >>> kuramori が書いた範囲（手で書き換えても、次に書き直すと消えます） >>>";
const END: &str = "# <<< kuramori が書いた範囲 <<<";

/// 受け付ける接続元。画面と同じく、家の中のアドレスだけにする。
const LAN: &str = "127. 10. 172.16.0.0/12 192.168. 169.254.0.0/16 ::1 fe80::/10 fc00::/7";

/// 端末から見せず、開けず、消せないようにする管理用のファイル（INV-0714）。
const HIDDEN: &str = "/.kuramori-*/.snapraid.content*/snapraid.content*/snapraid.parity*/*.kuramori-moving/";

/// 接続の受け付け方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedFolder {
    /// 保存できる。
    Available,
    /// 開くことだけができる。
    ReadOnly,
    /// 接続を受け付けない。
    Unavailable,
}

impl SharedFolder {
    pub fn for_pool(access: &PoolAccess) -> Self {
        match access.state {
            _ if !access.built => Self::Unavailable,
            PoolState::ReadWrite => Self::Available,
            PoolState::ReadOnly => Self::ReadOnly,
            PoolState::Unmounted => Self::Unavailable,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Available => "開くことも、保存もできます",
            Self::ReadOnly => "開くことだけができます（保存と削除はできません）",
            Self::Unavailable => "いまは接続できません",
        }
    }

    /// 人が書いた [global] に接続元の制限があるか。あると、pool の制限より優先される。
    pub fn has_global_hosts(conf: &str) -> bool {
        let mut global = true;
        conf.lines().map(str::trim).any(|line| {
            if let Some(section) = line.strip_prefix('[') {
                global = section.trim_end_matches(']').trim().eq_ignore_ascii_case("global");
                return false;
            }
            let Some((key, _)) = line.split_once('=') else { return false };
            let key = key.split_whitespace().collect::<String>().to_ascii_lowercase();
            global && !line.starts_with(['#', ';']) && ["hostsallow", "hostsdeny", "allowhosts", "denyhosts"].contains(&key.as_str())
        })
    }

    /// smb.conf に書く範囲。`path` はプールのフォルダ。
    pub fn block(self, path: &str, owner: &str) -> String {
        let (available, read_only) = match self {
            Self::Available => ("yes", "no"),
            Self::ReadOnly => ("yes", "yes"),
            Self::Unavailable => ("no", "yes"),
        };
        [
            BEGIN.to_string(),
            format!("[{NAME}]"),
            "   comment = kuramori".into(),
            format!("   path = {path}"),
            format!("   available = {available}"),
            "   browseable = yes".into(),
            format!("   read only = {read_only}"),
            "   guest ok = no".into(),
            format!("   valid users = {USER}"),
            format!("   force user = {owner}"),
            "   create mask = 0744".into(),
            "   directory mask = 0755".into(),
            format!("   hosts allow = {LAN}"),
            "   hosts deny = ALL".into(),
            // プールがマウントされていないときに、microSD のフォルダを見せない（INV-0703）。
            format!("   root preexec = /usr/bin/mountpoint -q \"{path}\""),
            "   root preexec close = yes".into(),
            format!("   veto files = {HIDDEN}"),
            "   delete veto files = no".into(),
            "   vfs objects = recycle".into(),
            // Samba は、パスが repository の文字列で始まるものを「ごみ箱の中」とみなして完全に消す。
            // ./ を付けないと「ごみ箱メモ.txt」も消える。./ を付けると自動では判定されなくなるので、
            // ごみ箱の中の削除は exclude_dir（フォルダー名の完全一致）で指定する。
            format!("   recycle:repository = ./{FOLDER}"),
            format!("   recycle:exclude_dir = {FOLDER}"),
            "   recycle:keeptree = yes".into(),
            "   recycle:versions = yes".into(),
            "   recycle:touch = yes".into(),
            "   recycle:directory_mode = 0755".into(),
            END.to_string(),
        ]
        .join("\n")
            + "\n"
    }

    /// 目印の範囲だけを `block` にした内容。範囲が無ければ、末尾に加える。
    pub fn replace(conf: &str, block: &str) -> String {
        let (mut before, mut after, mut at) = (String::new(), String::new(), 0);
        for line in conf.split_inclusive('\n') {
            match (at, line.trim_end()) {
                (0, l) if l == BEGIN => at = 1,
                (1, l) if l == END => at = 2,
                (0, _) => before.push_str(line),
                (2, _) => after.push_str(line),
                _ => {}
            }
        }
        // 終わりの目印が消されていたら、後ろの設定を失わないように、そのまま残して末尾に加える。
        if at == 1 {
            before = conf.replace(BEGIN, "");
        }
        if !before.is_empty() && !before.ends_with('\n') {
            before.push('\n');
        }
        format!("{before}{block}{after}")
    }
}
