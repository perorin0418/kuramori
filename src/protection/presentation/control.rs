//! 1 回だけ通す操作・件数の上限・動作の試験の画面。

use crate::confirmation::presentation::panel::{CANCEL, Panel};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::presentation::html::{Html, Press, Tone, badge, button, date, details, form, notice, preview, section, submit, working};
use crate::foundation::presentation::screen::{Action, Desk};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::protection::application::limits::Limits;
use crate::protection::application::pass::Pass;
use crate::protection::application::runner::Runner;
use crate::protection::application::trial::Trial;
use crate::protection::domain::change_limit::ChangeLimit;
use crate::protection::domain::change_set::ChangeKind;
use crate::protection::domain::protection_setup::{SetupState, TrialItem};

pub const ACTIONS: &[Action] = &[
    Action { path: "/pass/request", page: "/restore", done: "受け付けました。確認コードを入力すると、すぐに sync します。", run: |d, f| Pass::new(d.env.clone()).request(f.get("list")) },
    Action { path: "/pass/confirm", page: "/restore", done: "確認できました。sync を始めました。", run: confirm_pass },
    Action { path: "/pass/cancel", page: "/restore", done: "依頼を取り消しました。sync はしていません。", run: |d, _| Pass::new(d.env.clone()).cancel() },
    Action { path: "/limits/change", page: "/settings", done: "受け付けました。上限を大きくするときは、確認コードを入れると変わります。", run: change_limits },
    Action { path: "/limits/confirm", page: "/settings", done: "件数の上限を変えました。", run: confirm_limits },
    Action { path: "/trial/reboot", page: "/build", done: "Pi を再起動します。1〜3 分後に、この画面を開き直してください。", run: |d, _| Trial::new(d.env.clone()).approve_reboot() },
];

fn confirm_pass(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let ready = Pass::new(desk.env.clone()).confirm(form.get("code"))?;
    // 終わり方は履歴に残り、「状態」に出る。
    desk.jobs.start("確認した変更の sync", desk.env.now(), move || {
        let state = ready.run().state;
        if state.is_success() { Ok(()) } else { Err(Problem::new(state.reason(), state.next())) }
    })
}

fn change_limits(desk: &Desk, form: &Form) -> Outcome<()> {
    let wanted = ChangeLimit::parse(form.get("removed"), form.get("updated"))?;
    Limits::new(desk.env.clone()).change(wanted).map(|_| ())
}

fn confirm_limits(desk: &Desk, form: &Form) -> Outcome<()> {
    let limits = Limits::new(desk.env.clone());
    let waiting = limits.waiting()?.ok_or_else(|| Problem::new("確認を待っている変更はありません。", "上限の変更からやり直してください。"))?;
    limits.confirm(&waiting, form.get("code"))
}

/// 見送った変更を 1 回だけ通す欄。無ければ空。`searched` は、削除したファイルの一覧が下にあるか。
pub fn pass(desk: &Desk, searched: bool) -> Outcome<Html> {
    let pass = Pass::new(desk.env.clone());
    if let Some(r) = pass.current()? {
        let lists = |title: &str, kind| preview(&format!("pass-{title}"), title, &r.list.changes.paths(kind));
        let ask = Panel {
            action: "/pass/confirm",
            button: "この変更を 1 回だけ通す",
            effect: "すぐに sync します。消したファイルは、もう復元できなくなります。",
            extra: Html::none(),
            about: None,
            cancel: CANCEL,
        }
        .show(desk, &r.confirmation_id)?;
        let body = match ask {
            Some(p) => p,
            None => html!("{}{}", working("いま動いている sync か scrub が終わるのを待っています"), button("/pass/cancel", Press::Plain, "依頼を取り消す", &[])),
        };
        return Ok(section("見送った変更を 1 回だけ通す", html!("{}{}{}", lists("削除", ChangeKind::Removed), lists("書き換え", ChangeKind::Updated), body)));
    }
    let Some(s) = Runner::new(desk.env.clone()).skipped_changes() else { return Ok(Html::none()) };
    let back = if searched {
        html!("<p>下の「削除したファイル」で選んで、復元してください。</p>")
    } else {
        html!("<p>削除したファイルを調べて、戻すものを選びます。</p>{}", button("/restore/search", Press::Main, "削除したファイルを調べる", &[]))
    };
    Ok(section(
        "見送った変更",
        html!(
            r#"{}{}{}<div class="either"><div><h3>間違って消したものがある</h3>{}</div><div><h3>すべて自分で変えた</h3><p>この一覧にある変更だけを、1 回だけ通します。通すと、消したファイルは復元できなくなります。</p>{}</div></div>"#,
            notice(Tone::Warn, "件数が多いので、sync を見送っています", html!("<p>{} の sync で見つかりました。</p>", date(&s.at))),
            preview("skipped-removed", "削除", &s.changes.paths(ChangeKind::Removed)),
            preview("skipped-updated", "書き換え", &s.changes.paths(ChangeKind::Updated)),
            back,
            button("/pass/request", Press::Plain, "この変更を 1 回だけ通す", &[("list", &s.id)]),
        ),
    ))
}

pub fn limits(desk: &Desk) -> Outcome<Html> {
    let limits = Limits::new(desk.env.clone());
    let now = limits.current()?;
    let body = match limits.waiting()? {
        Some(w) => Panel {
            action: "/limits/confirm",
            button: "上限を変える",
            effect: "この件数までの削除と書き換えは、止まらずに sync されます。",
            extra: Html::none(),
            about: None,
            cancel: CANCEL,
        }
        .show(desk, &w.confirmation_id)?
        .unwrap_or_default(),
        None => form(
            "/limits/change",
            html!(
                r#"<div class="fields"><label class="field short"><span>削除（件）</span><input name="removed" inputmode="numeric" value="{}" required></label><label class="field short"><span>書き換え（件）</span><input name="updated" inputmode="numeric" value="{}" required></label></div>{}"#,
                now.max_removed,
                now.max_updated,
                submit(Press::Main, "保存する")
            ),
        ),
    };
    Ok(section(
        "1 回の sync で許す変更の件数",
        html!("<p>これより多く消えていたり、書き換わっていたりしたら、sync を見送って知らせます。うっかり大量に消したときに、復元できる状態を残すためです。</p><p>いまの上限：<strong>{}</strong></p>{}<p class=\"note\">小さくするのは、すぐにできます。大きくするときは、確認コードが必要です。</p>", now.describe(), body),
    ))
}

/// 動作の試験の画面。復元の確認コードは、recovery が続けて示す。
pub fn trial(desk: &Desk, built: bool) -> Outcome<Html> {
    let setup = Trial::new(desk.env.clone()).current()?;
    let (class, state) = match (built, setup.state) {
        (false, _) => ("later", badge(Tone::Quiet, "この後")),
        (_, SetupState::Enabled) => ("done", badge(Tone::Good, "合格")),
        _ => ("now", badge(Tone::Info, "いまここ")),
    };
    let rows = Html::join(TrialItem::ALL.iter().map(|item| {
        let side = match setup.results.iter().find(|r| r.item == *item) {
            Some(r) if r.passed => badge(Tone::Good, "合格"),
            Some(_) => badge(Tone::Bad, "不合格"),
            None if setup.state == SetupState::Testing && setup.next_item() == Some(*item) => badge(Tone::Info, "試験中"),
            None => badge(Tone::Quiet, "まだ"),
        };
        html!(r#"<li><div><strong>{}</strong></div><div class="side">{}</div></li>"#, item.label(), side)
    }));
    let items = html!(r#"<ul class="rows tight">{}</ul>"#, rows);
    let start = |label: &str| button("/trial/start", Press::Main, label, &[]);
    let body = match setup.state {
        _ if !built => html!("<p>保存・復元と、異常のときに止まることを、試験用のファイルで確かめます。合格すると、毎晩の sync が動き始めます。</p>"),
        SetupState::Enabled => html!("<p>7 項目に合格し、毎晩の sync と毎週の scrub が動いています。</p>{}", details("trial-results", "試験の結果", items)),
        SetupState::Testing => html!("{}", items),
        SetupState::AwaitingReboot => html!(
            "{}{}{}",
            items,
            notice(Tone::Info, "Pi を再起動してもよいですか", html!("<p>電源を入れたときに、登録している HDD と /srv/pool が自動で戻ることを確かめます。Pi で動いているほかの作業は中断します。再起動の後は、残りの試験が自動で進みます。</p>")),
            button("/trial/reboot", Press::Main, "Pi を再起動する", &[]),
        ),
        SetupState::Untested if !setup.failure.is_empty() => html!(
            r#"{}{}{}"#,
            notice(Tone::Bad, "試験は不合格でした", html!(r#"<p class="lines">{}</p><p class="next lines"><b>次にすること：</b>{}</p>"#, setup.failure, setup.next)),
            items,
            start("もう一度試験する"),
        ),
        SetupState::Untested => html!(
            "<p>大事なファイルを入れる前に、保存・復元と、異常のときに止まることを、試験用のファイルで確かめます。途中で 1 回、確認コードの入力と、Pi の再起動があります。入れてあるファイルには触れません。</p>{}{}",
            items,
            start("動作の試験を始める"),
        ),
    };
    Ok(html!(r#"<li class="step {}"><div class="step-head"><span class="number" aria-hidden="true">5</span><h2>動作を試す</h2>{}</div><div class="step-body">{}</div></li>"#, class, state, body))
}
