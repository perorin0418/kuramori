//! `sudo kuramori code` の表示。確認コードを出すのは、ここだけ。

use crate::confirmation::application::confirmation::Confirmation;
use crate::foundation::domain::problem::{Outcome, Problem};

/// `uid` は、コマンドを実行したユーザー。
pub fn render(confirmation: &Confirmation, uid: u32) -> Outcome<String> {
    if uid != 0 {
        return Err(Problem::new("確認コードは、root だけが見られます。", "sudo kuramori code を実行してください。"));
    }
    let Some((view, code)) = confirmation.for_terminal()? else {
        return Ok("確認を待っている依頼はありません。画面で操作を依頼してから、もう一度実行してください。".into());
    };
    Ok(format!(
        "操作　：{}\n対象　：{}\n期限　：{} まで（あと {} 回間違えると取り消し）\n\n確認コード：{}\n\n操作と対象が画面と同じことを確かめてから、画面に入力してください。",
        view.operation.operation.label(),
        view.operation.display,
        view.expires_at.display(),
        view.remaining_tries,
        code
    ))
}
