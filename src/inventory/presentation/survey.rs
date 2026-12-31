//! 接続している HDD の調査。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::html::{Html, Press, Tone, badge, button, date, details};
use crate::foundation::presentation::screen::{Action, Desk};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_health::{DiskHealth, HealthStatus};
use crate::inventory::domain::disk_identity::DiskCapacity;
use crate::inventory::domain::disk_survey::{DiskSurvey, Mark, SurveyedDisk};

const DONE: &str = "HDD を調べ始めました。中を見るだけで、書き込みません。";

pub const ACTIONS: &[Action] = &[
    Action { path: "/survey/build", page: "/build", done: DONE, run: survey },
    Action { path: "/survey/replace", page: "/replace", done: DONE, run: survey },
];

fn survey(desk: &Desk, _: &Form) -> Outcome<()> {
    let inventory = Inventory::new(desk.env.clone());
    desk.jobs.start("HDD の調査", desk.env.now(), move || {
        inventory.survey().map(|_| ())
    })
}

pub fn survey_button(action: &str, press: Press, again: bool) -> Html {
    button(action, press, if again { "HDD を調べ直す" } else { "接続している HDD を調べる" }, &[])
}

pub fn health(h: &DiskHealth) -> Html {
    match h.status {
        HealthStatus::Normal => badge(Tone::Good, "故障の兆候なし"),
        HealthStatus::Sign => {
            let signs: Vec<String> = h.signs.iter().map(|s| s.describe()).collect();
            badge(Tone::Bad, &format!("故障の兆候：{}", signs.join("、")))
        }
        HealthStatus::Unreadable => badge(Tone::Warn, "SMART（HDD の自己診断）を読めない"),
    }
}

fn contents(d: &SurveyedDisk) -> Html {
    let f = &d.found;
    if d.is_blank() {
        return html!("空（データはありません）");
    }
    if !f.readable && f.folders.is_empty() {
        return html!("{} データがあるか、中を読めません{}", badge(Tone::Warn, "中身に注意"), filesystems(d));
    }
    let names = if f.folders.is_empty() { "ファイルなし".to_string() } else { f.folders.join("、") };
    let rest = if f.readable { "" } else { "。ほかに、中を読めない部分があります" };
    html!("{} {}（使用 {}）{}{}", badge(Tone::Warn, "データあり"), names, DiskCapacity::from_bytes(f.used_bytes).to_string(), rest, filesystems(d))
}

fn filesystems(d: &SurveyedDisk) -> Html {
    if d.found.filesystems.is_empty() { Html::none() } else { html!(" <small>形式：{}</small>", d.found.filesystems.join("、")) }
}

fn mark(d: &SurveyedDisk) -> Html {
    match &d.mark {
        Some(Mark::InUse(slot)) => badge(Tone::Info, &format!("{slot} で使用中")),
        Some(Mark::LooksLike(slot)) => badge(Tone::Warn, &format!("{slot} の HDD と見分けられない")),
        Some(Mark::OldNas) => badge(Tone::Warn, "この NAS で使っていた HDD"),
        Some(Mark::Removed { slot, .. }) => badge(Tone::Info, &format!("以前の交換で {slot} から外した HDD")),
        None => Html::none(),
    }
}

/// 見つかった HDD の一覧。`foot` は、HDD ごとの操作か、選べない理由。
pub fn list(survey: &DiskSurvey, foot: impl Fn(&SurveyedDisk) -> Html) -> Html {
    list_with(survey, &format!("OS のディスクを除いて {} 台", survey.disks.len()), foot)
}

/// 調査の時刻に続ける文を、呼び出し側が決める一覧。
pub fn list_with(survey: &DiskSurvey, headline: &str, foot: impl Fn(&SurveyedDisk) -> Html) -> Html {
    let card = |d: &SurveyedDisk| {
        let id = &d.identity;
        let serial = if d.has_serial() { id.serial.as_str() } else { "読めない" };
        let clash = if d.serial_clash { badge(Tone::Warn, "取り違えに注意：ほかの HDD と見分けにくい") } else { Html::none() };
        let slow = if d.is_slow() { badge(Tone::Warn, "USB 2.0 で接続（USB 3.0 の青い端子を使うと速い）") } else { Html::none() };
        html!(
            r#"<li class="disk"><div class="disk-head"><strong>{}</strong><span class="size">{}</span></div>
<dl class="facts"><div><dt>シリアル</dt><dd class="mono">{}</dd></div><div><dt>接続位置</dt><dd class="mono">{}</dd></div><div><dt>中身</dt><dd>{}</dd></div></dl>
<p class="badges">{}{}{}{}</p>{}</li>"#,
            id.model, id.capacity.to_string(), serial, id.port, contents(d), health(&d.health), mark(d), clash, slow, foot(d)
        )
    };
    // 使用中の HDD は、選ぶ HDD と間違えないように、分けて畳んでおく。
    let in_use = |d: &&SurveyedDisk| matches!(d.mark, Some(Mark::InUse(_)));
    let free = Html::join(survey.disks.iter().filter(|d| !in_use(d)).map(card));
    let used = Html::join(survey.disks.iter().filter(in_use).map(card));
    let blocked = match &survey.blocked {
        Some(why) => crate::foundation::presentation::html::notice(Tone::Bad, "初期化の対象を選べません", html!("<p>{}</p>", why)),
        None => Html::none(),
    };
    html!(
        r#"<p class="meta">{} に調査。{}</p>{}{}{}"#,
        date(&survey.at),
        headline,
        blocked,
        if free.is_empty() { html!(r#"<p class="empty">選べる HDD は見つかりませんでした。接続と電源を確認して、調べ直してください。</p>"#) } else { html!(r#"<ul class="disks">{}</ul>"#, free) },
        if used.is_empty() { used } else { details("used-disks", "この NAS で使用中の HDD", html!(r#"<ul class="disks">{}</ul>"#, used)) },
    )
}
