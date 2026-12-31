//! 画面の組み立てと、操作の振り分け。業務の規則は、各コンテキストが返す内容に従う。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::presentation::panel;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::memo;
use crate::foundation::presentation::guard::Network;
use crate::foundation::presentation::html::{self, Html, Press, Tone, button, notice, section};
use crate::foundation::presentation::jobs::Jobs;
use crate::foundation::presentation::screen::{Action, Advice, Desk, PAGES, Page, Topic};
use crate::foundation::presentation::web::{Form, Request, Response, encode};
use crate::html;
use crate::inventory::presentation::survey;
use crate::journal::presentation::history;
use crate::protection::presentation::{control, layout, status as protection};
use crate::provisioning::presentation::{build, initialization, status as provisioning};
use crate::recovery::presentation::{replacement, restore};
use crate::sharing::presentation::share;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const STYLE: &[u8] = include_bytes!("../foundation/presentation/assets/style.css");
const SCRIPT: &[u8] = include_bytes!("../foundation/presentation/assets/app.js");
const ICON: &[u8] = include_bytes!("../foundation/presentation/assets/icon.svg");

/// IP アドレスとホスト名を読み直す間隔。
const NETWORK_AGE: Duration = Duration::from_secs(10);

const DISMISS: Action = Action {
    path: "/jobs/dismiss",
    page: "",
    done: "",
    run: |desk, _| {
        desk.jobs.dismiss();
        Ok(())
    },
};

/// 画面から受け付ける、すべての操作。
pub fn actions() -> impl Iterator<Item = &'static Action> {
    [
        panel::ACTIONS,
        survey::ACTIONS,
        history::ACTIONS,
        initialization::ACTIONS,
        build::ACTIONS,
        protection::ACTIONS,
        control::ACTIONS,
        restore::ACTIONS,
        replacement::ACTIONS,
        layout::ACTIONS,
        share::ACTIONS,
        std::slice::from_ref(&DISMISS),
    ]
    .into_iter()
    .flatten()
}

pub struct Site {
    desk: Desk,
    network: Mutex<Option<(Instant, Network)>>,
}

impl Site {
    pub fn new(env: Env) -> Self {
        super::startup::wire();
        Self { desk: Desk { env, jobs: Jobs::default(), host: String::new() }, network: Mutex::default() }
    }

    pub fn jobs(&self) -> &Jobs {
        &self.desk.jobs
    }

    fn network(&self) -> Network {
        let mut kept = self.network.lock().unwrap_or_else(|e| e.into_inner());
        match &*kept {
            Some((at, n)) if at.elapsed() < NETWORK_AGE => n.clone(),
            _ => kept.insert((Instant::now(), Network::load(&self.desk.env))).1.clone(),
        }
    }

    pub fn handle(&self, r: &Request) -> Response {
        if let Some(why) = self.network().refuse(r) {
            return Response::text(403, why);
        }
        match r.method.as_str() {
            "GET" | "HEAD" => self.get(r),
            "POST" => self.post(r),
            _ => Response::text(405, "この操作は受け付けていません。"),
        }
    }

    fn get(&self, r: &Request) -> Response {
        match r.path.as_str() {
            "/style.css" => return Response::file("text/css; charset=utf-8", STYLE),
            "/app.js" => return Response::file("text/javascript; charset=utf-8", SCRIPT),
            "/icon.svg" => return Response::file("image/svg+xml", ICON),
            _ => {}
        }
        if let Some((path, _)) = PAGES.iter().find(|(p, _)| *p == r.path) {
            let done = actions().find(|a| !a.done.is_empty() && a.path == r.query.get("done")).map(|a| a.done);
            let top = done.map(|text| notice(Tone::Good, text, Html::none())).unwrap_or_default();
            return Response::page(200, self.page(path, &r.query, &r.host, top));
        }
        // 操作に失敗した画面で、読み直されたとき。
        if let Some(a) = actions().find(|a| a.path == r.path) {
            return Response::see(if a.page.is_empty() { "/" } else { a.page }.to_string());
        }
        Response::text(404, "ページがありません。http://<Pi>:8470/ を開いてください。")
    }

    fn post(&self, r: &Request) -> Response {
        let Some(action) = actions().find(|a| a.path == r.path) else {
            return Response::text(404, "この操作はありません。画面を開き直してください。");
        };
        let back = PAGES.iter().find(|(p, _)| *p == r.from).map_or("/", |(p, _)| p);
        let page = if action.page.is_empty() { back } else { action.page };
        match (action.run)(&self.desk, &r.form) {
            Ok(()) => Response::see(format!("{page}?done={}", encode(action.path))),
            Err(p) => {
                let top = html!(r#"<div data-posted="yes">{}</div>"#, html::problem(&p));
                Response::page(400, self.page(page, &Form::default(), &r.host, top))
            }
        }
    }

    fn page(&self, path: &'static str, query: &Form, host: &str, top: Html) -> Html {
        // 1 回の表示の間は、同じコマンドを繰り返さない。
        let host = match host.rsplit_once(':') {
            Some((name, port)) if port.parse::<u16>().is_ok() => name,
            _ => host,
        };
        let desk = Desk { env: memo::snapshot(&self.desk.env), jobs: self.desk.jobs.clone(), host: host.into() };
        let (title, lead, body) = match path {
            "/build" => ("構築", "上から順に進めます。途中でやめても、続きから始められます。", build_page(&desk)),
            "/restore" => ("復元", "間違えて消したファイルを、最後の sync の時点に戻します。", restore_page(&desk, query)),
            "/replace" => ("交換", "欠けたか、故障の兆候がある HDD を、新しい HDD に替えます。", replace_page(&desk)),
            "/layout" => ("構成", "HDD を追加したり、外したり、パリティ用を変えたりします。", layout::page(&desk)),
            "/share" => ("共有", "家の中の PC やスマートフォンから、/srv/pool のファイルを開きます。", share::page(&desk)),
            "/history" => ("履歴", "sync や復元などの記録です。1 年間残します。", Ok(history::page(&desk, query))),
            "/settings" => ("設定", "", settings_page(&desk)),
            _ => ("状態", "", Ok(status_page(&desk))),
        };
        let body = body.unwrap_or_else(|p| html::problem(&p));
        let banners = html!("{}{}", top, banners(&desk, path, &body));
        Page { path, title: title.into(), lead: lead.into(), banners, body, live: is_live(&desk, path) }.render()
    }
}

/// 処理が動いているか、人の操作のほかで変わりうる間は、短い間隔で更新する。
fn is_live(desk: &Desk, path: &str) -> bool {
    path == "/"
        || desk.jobs.running().is_some()
        || protection::running(desk).is_some()
        || build::open_initialization(desk).is_some()
        || matches!(path, "/restore" | "/replace" | "/build" | "/layout")
}

fn banners(desk: &Desk, path: &str, body: &Html) -> Html {
    let running = match desk.jobs.running() {
        Some(j) => html::working(&format!("{}を実行しています（{} から）", j.label, j.started_at.display())),
        None => protection::running(desk).map(|text| html::working(&text)).unwrap_or_default(),
    };
    let failed = match desk.jobs.failed() {
        Some((label, p)) => html!(
            "{}{}",
            html::problem(&Problem::new(format!("{label}が失敗しました。{}", p.cause), p.next)),
            button(DISMISS.path, Press::Plain, "この知らせを閉じる", &[])
        ),
        None => Html::none(),
    };
    // 状態のページでは、「次にすること」に出る。
    let overdue = if path == "/" { Html::none() } else { history::overdue_banner(desk) };
    let waiting = match Confirmation::new(desk.env.clone()).waiting() {
        Ok(Some(w)) if !body.0.contains(&w.id) => notice(
            Tone::Info,
            "確認コードを待っている操作があります",
            html!(
                "<p>{}：{}</p>{}",
                w.operation.operation.label(),
                w.operation.display,
                button("/confirmation/cancel", Press::Plain, "この依頼を取り消す", &[("id", &w.id)])
            ),
        ),
        Ok(_) => Html::none(),
        Err(p) => html::problem(&p),
    };
    let aborted = if path == "/" { layout::aborted(desk).unwrap_or_else(|p| html::problem(&p)) } else { Html::none() };
    html!("{}{}{}{}{}", running, failed, aborted, overdue, waiting)
}

/// 各コンテキストの「次にすること」を、決まった順に並べる（REQ-0013-01）。
/// 調べられなかったものがあれば、安全とは示さない。
pub fn advice(desk: &Desk) -> (Vec<Advice>, Vec<Problem>) {
    let parts: [Outcome<Vec<Advice>>; 6] =
        [replacement::advice(desk), restore::advice(desk), provisioning::advice(desk), protection::advice(desk), history::advice(desk), layout::advice(desk)];
    let (mut all, mut problems) = (vec![], vec![]);
    for part in parts {
        match part {
            Ok(list) => all.extend(list),
            // 同じファイルを読めないという誤りを、繰り返さない。
            Err(p) if problems.contains(&p) => {}
            Err(p) => problems.push(p),
        }
    }
    all.sort_by_key(|a| a.topic);
    (all, problems)
}

fn status_page(desk: &Desk) -> Html {
    let (all, problems) = advice(desk);
    let only = |topics: &[Topic]| problems.is_empty() && all.iter().all(|a| topics.contains(&a.topic));
    let (tone, title, text) = if only(&[]) {
        (Tone::Good, "問題ありません", "HDD が 1 台故障しても、最後の sync の時点に復元できます。".to_string())
    } else if only(&[Topic::Build]) {
        (Tone::Info, "NAS の構築が済んでいません", "構築と動作の試験が終わるまで、大事なファイルを入れないでください。".into())
    } else if only(&[Topic::Trial]) {
        (Tone::Warn, "まだ守られていません", "動作の試験に合格すると、毎晩の sync が動き始めます。".into())
    } else {
        let held = problems.is_empty() && all.iter().all(|a| a.tone == Tone::Warn);
        let data = all.first().map(|a| a.data.clone()).unwrap_or_default();
        let order = match all.len() {
            0 => "調べられなかったものがあります。",
            1 if !data.is_empty() => "",
            1 => "次にすることを確認してください。",
            _ => "次にすることを、上から順に行ってください。",
        };
        (if held { Tone::Warn } else { Tone::Bad }, "安全ではありません", format!("{data}{order}"))
    };
    let headline = html!(
        r#"<div class="headline {}">{}<div><p class="verdict">{}</p><p>{}</p></div></div>"#,
        tone.name(), html::icon(tone), title, text
    );
    let steps = Html::join(all.iter().enumerate().map(|(i, a)| {
        let press = if i == 0 { Press::Main } else { Press::Plain };
        let link = a.link.map(|(href, label)| html::link(href, press, label)).unwrap_or_default();
        html!(r#"<li><div><strong class="lines">{}</strong><p class="lines">{}</p></div>{}</li>"#, a.title, a.next, link)
    }));
    let steps = if steps.is_empty() { steps } else { section("次にすること", html!(r#"<ol class="todo">{}</ol>"#, steps)) };
    // 1 つを調べられなくても、ほかは示す。
    let show = |part: Outcome<Html>| part.unwrap_or_else(|p| html::problem(&p));
    let registration = show(build::registration(desk));
    let shelf = show(protection::shelf(desk));
    let shelf = if shelf.is_empty() { shelf } else { section("HDD", shelf) };
    let runs = show(protection::summary(desk));
    let runs = if runs.is_empty() { welcome() } else { section("sync と scrub", runs) };
    let space = show(share::low_space(desk));
    html!(
        "{}{}{}{}{}{}{}{}{}",
        headline,
        space,
        Html::join(problems.iter().map(html::problem)),
        steps,
        protection::repair(desk),
        registration,
        shelf,
        runs,
        limits_of_nas()
    )
}

/// 構築の前に、何ができるものかを示す。
fn welcome() -> Html {
    section(
        "kuramori でできること",
        html!(
            r#"<ul class="points"><li><strong>4 台を 1 つのフォルダに</strong><p>容量の違う USB HDD 4 台を、/srv/pool という 1 つのフォルダにまとめます。残りの 1 台は、復元のために使います。</p></li><li><strong>1 台故障しても戻せる</strong><p>毎晩 3:00 に、復元のためのデータ（パリティ）を更新します。HDD が 1 台故障しても、中身を計算して戻せます。</p></li><li><strong>おかしいときは止まる</strong><p>大量に消えていたり、HDD が外れていたりしたら、更新せずに知らせます。</p></li></ul>"#
        ),
    )
}

fn limits_of_nas() -> Html {
    html::details(
        "not-protected",
        "この NAS で守れないもの",
        html!("<ul><li>2 台以上の HDD の同時の故障</li><li>火事・盗難・落雷などで、NAS ごと失うこと</li><li>最後の sync より後に作ったか変えたファイル</li></ul><p>消えて困るものは、別の場所にもう 1 部置いてください。</p>"),
    )
}

fn build_page(desk: &Desk) -> Outcome<Html> {
    let (stage, _) = build::stage(desk)?;
    let built = stage == build::Stage::Done;
    let rebuild = if built { build::rebuild(desk) } else { Html::none() };
    // 試験の復元の確認は、いましていることなので、段階の一覧より先に示す。
    Ok(html!(
        r#"{}<ol class="steps">{}{}</ol>{}"#,
        restore::trial_panel(desk)?,
        build::steps(desk)?,
        control::trial(desk, built)?,
        rebuild
    ))
}

fn restore_page(desk: &Desk, query: &Form) -> Outcome<Html> {
    Ok(html!("{}{}{}", control::pass(desk, restore::is_searched(desk))?, restore::page(desk, query)?, restore::how()))
}

fn replace_page(desk: &Desk) -> Outcome<Html> {
    Ok(html!("{}{}", protection::signs(desk)?, replacement::page(desk)?))
}

fn settings_page(desk: &Desk) -> Outcome<Html> {
    Ok(html!("{}{}", control::limits(desk)?, history::settings(desk)))
}
