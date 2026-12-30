//! 履歴・通知の設定・日数の超過。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::html::{Html, Press, Tone, badge, button, date, details, files, form, lines, notice, problem, section, submit};
use crate::foundation::presentation::screen::{Action, Advice, Desk, Topic};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::journal::application::journal::Journal;
use crate::journal::domain::notification::NotificationState;
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome, OperationRecord};

const PER_PAGE: usize = 50;

const KINDS: [(&str, &str, &[OperationKind]); 6] = [
    ("", "すべて", &[]),
    ("sync", "sync", &[OperationKind::Sync, OperationKind::Overdue]),
    ("scrub", "scrub", &[OperationKind::Scrub]),
    ("recovery", "復元と交換", &[OperationKind::Restore, OperationKind::ParityRebuild, OperationKind::Replacement]),
    ("disk", "HDD とプール", &[OperationKind::Initialization, OperationKind::Pool, OperationKind::Build, OperationKind::Software, OperationKind::Trial, OperationKind::LayoutChange]),
    ("confirmation", "確認コード", &[OperationKind::Confirmation]),
];

pub const ACTIONS: &[Action] = &[
    Action { path: "/webhook/set", page: "/settings", done: "Discord の URL を保存しました。試し送信で、届くことを確かめてください。", run: set },
    Action { path: "/webhook/test", page: "/settings", done: "試し送信をしました。Discord を確認してください。", run: |d, _| journal(d).test_webhook() },
    Action { path: "/webhook/clear", page: "/settings", done: "Discord への通知をやめました。", run: |d, _| journal(d).clear_webhook() },
];

fn journal(desk: &Desk) -> Journal {
    Journal::new(desk.env.clone())
}

fn set(desk: &Desk, form: &Form) -> Outcome<()> {
    journal(desk).set_webhook(form.get("url"))
}

pub fn tone(outcome: OperationOutcome) -> Tone {
    use OperationOutcome::*;
    match outcome {
        Succeeded | Released | Used => Tone::Good,
        Skipped | Held | Incomplete | Warned | Interrupted | Restricted => Tone::Warn,
        Failed => Tone::Bad,
        Accepted | Cancelled | Expired => Tone::Quiet,
    }
}

/// 最後に sync が成功した日時。まだ無ければ None。
pub fn last_sync(desk: &Desk) -> Outcome<Option<String>> {
    Ok(journal(desk).history()?.last(OperationKind::Sync, OperationOutcome::Succeeded).map(|r| r.at.display()))
}

/// 72 時間の超過。問題が無ければ空。
pub fn advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    let j = journal(desk);
    // 通知を読めないときも、問題が無いとは示さない。
    j.notifications()?;
    let Some(hours) = j.overdue_hours()? else { return Ok(vec![]) };
    Ok(vec![
        Advice::new(
            Topic::Overdue,
            format!("最後に sync が成功してから {hours} 時間が過ぎました"),
            "その後に加えたファイルは守られていません。履歴で、sync が止まった理由を確認してください。",
        )
        .link("/history?kind=sync", "sync の履歴を見る"),
    ])
}

/// すべてのページの上に出す警告（REQ-0012-04）。
pub fn overdue_banner(desk: &Desk) -> Html {
    match journal(desk).overdue_hours() {
        Err(p) => problem(&p),
        Ok(Some(h)) => notice(Tone::Bad, &format!("最後に sync が成功してから {h} 時間が過ぎました"), html!("<p>その後に加えたファイルは守られていません。</p>")),
        Ok(None) => Html::none(),
    }
}

/// 先頭だけにした文。
fn brief(text: &str) -> String {
    const SHOWN: usize = 36;
    if text.chars().count() <= SHOWN { text.to_string() } else { format!("{}…", text.chars().take(SHOWN).collect::<String>()) }
}

fn row(r: &OperationRecord) -> Html {
    let target = if r.target.is_empty() { Html::none() } else { html!(r#"<p class="target">{}</p>"#, r.target) };
    let next = if r.next.is_empty() { Html::none() } else { html!(r#"<p class="next lines"><b>次にすること：</b>{}</p>"#, r.next) };
    // 同じ復元や交換の記録は、同じ番号で見分けられる。
    let work = if r.work_id.is_empty() { Html::none() } else { html!(r#"<small class="mono">作業 {}</small>"#, r.work_id.chars().take(6).collect::<String>()) };
    // 確認の後に行った操作は、別の記録に残る。同じ HDD の説明を繰り返さないように、内容を畳む。
    if r.kind == OperationKind::Confirmation && r.outcome == OperationOutcome::Used {
        return html!(
            r#"<li class="record"><div class="when">{}</div><div class="what quiet">{}</div></li>"#,
            date(&r.at),
            details(&format!("used-{}", r.id), &format!("確認コードで承認：{}", brief(&r.target)), html!("{}{}", target, lines(&r.reason))),
        );
    }
    html!(
        r#"<li class="record"><div class="when">{}</div><div class="what"><p class="record-head"><strong>{}</strong>{}{}</p>{}{}{}{}</div></li>"#,
        date(&r.at),
        r.kind.label(),
        badge(tone(r.outcome), r.outcome.label()),
        work,
        target,
        lines(&r.reason),
        next,
        files(&format!("files-{}", r.id), "ファイル", &r.files),
    )
}

pub fn page(desk: &Desk, query: &Form) -> Html {
    let (key, _, kinds) = KINDS.iter().find(|(k, ..)| *k == query.get("kind")).unwrap_or(&KINDS[0]);
    let at: usize = query.get("page").parse().unwrap_or(1).clamp(1, 100_000);
    let history = match journal(desk).history() {
        Ok(h) => h,
        Err(p) => return problem(&p),
    };
    let all: Vec<&OperationRecord> = history.records.iter().rev().filter(|r| kinds.is_empty() || kinds.contains(&r.kind)).collect();
    let tabs = Html::join(KINDS.iter().map(|(k, name, _)| {
        let here = if k == key { Html(r#" aria-current="true""#.into()) } else { Html::none() };
        html!(r#"<li><a href="/history?kind={}"{}>{}</a></li>"#, k, here, name)
    }));
    let rows = Html::join(all.iter().skip((at - 1) * PER_PAGE).take(PER_PAGE).map(|r| row(r)));
    let body = if rows.is_empty() {
        html!(r#"<p class="empty">記録はありません。sync や初期化などが終わると、ここに残ります。</p>"#)
    } else {
        html!(r#"<ol class="records">{}</ol>"#, rows)
    };
    let pages = all.len().div_ceil(PER_PAGE);
    let go = |to: usize, text: &str| html!(r#"<a class="button plain" href="/history?kind={}&amp;page={}">{}</a>"#, key, to, text);
    let newer = if at > 1 { go(at - 1, "新しい記録") } else { Html::none() };
    let older = if at < pages { go(at + 1, "古い記録") } else { Html::none() };
    let damaged = match history.damaged.len() {
        0 => Html::none(),
        n => notice(Tone::Warn, &format!("読めない記録が {n} 件あります"), html!("<p>/var/lib/kuramori/history.jsonl の一部が壊れています。読めない行は、消さずに残しています。</p>")),
    };
    html!(r#"{}<ul class="tabs" aria-label="記録の種類">{}</ul>{}<div class="pager">{}{}</div>"#, damaged, tabs, body, newer, older)
}

pub fn settings(desk: &Desk) -> Html {
    let j = journal(desk);
    let (on, broken) = match j.has_webhook() {
        Ok(on) => (on, Html::none()),
        Err(p) => (true, problem(&p)),
    };
    let state = if !broken.is_empty() { badge(Tone::Bad, "設定を読めません") } else if on { badge(Tone::Good, "設定済み") } else { badge(Tone::Quiet, "通知しない") };
    let missed = match j.notifications() {
        Ok(all) => all.iter().filter(|n| n.state == NotificationState::Undelivered).count(),
        Err(p) => return problem(&p),
    };
    let missed = if on && missed > 0 {
        notice(Tone::Warn, &format!("Discord に送れなかった通知が {missed} 件あります"), html!("<p>内容は、履歴で確認できます。試し送信で、URL とインターネットの接続を確かめてください。</p>"))
    } else {
        Html::none()
    };
    let current = if on {
        html!(
            r#"<div class="row">{}{}</div>"#,
            button("/webhook/test", Press::Plain, "試し送信をする", &[]),
            button("/webhook/clear", Press::Plain, "通知をやめる", &[])
        )
    } else {
        Html::none()
    };
    let entry = form(
        "/webhook/set",
        html!(
            r#"<label class="field"><span>{}</span><input name="url" type="password" autocomplete="off" placeholder="https://discord.com/api/webhooks/…" required></label>{}"#,
            if on { "新しい Webhook の URL" } else { "Webhook の URL" },
            submit(if on { Press::Plain } else { Press::Main }, if on { "URL を変える" } else { "保存する" })
        ),
    );
    section(
        "Discord への通知",
        html!(
            r#"<p>sync の見送りや失敗、HDD の欠けが起きたときに、Discord へ送ります。設定しなくても、画面と履歴には残ります。</p><p>いまの設定：{}</p>{}{}{}{}{}"#,
            state,
            broken,
            missed,
            current,
            entry,
            details(
                "webhook-how",
                "URL の作り方",
                html!("<ol><li>Discord で、通知を受けたいチャンネルの設定を開きます。</li><li>「連携サービス」から Webhook を作ります。</li><li>「ウェブフック URL をコピー」を押し、上の欄に貼り付けます。</li></ol><p>URL を知っている人は、だれでもそのチャンネルに書き込めます。保存した後は、画面に表示しません。</p>")
            ),
        ),
    )
}
