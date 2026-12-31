//! HTML の組み立て。差し込む値は、型で決めて必ずエスケープする。

use crate::foundation::domain::problem::Problem;
use crate::foundation::domain::timestamp::Timestamp;
use std::fmt;

/// エスケープが済んだ HTML。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Html(pub String);

impl fmt::Display for Html {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Html {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn join(parts: impl IntoIterator<Item = Html>) -> Html {
        Html(parts.into_iter().map(|h| h.0).collect())
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// 差し込む値。`Html` だけは、そのまま入れる。
pub trait Render {
    fn render(&self) -> String;
}

impl Render for Html {
    fn render(&self) -> String {
        self.0.clone()
    }
}
impl Render for str {
    fn render(&self) -> String {
        escape(self)
    }
}
impl Render for String {
    fn render(&self) -> String {
        escape(self)
    }
}
impl Render for usize {
    fn render(&self) -> String {
        self.to_string()
    }
}
impl Render for u64 {
    fn render(&self) -> String {
        self.to_string()
    }
}
impl<T: Render + ?Sized> Render for &T {
    fn render(&self) -> String {
        (**self).render()
    }
}

/// `html!("<p>{}</p>", 値)`。値は、番号の順に差し込む。
#[macro_export]
macro_rules! html {
    ($f:literal $(, $a:expr)* $(,)?) => {
        $crate::foundation::presentation::html::Html(
            format!($f $(, $crate::foundation::presentation::html::Render::render(&$a))*)
        )
    };
}

/// 状態を示す色。色だけでは伝えず、必ず文字とアイコンを添える。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Info,
    Warn,
    Bad,
    Quiet,
}

impl Tone {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Bad => "bad",
            Self::Quiet => "quiet",
        }
    }
}

pub fn icon(tone: Tone) -> Html {
    let shape = match tone {
        Tone::Good => r#"<circle cx="12" cy="12" r="10"/><path class="cut" d="M7 12.5l3.3 3.3L17 9"/>"#,
        Tone::Info => r#"<circle cx="12" cy="12" r="10"/><path class="cut" d="M12 11v6M12 7v.5"/>"#,
        Tone::Warn => r#"<path d="M12 2.5L23 21.5H1z"/><path class="cut" d="M12 9.5v5M12 18v.4"/>"#,
        Tone::Bad => r#"<path d="M7.8 2h8.4L22 7.8v8.4L16.2 22H7.8L2 16.2V7.8z"/><path class="cut" d="M8.5 8.5l7 7M15.5 8.5l-7 7"/>"#,
        Tone::Quiet => r#"<circle cx="12" cy="12" r="10"/><path class="cut" d="M8 12h8"/>"#,
    };
    Html(format!(r#"<svg class="icon {}" viewBox="0 0 24 24" aria-hidden="true">{shape}</svg>"#, tone.name()))
}

/// アイコンと文字の組。
pub fn badge(tone: Tone, text: &str) -> Html {
    html!(r#"<span class="badge {}">{}<span>{}</span></span>"#, tone.name(), icon(tone), text)
}

pub fn date(at: &Timestamp) -> Html {
    html!("<time>{}</time>", at.display())
}

/// 囲みの知らせ。
pub fn notice(tone: Tone, title: &str, body: Html) -> Html {
    html!(r#"<div class="notice {}" role="status">{}<div><strong>{}</strong>{}</div></div>"#, tone.name(), icon(tone), title, body)
}

/// 改行を保った文。
pub fn lines(text: &str) -> Html {
    if text.is_empty() {
        return Html::none();
    }
    html!(r#"<p class="lines">{}</p>"#, text)
}

pub fn problem(p: &Problem) -> Html {
    let next = if p.next.is_empty() { Html::none() } else { html!(r#"<p class="next lines"><b>次にすること：</b>{}</p>"#, p.next) };
    let (title, raw) = match plain_cause(&p.cause) {
        Some(plain) => (plain.to_string(), raw_output("raw-error", &p.cause)),
        None => (p.cause.clone(), Html::none()),
    };
    html!(r#"<div class="notice bad" role="alert">{}<div><strong class="lines">{}</strong>{}{}</div></div>"#, icon(Tone::Bad), title, next, raw)
}

/// コマンドの失敗の出力を含む理由なら、平易な言い方にする。
pub fn plain_cause(text: &str) -> Option<&'static str> {
    let (head, _) = text.split_once("（終了コード")?;
    Some(if head.contains("snapraid sync") {
        "パリティの計算（snapraid sync）に失敗しました。"
    } else if head.contains("snapraid") || text.contains(": snapraid ") {
        "SnapRAID の処理に失敗しました。"
    } else if text.contains(": mkfs") {
        "HDD の初期化に失敗しました。"
    } else {
        "Pi の中の処理に失敗しました。"
    })
}

/// コマンドの出力は、畳んで残す。
pub fn raw_output(id: &str, text: &str) -> Html {
    details(id, "コマンドの出力を見る", html!(r#"<pre class="commands" tabindex="0">{}</pre>"#, text))
}

/// 端末で実行するコマンド。
pub fn commands(list: &[String]) -> Html {
    html!(r#"<div class="terminal"><pre class="commands" tabindex="0"><code>{}</code></pre></div>"#, list.join("\n"))
}

pub fn hidden(name: &str, value: &str) -> Html {
    html!(r#"<input type="hidden" name="{}" value="{}">"#, name, value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Main,
    Plain,
    Danger,
    /// 目立たせない操作。
    Quiet,
    /// 控えめな小さいボタン。
    Small,
}

impl Press {
    fn name(&self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Plain => "plain",
            Self::Danger => "danger",
            Self::Quiet => "quiet",
            Self::Small => "small",
        }
    }
}

pub fn submit(press: Press, label: &str) -> Html {
    html!(r#"<button type="submit" class="button {}">{}</button>"#, press.name(), label)
}

/// 同じフォームの中の、別の操作へのボタン。入力欄の内容は使わない。
pub fn aside(action: &str, label: &str) -> Html {
    html!(r#"<button type="submit" formaction="{}" formnovalidate class="button plain">{}</button>"#, action, label)
}

/// 入力欄のある操作。
pub fn form(action: &str, body: Html) -> Html {
    html!(r#"<form method="post" action="{}">{}</form>"#, action, body)
}

/// ボタン 1 つの操作。
pub fn button(action: &str, press: Press, label: &str, values: &[(&str, &str)]) -> Html {
    let hidden = Html::join(values.iter().map(|(n, v)| hidden(n, v)));
    html!(r#"<form method="post" action="{}" class="inline">{}{}</form>"#, action, hidden, submit(press, label))
}

pub fn link(href: &str, press: Press, label: &str) -> Html {
    html!(r#"<a class="button {}" href="{}">{}</a>"#, press.name(), href, label)
}

/// 開くと読める補足。`id` は、自動の更新で開閉を保つために使う。
pub fn details(id: &str, title: &str, body: Html) -> Html {
    html!(r#"<details id="{}"><summary>{}</summary><div class="inside">{}</div></details>"#, id, title, body)
}

pub fn section(title: &str, body: Html) -> Html {
    html!(r#"<section><h2>{}</h2>{}</section>"#, title, body)
}

/// ファイルの一覧。多いときは、先頭だけを開いて見せる。
pub fn files(id: &str, title: &str, list: &[String]) -> Html {
    const SHOWN: usize = 1000;
    if list.is_empty() {
        return Html::none();
    }
    let rows = Html::join(list.iter().take(SHOWN).map(|f| html!("<li>{}</li>", f)));
    let more = if list.len() > SHOWN { html!("<p>ほか {} 件</p>", list.len() - SHOWN) } else { Html::none() };
    details(id, &format!("{title}（{} 件）", list.len()), html!(r#"<ul class="files">{}</ul>{}"#, rows, more))
}

/// 判断に使うファイルの一覧。フォルダごとの件数と例を、開かなくても見えるようにする。
pub fn preview(id: &str, title: &str, list: &[String]) -> Html {
    const SHOWN: usize = 10;
    if list.is_empty() {
        return Html::none();
    }
    if list.len() <= SHOWN {
        let rows = Html::join(list.iter().map(|f| html!("<li>{}</li>", f)));
        return html!(r#"<div class="preview"><strong>{}（{} 件）</strong><ul class="files">{}</ul></div>"#, title, list.len(), rows);
    }
    // フォルダごとに、件数と、ファイル名の例。
    let mut folders = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for f in list {
        let (dir, name) = f.rsplit_once('/').unwrap_or(("（一番上）", f));
        folders.entry(dir).or_default().push(name);
    }
    let rows = Html::join(folders.iter().take(SHOWN).map(|(dir, names)| {
        let examples = names.iter().take(2).copied().collect::<Vec<_>>().join("、");
        let and = if names.len() > 2 { " など" } else { "" };
        html!(r#"<li><strong>{}</strong><b>{} 件</b><small>{}{}</small></li>"#, *dir, names.len(), examples, and)
    }));
    let rest = if folders.len() > SHOWN { html!("<p>ほか {} フォルダ</p>", folders.len() - SHOWN) } else { Html::none() };
    html!(
        r#"<div class="preview"><strong>{}（{} 件）</strong><ul class="folders">{}</ul>{}{}</div>"#,
        title, list.len(), rows, rest, files(id, "すべて見る", list)
    )
}

/// 処理の途中であることを示す。画面は、自動で更新される。
pub fn working(label: &str) -> Html {
    html!(r#"<div class="working" role="status"><span class="turn" aria-hidden="true"></span><div><strong>{}</strong><p>終わると、この画面が自動で変わります。画面を閉じても、処理は続きます。</p></div></div>"#, label)
}
