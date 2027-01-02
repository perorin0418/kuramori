//! 各コンテキストが画面に渡すものの形と、ページの枠。

use super::html::{Html, Tone, icon};
use super::jobs::Jobs;
use super::web::Form;
use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::html;

#[derive(Clone)]
pub struct Desk {
    pub env: Env,
    pub jobs: Jobs,
    /// 画面を開いたときのホスト名か IP アドレス（ポートを除く）。
    pub host: String,
}

/// フォームから受け付ける操作。
pub struct Action {
    pub path: &'static str,
    /// 受け付けた後に開くページ。空なら、操作したページに戻る。
    pub page: &'static str,
    /// 受け付けたことを伝える文。
    pub done: &'static str,
    pub run: fn(&Desk, &Form) -> Outcome<()>,
}

/// 「次にすること」の種類。並びが、画面に出す順になる（REQ-0013-01）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Topic {
    Recovery,
    /// 途中の構成の変更は、欠けた HDD の交換より先に案内する（再確認と中止の続きがあるため）。
    Layout,
    MissingDisk,
    Unrecoverable,
    DiskSign,
    Protection,
    Overdue,
    Build,
    Trial,
}

/// 安全でない理由と、次にすること。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub topic: Topic,
    /// 何が起きているか。
    pub title: String,
    pub next: String,
    /// データはいまどうなっているか。見出しに、いちばん上のものを出す。
    pub data: String,
    /// 見出しの色。止めて守っているだけなら Warn。
    pub tone: Tone,
    /// 続きを行うページと、ボタンの文。
    pub link: Option<(&'static str, &'static str)>,
}

impl Advice {
    pub fn new(topic: Topic, title: impl Into<String>, next: impl Into<String>) -> Self {
        Self { topic, title: title.into(), next: next.into(), data: String::new(), tone: Tone::Bad, link: None }
    }

    pub fn data(mut self, text: impl Into<String>) -> Self {
        self.data = text.into();
        self
    }

    /// 止めて守っている状態。故障や失敗とは、色で区別する。
    pub fn held(mut self) -> Self {
        self.tone = Tone::Warn;
        self
    }

    pub fn link(mut self, href: &'static str, label: &'static str) -> Self {
        self.link = Some((href, label));
        self
    }
}

pub const PAGES: [(&str, &str); 8] = [
    ("/", "状態"),
    ("/build", "構築"),
    ("/restore", "復元"),
    ("/replace", "交換"),
    ("/layout", "構成"),
    ("/share", "共有"),
    ("/history", "履歴"),
    ("/settings", "設定"),
];

pub struct Page {
    pub path: &'static str,
    pub title: String,
    pub lead: String,
    /// ページの上に出す知らせ。
    pub banners: Html,
    pub body: Html,
    /// 処理が動いているか、何かを待っている間は、自動で更新する。
    pub live: bool,
}

impl Page {
    pub fn render(&self) -> Html {
        let nav = Html::join(PAGES.iter().map(|(href, name)| {
            let here = if *href == self.path { Html(r#" aria-current="page""#.into()) } else { Html::none() };
            html!(r#"<li><a href="{}"{}>{}</a></li>"#, href, here, name)
        }));
        let lead = if self.lead.is_empty() { Html::none() } else { html!(r#"<p class="lead">{}</p>"#, self.lead) };
        html!(
            r##"<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{}｜kuramori</title>
<link rel="icon" href="/icon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/style.css">
<script src="/app.js" defer></script>
</head>
<body>
<a class="skip" href="#main">本文へ移動</a>
<header class="top"><div class="wide">
<a class="brand" href="/"><img src="/icon.svg" alt="" width="34" height="34"><span>kuramori</span></a>
<nav aria-label="ページ"><ul>{}</ul></nav>
</div></header>
<main id="main" class="wide" data-live="{}">
{}<div class="heading"><h1>{}</h1>{}</div>
{}
</main>
<footer class="wide"><p>kuramori {}</p><p id="offline" hidden>{}<span>Pi に接続できません。Pi の電源とネットワークを確認してください。</span></p></footer>
</body>
</html>
"##,
            self.title,
            nav,
            if self.live { "yes" } else { "no" },
            self.banners,
            self.title,
            lead,
            self.body,
            env!("CARGO_PKG_VERSION"),
            icon(Tone::Bad),
        )
    }
}
