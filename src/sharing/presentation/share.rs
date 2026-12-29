//! 「共有」の画面。

use crate::confirmation::presentation::panel::{CANCEL, Panel};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::presentation::html::{Html, Press, Tone, button, details, form, notice, section, submit, working};
use crate::foundation::presentation::screen::{Action, Desk};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::provisioning::application::pool::Pool;
use crate::sharing::application::sharing::Sharing;
use crate::sharing::application::trash::Trash;
use crate::sharing::domain::share_account::{RULE, USER};
use crate::sharing::domain::shared_folder::{NAME, SharedFolder};

pub const ACTIONS: &[Action] = &[
    Action { path: "/share/install", page: "/share", done: "ソフトの導入を始めました。", run: install },
    Action { path: "/share/password", page: "/share", done: "受け付けました。確認コードを入力すると、パスワードを設定します。", run: request },
    Action { path: "/share/password/confirm", page: "/share", done: "確認できました。パスワードを設定しています。", run: confirm },
    Action { path: "/share/enable", page: "/share", done: "共有を始めています。", run: enable },
];

fn sharing(desk: &Desk) -> Sharing {
    Sharing::new(desk.env.clone())
}

fn install(desk: &Desk, _: &Form) -> Outcome<()> {
    let sharing = sharing(desk);
    desk.jobs.start("共有のソフトの導入", desk.env.now(), move || sharing.install_software())
}

fn request(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let password = form.get("password");
    if password != form.get("again") {
        return Err(Problem::new("2 回入力したパスワードが違います。", "同じパスワードを、2 回入力してください。"));
    }
    sharing(desk).request_password(password).map(|_| ())
}

fn confirm(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let sharing = sharing(desk);
    let confirmed = sharing.confirm_password(form.get("id"), form.get("code"))?;
    desk.jobs.start("共有のパスワードの設定", desk.env.now(), move || sharing.set_password(confirmed))
}

fn enable(desk: &Desk, _: &Form) -> Outcome<()> {
    let sharing = sharing(desk);
    desk.jobs.start("共有の開始", desk.env.now(), move || sharing.enable())
}

/// データ用の HDD の空きが少ないときの警告。共有を使っていなければ出さない。
pub fn low_space(desk: &Desk) -> Outcome<Html> {
    if !sharing(desk).state()?.enabled || !Trash::new(desk.env.clone()).is_low_on_space()? {
        return Ok(Html::none());
    }
    Ok(notice(
        Tone::Warn,
        "HDD の空きが少なくなっています",
        html!("<p>データ用の 4 台の空きが、どれも 50 GB を下回っています。共有から削除したファイルをごみ箱へ移せないと、完全に消えます。大事なファイルを消す前に、空きを増やしてください。</p>"),
    ))
}

pub fn page(desk: &Desk) -> Outcome<Html> {
    let sharing = sharing(desk);
    let access = Pool::new(desk.env.clone()).access()?;
    if !access.built {
        return Ok(section(
            "まだ使えません",
            html!(r#"<p>先に、HDD をまとめて NAS を作ります。</p><p><a class="button main" href="/build">「構築」を開く</a></p>"#),
        ));
    }
    let missing = sharing.missing_software()?;
    if !missing.is_empty() {
        return Ok(section(
            "1. ソフトを入れる",
            html!(
                "<p>共有には、次のソフトを使います。Fedora の公式の配布元から、インターネットで取得します。</p><ul>{}</ul>{}",
                Html::join(missing.iter().map(|m| html!("<li>{}</li>", m))),
                button("/share/install", Press::Main, "この内容で入れる", &[])
            ),
        ));
    }
    let state = sharing.state()?;
    let folder = SharedFolder::for_pool(&access);
    let now = if state.enabled {
        let tone = match folder {
            SharedFolder::Available => Tone::Good,
            SharedFolder::ReadOnly => Tone::Warn,
            SharedFolder::Unavailable => Tone::Bad,
        };
        section(
            "つなぎ方",
            html!(
                r#"{}<dl class="facts"><div><dt>接続先</dt><dd><code>smb://{}/{}</code></dd></div><div><dt>Windows では</dt><dd><code>\\{}\{}</code></dd></div><div><dt>ユーザー名</dt><dd><code>{}</code></dd></div><div><dt>パスワード</dt><dd>この画面で設定したもの</dd></div></dl>{}{}{}{}"#,
                notice(tone, folder.label(), Html::none()),
                desk.host,
                NAME,
                desk.host,
                NAME,
                USER,
                details("how-iphone", "iPhone・iPad", html!("<ol><li>「ファイル」アプリを開きます。</li><li>右上の「…」から「サーバへ接続」を選びます。</li><li>接続先を入力し、「登録ユーザ」を選んで、ユーザー名とパスワードを入力します。</li></ol>")),
                details("how-android", "Android", html!("<ol><li>SMB に対応したファイル管理アプリ（CX ファイルエクスプローラーなど）を入れます。</li><li>ネットワークの場所として SMB を追加し、接続先の IP アドレス、ユーザー名、パスワードを入力します。</li><li>pool という名前のフォルダを開きます。</li></ol>")),
                details("how-windows", "Windows", html!("<ol><li>エクスプローラーのアドレス欄に、上の「Windows では」の接続先を入力します。</li><li>ユーザー名とパスワードを入力し、「資格情報を記憶する」にチェックを付けます。</li></ol>")),
                details("how-mac", "Mac", html!("<ol><li>Finder の「移動」から「サーバへ接続」を選びます。</li><li>接続先を入力し、ユーザー名とパスワードを入力します。</li></ol>")),
            ),
        )
    } else if state.password_set {
        section(
            "共有は始まっていません",
            html!("<p>パスワードは設定済みです。前の開始が失敗した理由は、「履歴」で確認できます。</p>{}", button("/share/enable", Press::Main, "共有を始める", &[])),
        )
    } else {
        Html::none()
    };
    let password = password(desk, state.password_set)?;
    let notes = section(
        "消したファイル",
        html!(
            "<ul><li>共有から削除したファイルは、pool の中の「ごみ箱」フォルダに移り、30 日が過ぎると自動で消えます。元のフォルダへ移せば戻せます。</li><li>「ごみ箱」の中のファイルを削除すると、その場で完全に消えます。自分で作った「ごみ箱」という名前のフォルダの中で削除しても、同じです。</li><li>HDD がほぼ満杯のときなど、ごみ箱へ移せないと、削除したファイルは完全に消えます。</li><li>夜の sync が止まっている間は、30 日を過ぎても自動では消しません。</li><li>Pi の端末で、プールの所有者ではないユーザーが作ったファイルは、共有から削除できないことがあります。</li></ul>"
        ),
    );
    let outside = html!("<p>使えるのは、家の中のネットワークからだけです。インターネットには公開しないでください。</p>");
    Ok(html!("{}{}{}{}{}", low_space(desk)?, now, password, notes, outside))
}

fn password(desk: &Desk, set: bool) -> Outcome<Html> {
    let title = if set { "パスワードを変える" } else { "パスワードを決めて、共有を始める" };
    if let Some(waiting) = sharing(desk).pending()? {
        let panel = Panel {
            action: "/share/password/confirm",
            button: "このパスワードを設定する",
            effect: if set {
                "パスワードを変え、接続中の端末をすべて切断します。"
            } else {
                "パスワードを設定し、家の中の端末が /srv/pool のファイルを開き、保存・削除できるようになります。"
            },
            extra: Html::none(),
            about: None,
            cancel: CANCEL,
        }
        .show(desk, &waiting.id)?;
        if let Some(panel) = panel {
            return Ok(section(title, panel));
        }
    }
    if desk.jobs.refuse_if_busy().is_err() {
        return Ok(section(title, working("ほかの処理が終わるのを待っています")));
    }
    let fields = html!(
        r#"<label class="field"><span>パスワード（{}）</span><input type="password" name="password" autocomplete="new-password" minlength="8" maxlength="64" required></label><label class="field"><span>もう一度</span><input type="password" name="again" autocomplete="new-password" minlength="8" maxlength="64" required></label>{}"#,
        RULE,
        submit(Press::Main, "確認コードを求める"),
    );
    Ok(section(title, html!("<p>ユーザー名は {} です。家の全員で、同じパスワードを使います。</p>{}", USER, form("/share/password", fields))))
}
