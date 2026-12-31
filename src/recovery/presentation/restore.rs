//! 削除したファイルの復元と、進んでいる復元の画面。

use crate::confirmation::presentation::panel::{CANCEL, Panel};
use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::html::{Html, Press, Tone, aside, button, date, details, files, form, hidden, lines, notice, preview, section, submit, working};
use crate::foundation::presentation::screen::{Action, Advice, Desk, Topic};
use crate::foundation::presentation::web::{Form, encode};
use crate::html;
use crate::protection::application::runner::Runner;
use crate::protection::application::trial::Trial;
use crate::recovery::application::replacement::Replacement;
use crate::recovery::application::restore::{Candidates, Restore};
use crate::recovery::application::service;
use crate::recovery::domain::recovery_run::{RecoveryRun, RecoveryState, Scope};
use std::collections::BTreeMap;

/// 1 つのフォルダで、一度に並べる件数。
const SHOWN: usize = 500;

const STARTED: &str = "確認できました。復元を始めました。";
const RETRIED: &str = "もう一度復元します。新しい確認コードを入力してください。";
const ACCEPTING: &str = "受け付けました。確認コードを入力すると、復元できないファイルを受け入れます。";
const ACCEPTED: &str = "復元できないファイルを受け入れました。sync を再開できます。";

pub const ACTIONS: &[Action] = &[
    Action { path: "/restore/search", page: "/restore", done: "削除したファイルを調べ始めました。", run: search },
    Action { path: "/restore/request", page: "/restore", done: "復元を受け付けました。まだ何も書き込んでいません。", run: request },
    Action { path: "/restore/confirm", page: "/restore", done: STARTED, run: confirm },
    Action { path: "/restore/cancel", page: "/restore", done: "復元を取り消しました。何も書き込んでいません。", run: cancel },
    Action { path: "/restore/retry", page: "/restore", done: RETRIED, run: retry },
    Action { path: "/restore/accept", page: "/restore", done: ACCEPTING, run: accept },
    Action { path: "/restore/accept/confirm", page: "/restore", done: ACCEPTED, run: confirm_accept },
    Action { path: "/restore/accept/cancel", page: "/restore", done: "受け入れを取り消しました。", run: cancel_accept },
    Action { path: "/replace/restore/confirm", page: "/replace", done: STARTED, run: confirm },
    Action { path: "/replace/restore/cancel", page: "/replace", done: "復元の依頼を取り消しました。sync と書き込みは、止めたままです。", run: cancel },
    Action { path: "/replace/restore/retry", page: "/replace", done: RETRIED, run: retry },
    Action { path: "/replace/restore/accept", page: "/replace", done: ACCEPTING, run: accept },
    Action { path: "/replace/restore/accept/confirm", page: "/replace", done: ACCEPTED, run: confirm_accept },
    Action { path: "/replace/restore/accept/cancel", page: "/replace", done: "受け入れを取り消しました。", run: cancel_accept },
    Action { path: "/trial/start", page: "/build", done: "動作の試験を始めました。", run: start_trial },
    Action { path: "/trial/restore/confirm", page: "/build", done: STARTED, run: confirm },
    Action { path: "/trial/restore/cancel", page: "/build", done: "試験の復元を取り消しました。試験は不合格になります。", run: cancel },
    Action { path: "/trial/restore/retry", page: "/build", done: RETRIED, run: retry },
    Action { path: "/trial/restore/accept", page: "/build", done: ACCEPTING, run: accept },
    Action { path: "/trial/restore/accept/confirm", page: "/build", done: ACCEPTED, run: confirm_accept },
    Action { path: "/trial/restore/accept/cancel", page: "/build", done: "受け入れを取り消しました。", run: cancel_accept },
];

fn restore(desk: &Desk) -> Restore {
    Restore::new(desk.env.clone())
}

fn search(desk: &Desk, _: &Form) -> Outcome<()> {
    let restore = restore(desk);
    desk.jobs.start("削除したファイルの調査", desk.env.now(), move || restore.search().map(|_| ()))
}

fn request(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    restore(desk).request(&form.all("path"))
}

fn confirm(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    restore(desk).confirm(form.get("code"))?;
    let env = desk.env.clone();
    desk.jobs.start("復元", desk.env.now(), move || service::run_restore(&env))
}

/// 復元の状態を変えた後、待っている交換も進める。
fn then_advance(desk: &Desk, result: Outcome<()>) -> Outcome<()> {
    result?;
    Replacement::new(desk.env.clone()).advance()
}

fn cancel(desk: &Desk, _: &Form) -> Outcome<()> {
    then_advance(desk, restore(desk).cancel())
}

fn retry(desk: &Desk, _: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    restore(desk).retry()
}

fn accept(desk: &Desk, _: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    restore(desk).request_accept()
}

fn confirm_accept(desk: &Desk, form: &Form) -> Outcome<()> {
    then_advance(desk, restore(desk).confirm_accept(form.get("code")))
}

fn cancel_accept(desk: &Desk, _: &Form) -> Outcome<()> {
    restore(desk).cancel_accept()
}

fn start_trial(desk: &Desk, _: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    Trial::new(desk.env.clone()).start()?;
    let env = desk.env.clone();
    desk.jobs.start("動作の試験", desk.env.now(), move || service::continue_trial(&env))
}

/// 終わっていない、削除したファイルの復元。
pub fn advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    let Some(run) = restore(desk).current()?.filter(|r| r.is_open() && r.scope == Scope::Files) else { return Ok(vec![]) };
    let page = if run.for_trial { ("/build", "試験の続きへ") } else { ("/restore", "復元の続きへ") };
    let title = run.title();
    let next = match run.state {
        RecoveryState::Requested | RecoveryState::Reconfirmed => "確認コードを入力すると、復元を始めます。やめるときは、取り消してください。",
        RecoveryState::Confirmed | RecoveryState::Running => "終わるまでお待ちください。",
        RecoveryState::Interrupted => "復元が途中で止まりました。もう一度復元してください。",
        _ => {
            let left = run.unrecovered().len();
            let text = "一覧を確認し、もう一度復元するか、受け入れるかを選んでください。それまで、sync は止まったままです。";
            return Ok(vec![Advice::new(Topic::Unrecoverable, format!("復元できないファイルが {left} 件あります"), text).link(page.0, page.1)]);
        }
    };
    Ok(vec![Advice::new(Topic::Recovery, format!("終わっていない復元があります：{title}"), next).link(page.0, page.1)])
}

/// 試験の復元。構築のページに出す。
pub fn trial_panel(desk: &Desk) -> Outcome<Html> {
    match restore(desk).current()?.filter(|r| r.is_open() && r.for_trial) {
        Some(run) => Ok(section("試験用のファイルの復元", panel(desk, &run, "/trial/restore")?)),
        None => Ok(Html::none()),
    }
}

/// 進んでいる復元。`base` は、操作のパスの先頭。
pub fn panel(desk: &Desk, run: &RecoveryRun, base: &str) -> Outcome<Html> {
    let at = |tail: &str| format!("{base}/{tail}");
    let targets: Vec<String> = run.targets.iter().map(|t| t.path.clone()).collect();
    let list = files("restore-targets", "復元の対象", &targets);
    let synced = match &run.synced_at {
        Some(at) => html!("<p>{} の sync の時点の内容に戻します。</p>", date(at)),
        None => html!("<p>sync がまだ 1 回も成功していないので、復元できるファイルはありません。</p>"),
    };
    Ok(match run.state {
        RecoveryState::Requested | RecoveryState::Reconfirmed => {
            let (button_text, effect) = match run.scope {
                Scope::Parity(_) => ("パリティを作り直す", "パリティ用の HDD にパリティを書き込みます。データ用の HDD のファイルは変わりません。"),
                Scope::Disk { .. } => ("復元を始める", "交換した HDD だけに、ファイルを書き込みます。ほかの HDD は変わりません。"),
                Scope::Files => ("復元を始める", "選んだファイルを書き戻します。いまあるファイルは上書きしません。"),
            };
            let action = at("confirm");
            let ask = Panel { action: &action, button: button_text, effect, extra: Html::none(), about: None, cancel: CANCEL }.show(desk, &run.confirmation_id)?;
            let body = ask.unwrap_or_else(|| {
                let stop = if run.started { Html::none() } else { button(&at("cancel"), Press::Plain, "依頼を取り消す", &[]) };
                html!("{}{}", working("いま動いている sync か scrub が終わるのを待っています"), stop)
            });
            html!("{}{}{}{}", lines(&run.reason), synced, list, body)
        }
        RecoveryState::Confirmed | RecoveryState::Running => html!("{}{}", working(&format!("{}を実行しています", run.title())), list),
        RecoveryState::Interrupted => html!(
            r#"{}{}<div class="row">{}{}</div>"#,
            notice(Tone::Warn, "復元が途中で止まりました", html!(r#"<p class="lines">{} {}</p>"#, run.reason, run.next)),
            list,
            button(&at("retry"), Press::Main, "もう一度復元する", &[]),
            button(&at("accept"), Press::Plain, "復元をあきらめる", &[]),
        ),
        RecoveryState::Incomplete => {
            let left = run.unrecovered();
            let ask = if run.accept_id.is_empty() {
                None
            } else {
                let action = at("accept/confirm");
                let effect = "sync を再開します。一覧のファイルは、二度と復元できなくなります。";
                Panel { action: &action, button: "復元できないファイルを受け入れる", effect, extra: Html::none(), about: None, cancel: CANCEL }.show(desk, &run.accept_id)?
            };
            let choose = match ask {
                Some(p) => p,
                None => html!(
                    r#"<div class="row">{}{}</div>"#,
                    button(&at("retry"), Press::Main, "もう一度復元する", &[]),
                    button(&at("accept"), Press::Danger, "受け入れて、sync を再開する", &[]),
                ),
            };
            html!(
                "{}{}{}{}{}{}",
                notice(
                    Tone::Bad,
                    &format!("復元できないものが {} 件あります", left.len()),
                    html!(r#"<p class="lines">{}</p><p>復元できたのは {} 件です。受け入れるまで、sync は止まったままです。</p>"#, run.next, run.verified_count())
                ),
                preview("restore-lost", "復元できないもの", &left),
                html!("<p>考えられる原因は、sync の後に、ほかの HDD で同じ位置のファイルを変えたか消したことと、HDD を読めなかったことです。変えたファイルを元に戻せるときや、外れていた HDD をつなぎ直したときは、もう一度試すと復元できることがあります。</p>"),
                if left.len() == targets.len() { Html::none() } else { list },
                match run.scope {
                    Scope::Disk { .. } => html!("<p>外した HDD がまだ読めるなら、受け入れる前に、そこからコピーできることがあります。</p>"),
                    _ => Html::none(),
                },
                choose
            )
        }
        RecoveryState::Verified => notice(Tone::Good, &format!("{}が終わりました", run.title()), html!("<p>すべて、sync した時点の内容と一致しました。</p>")),
        RecoveryState::Accepted => notice(Tone::Warn, &format!("{}を、復元できないファイルを受け入れて終えました", run.title()), files("restore-lost", "復元できなかったもの", &run.unrecovered())),
        RecoveryState::Cancelled => notice(Tone::Info, &format!("{}を取り消しました", run.title()), lines(&run.reason)),
        RecoveryState::Superseded => Html::none(),
    })
}

/// 削除したファイルを、もう調べたか。
pub fn is_searched(desk: &Desk) -> bool {
    restore(desk).candidates().is_ok_and(|c| c.is_some())
}

/// 復元のページ。
pub fn page(desk: &Desk, query: &Form) -> Outcome<Html> {
    let restore = restore(desk);
    let last = restore.current()?.filter(|r| r.scope == Scope::Files && !r.for_trial);
    if let Some(run) = last.as_ref().filter(|r| r.is_open()) {
        return Ok(section(&run.title(), panel(desk, run, "/restore")?));
    }
    let ended = match &last {
        Some(run) => panel(desk, run, "/restore")?,
        None => Html::none(),
    };
    let look = |label, press| button("/restore/search", press, label, &[]);
    let body = match restore.candidates()? {
        // 見送った変更の欄に、同じボタンがある。
        None if Runner::new(desk.env.clone()).skipped_changes().is_some() => return Ok(html!("{}{}", ended, limits())),
        None => html!("<p>最後の sync の時点にあって、いまは無いファイルを探します。調べるだけで、何も書き込みません。</p>{}", look("削除したファイルを調べる", Press::Main)),
        Some(found) if found.files.is_empty() => html!(
            "<p>{} に調べました。最後の sync の時点から、無くなったファイルはありません。</p>{}",
            date(&found.at),
            look("もう一度調べる", Press::Plain)
        ),
        Some(found) => choose(&found, query.get("dir")),
    };
    Ok(html!("{}{}{}", ended, section("削除したファイル", body), limits()))
}

/// 復元できない場合（REQ-0010-01）。
fn limits() -> Html {
    notice(
        Tone::Info,
        "復元できないことがある場合",
        html!(
            "<ul><li>最後の sync より後に、作ったか変えたファイル</li><li>複数の HDD から削除したファイル（同じ位置のデータが 2 台以上で欠けると、計算できません）</li><li>sync の後に、ほかの HDD のファイルを変えた場合</li></ul><p>次の sync が動くと、削除したファイルは復元できなくなります。早めに復元してください。一覧に無いファイルは、最後の sync より前に削除されています。上書きしたファイルを、前の内容に戻すことはできません。</p>"
        ),
    )
}

/// フォルダごとに選ぶ欄。
fn choose(found: &Candidates, dir: &str) -> Html {
    let dir = dir.trim_matches('/');
    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
    // 名前ごとに、件数と、フォルダかどうか。
    let mut entries: BTreeMap<&str, (usize, bool)> = BTreeMap::new();
    for (_, path) in &found.files {
        if let Some(rest) = path.strip_prefix(&prefix) {
            let (name, folder) = rest.split_once('/').map_or((rest, false), |(n, _)| (n, true));
            let e = entries.entry(name).or_default();
            e.0 += 1;
            e.1 |= folder;
        }
    }
    let total: usize = entries.values().map(|e| e.0).sum();
    let row = |(name, (count, folder)): (&&str, &(usize, bool))| {
        let path = format!("{prefix}{name}");
        let label = if *folder {
            html!(r#"<strong>{}/</strong><small>{} 件</small>"#, name, *count)
        } else {
            html!("<strong>{}</strong>", name)
        };
        let open = if *folder { html!(r#"<a class="peek" href="/restore?dir={}">中を見る</a>"#, encode(&path)) } else { Html::none() };
        html!(r#"<li><label class="pick"><input type="checkbox" name="path" value="{}" data-count="{}"><span>{}</span></label>{}</li>"#, path, *count, label, open)
    };
    let rows = Html::join(entries.iter().take(SHOWN).map(row));
    let more = if entries.len() > SHOWN {
        html!("<p>多いので、先頭の {} 件だけを示しています。残りは、フォルダごと選んでください。</p>", SHOWN)
    } else {
        Html::none()
    };
    let up = if dir.is_empty() {
        Html::none()
    } else {
        let parent = dir.rsplit_once('/').map(|(p, _)| p).unwrap_or_default();
        let whole = form("/restore/request", html!("{}{}", hidden("path", dir), submit(Press::Plain, "このフォルダをすべて復元する")));
        html!(r#"<p class="crumbs"><a href="/restore?dir={}">上のフォルダへ</a><span class="mono">{}/</span></p>{}"#, encode(parent), dir, whole)
    };
    let synced = found.synced_at.as_ref().map(date).unwrap_or_default();
    html!(
        "<p>{} の sync の時点にあって、いまは無いファイル：<strong>{} 件</strong>（{} に調査）</p>{}{}",
        synced,
        total,
        date(&found.at),
        up,
        if rows.is_empty() {
            html!(r#"<p class="empty">このフォルダには、復元できるファイルがありません。</p>{}"#, button("/restore/search", Press::Plain, "もう一度調べる", &[]))
        } else {
            form("/restore/request", html!(r#"<ul class="picks">{}</ul>{}<div class="row counted">{}{}</div>"#, rows, more, submit(Press::Main, "選んだものを復元する"), aside("/restore/search", "もう一度調べる")))
        }
    )
}

/// 端末での確かめ方の補足。
pub fn how() -> Html {
    details(
        "restore-how",
        "復元のしくみ",
        html!("<p>残りの HDD とパリティから、無くなったファイルの中身を計算して書き戻します。その後、sync のときに保存したハッシュ値（中身から計算した値）と比べて、同じ内容に戻ったかを確かめます。復元している間は、sync と scrub を止めます。</p>"),
    )
}
