//! 構成の変更の画面。HDD の追加、取り外し、パリティ用の変更を、ここから始める。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::presentation::panel::{CANCEL, Panel};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::presentation::html::{Html, Press, Tone, badge, button, hidden, notice, section, working};
use crate::foundation::presentation::screen::{Action, Advice, Desk, Topic};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::inventory::application::inventory::Inventory;
use crate::inventory::presentation::survey;
use crate::protection::application::change_guard::layout_change;
use crate::provisioning::application::build::Build;
use crate::provisioning::application::change::Request;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::layout_change::{ChangeKind, ChangeState, LayoutChange};
use crate::provisioning::domain::shared::DiskSlot;

const PAGE: &str = "/layout";
const JOB: &str = "構成の変更";

pub const ACTIONS: &[Action] = &[
    Action { path: "/layout/survey", page: PAGE, done: "HDD を調べ始めました。中を見るだけで、書き込みません。", run: survey_disks },
    Action { path: "/layout/request", page: PAGE, done: "受け付けました。まだ何も変えていません。内容を確認して、確認コードを入力してください。", run: request },
    Action { path: "/layout/confirm", page: PAGE, done: "確認できました。構成の変更を始めました。", run: confirm },
    Action { path: "/layout/cancel", page: PAGE, done: "依頼を取り消しました。何も変えていません。", run: |d, f| layout_change(d.env.clone()).cancel(f.get("id")) },
    Action { path: "/layout/abort", page: PAGE, done: "中止を受け付けました。元の構成に戻します。", run: abort },
    Action { path: "/layout/resume", page: PAGE, done: "続きから始めました。", run: resume },
];

fn survey_disks(desk: &Desk, _: &Form) -> Outcome<()> {
    let inventory = Inventory::new(desk.env.clone());
    desk.jobs.start("HDD の調査", desk.env.now(), move || inventory.survey().map(|_| ()))
}

fn kind_of(text: &str) -> Outcome<ChangeKind> {
    serde_json::from_value(serde_json::Value::String(text.into()))
        .map_err(|_| Problem::new("操作の指定が正しくありません。", "画面を開き直して、選び直してください。"))
}

fn request(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let target = DiskSlot::parse(form.get("slot"));
    let disk_key = Some(form.get("disk").to_string()).filter(|d| !d.is_empty());
    layout_change(desk.env.clone()).request(&Request { kind: kind_of(form.get("kind"))?, target, disk_key }).map(|_| ())
}

fn confirm(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let change = layout_change(desk.env.clone());
    let id = form.get("id").to_string();
    change.confirm(&id, form.get("code"), form.get("serial"), form.get("disposed") == "yes")?;
    desk.jobs.start(JOB, desk.env.now(), move || change.run(&id))
}

/// 動いていれば印を置くだけで返る。止まっていれば、元に戻す処理を時間をかけて行う。
fn abort(desk: &Desk, form: &Form) -> Outcome<()> {
    let change = layout_change(desk.env.clone());
    let id = form.get("id").to_string();
    if change.is_running_now() {
        return change.abort(&id);
    }
    desk.jobs.start("構成の変更の中止", desk.env.now(), move || change.abort(&id))
}

fn resume(desk: &Desk, form: &Form) -> Outcome<()> {
    let change = layout_change(desk.env.clone());
    let id = form.get("id").to_string();
    desk.jobs.start(JOB, desk.env.now(), move || change.run(&id))
}

/// 途中の構成の変更があれば、状態のページの「次にすること」に出す。
pub fn advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    let Some(c) = layout_change(desk.env.clone()).current()?.filter(|c| !c.state.is_over()) else { return Ok(vec![]) };
    let (title, next) = match c.state {
        ChangeState::Requested => ("構成の変更の確認待ちです", "内容を確認して、確認コードを入力してください。まだ何も変えていません。".to_string()),
        ChangeState::Reconfirming => ("構成の変更が再確認待ちです", "状況が変わったので、止めています。内容を確認して、確認コードで確認し直してください。".to_string()),
        ChangeState::Aborting => {
            let reason = c.reason.clone().unwrap_or_else(|| "利用者が中止しました".into());
            ("構成の変更の中止中です", format!("中止の理由：{reason} {} {}", restorable(desk, &c)?, aborting_next(desk, &c)?))
        }
        _ => ("構成の変更中です", "終わるのを待ってください。終わるまで、定時の sync と scrub はしません。".to_string()),
    };
    let title = format!("{title}（{}：{}、{}）", c.kind.label(), c.target, c.state.label());
    Ok(vec![Advice::new(Topic::Layout, title, next).held().link(PAGE, "構成の変更を開く")])
}

fn aborting_next(desk: &Desk, c: &LayoutChange) -> Outcome<String> {
    Ok(if c.asked {
        "「構成」の画面で内容を確認して、確認コードを入力してください。".into()
    } else if !Pool::new(desk.env.clone()).missing()?.is_empty() {
        "「交換」の画面で、欠けている HDD を交換してください。交換と復元が終わると、中止の続き（元の構成の sync）を自動で行います。".into()
    } else {
        "元の構成に戻しています。止まっているときは、原因を取り除いて、「構成」の画面で続きから進めてください。".into()
    })
}

/// 欠けている HDD を、パリティから復元できるか。
fn restorable(desk: &Desk, c: &LayoutChange) -> Outcome<String> {
    let missing = Pool::new(desk.env.clone()).missing()?;
    let data: Vec<String> = missing.iter().filter(|s| s.is_data()).map(DiskSlot::name).collect();
    if data.is_empty() {
        return Ok("データ用の HDD はそろっているので、ファイルは失われていません。".into());
    }
    let parity = Inventory::new(desk.env.clone()).register()?.unwrap_or_default().parity_slots().len();
    let mut unusable: std::collections::BTreeSet<DiskSlot> = missing.iter().copied().collect();
    unusable.extend(c.rewriting);
    let data = data.join("、");
    Ok(if unusable.len() <= parity {
        format!("{data} のファイルは、直近の sync の内容に復元できる状態です。")
    } else {
        format!("欠けている台数がパリティ用の台数を超えているので、{data} のファイルは復元できないことがあります。")
    })
}

pub fn page(desk: &Desk) -> Outcome<Html> {
    if !Build::new(desk.env.clone()).current()?.is_some_and(|b| b.is_configured()) {
        return Ok(section("構成の変更", html!(r#"<p>NAS の構築が終わると、HDD の追加や取り外しができます。</p><p><a class="button main" href="/build">構築を進める</a></p>"#)));
    }
    let current = layout_change(desk.env.clone()).current()?;
    match current {
        Some(c) if !c.state.is_over() => Ok(html!("{}{}", open(desk, &c)?, disks(desk, false)?)),
        last => Ok(html!("{}{}{}", last.as_ref().map(result).unwrap_or_default(), disks(desk, true)?, additions(desk)?)),
    }
}

/// 終わった変更の結果。
fn result(c: &LayoutChange) -> Html {
    let what = format!("{}（{}）", c.kind.label(), c.target);
    let reason = c.reason.clone().unwrap_or_default();
    match c.state {
        ChangeState::Completed => {
            let unplug = match &c.unplug {
                Some(disk) => html!(r#"<p class="lines"><strong>外した HDD は、抜いてよい状態です。</strong> {}</p>"#, disk),
                None => Html::none(),
            };
            notice(Tone::Good, &format!("{what}が終わりました"), unplug)
        }
        ChangeState::Aborted => {
            let unplug = match &c.unplug {
                Some(disk) => html!(r#"<p class="lines"><strong>追加しようとした HDD は、抜いてよい状態です。</strong> {}</p>"#, disk),
                None => Html::none(),
            };
            notice(Tone::Info, &format!("{what}を中止して、元の構成に戻しました"), html!("<p>{}</p>{}", reason, unplug))
        }
        _ => notice(Tone::Info, &format!("{what}は、始めませんでした"), html!("<p>{}</p>", reason)),
    }
}

/// いまの構成。`remove` なら、取り外せる HDD にボタンを出す。
fn disks(desk: &Desk, remove: bool) -> Outcome<Html> {
    let register = Inventory::new(desk.env.clone()).register()?.unwrap_or_default();
    let states = Pool::new(desk.env.clone()).states()?;
    let slots = register.slots();
    let data = slots.iter().filter(|s| s.is_data()).count();
    let parity = slots.len() - data;
    let rows = Html::join(register.disks.iter().map(|(slot, disk)| {
        let id = &disk.identity;
        let state = match states.iter().find(|(s, _)| s == slot) {
            Some((_, s)) if s.is_ready() => badge(Tone::Good, s.describe()),
            Some((_, s)) => badge(Tone::Bad, s.describe()),
            None => Html::none(),
        };
        let kind = if slot.is_parity() { ChangeKind::RemoveParity } else { ChangeKind::RemoveData };
        let removable = remove && if slot.is_parity() { parity > 1 } else { data > 1 };
        let action = if removable {
            let kind = serde_json::to_value(kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            button("/layout/request", Press::Quiet, &format!("{slot} を取り外す"), &[("kind", &kind), ("slot", &slot.name())])
        } else {
            Html::none()
        };
        html!(
            r#"<li><div><strong>{}</strong><span>{}</span><span>{}</span><span class="mono">{}</span></div><div class="side">{}{}</div></li>"#,
            slot.name(), id.model, id.capacity.to_string(), id.serial, state, action
        )
    }));
    let note = if parity == 1 {
        "パリティ用は 1 台です。2 台以上にすると、HDD が同時に 2 台故障しても復元できます。"
    } else {
        "パリティ用の台数までは、HDD が同時に故障しても復元できます。"
    };
    Ok(section(
        "いまの構成",
        html!(r#"<p class="meta">データ用 {} 台、パリティ用 {} 台。{}</p><ul class="rows">{}</ul>"#, data, parity, note, rows),
    ))
}

/// 接続している HDD を選んで、追加や入れ替えを依頼する。
fn additions(desk: &Desk) -> Outcome<Html> {
    let inventory = Inventory::new(desk.env.clone());
    let lead = html!("<p>USB で新しい HDD を接続してから調べます。中を見るだけで、書き込みません。</p>");
    let Some(found) = inventory.last_survey() else {
        return Ok(section("HDD を追加する・パリティ用を変更する", html!("{}{}", lead, survey::survey_button("/layout/survey", Press::Main, false))));
    };
    let parity = inventory.register()?.map(|r| r.parity_slots()).unwrap_or_default();
    let list = survey::list(&found, |d| {
        if let Some(why) = found.refusal_in_place(d) {
            return html!(r#"<p class="meta">選べません：{}</p>"#, why);
        }
        let key = d.identity.key();
        let ask = |kind: &str, slot: &str, label: &str| button("/layout/request", Press::Plain, label, &[("kind", kind), ("slot", slot), ("disk", &key)]);
        let swaps = Html::join(parity.iter().map(|s| ask("swap_parity", &s.name(), &format!("{s} のパリティ用を変更する"))));
        html!(r#"<div class="row">{}{}{}</div>"#, ask("add_data", "", "データ用に追加"), ask("add_parity", "", "パリティ用に追加"), swaps)
    });
    Ok(section(
        "HDD を追加する・パリティ用を変更する",
        html!("{}{}{}", lead, survey::survey_button("/layout/survey", Press::Plain, true), list),
    ))
}

/// 終わっていない変更。
fn open(desk: &Desk, c: &LayoutChange) -> Outcome<Html> {
    let title = format!("{}（{}）", c.kind.label(), c.target);
    if (matches!(c.state, ChangeState::Requested | ChangeState::Reconfirming) || c.asked)
        && let Some(panel) = confirmation(desk, c, &title)?
    {
        return Ok(section("確認", panel));
    }
    let running = desk.jobs.running().is_some() || layout_change(desk.env.clone()).is_running_now();
    let status = if running {
        working(&format!("{title}：{}", c.state.label()))
    } else {
        notice(Tone::Warn, &format!("{title}が途中で止まっています（{}）", c.state.label()), html!("<p>{}</p>", c.reason.clone().unwrap_or_else(|| "続きから進めるか、中止してください。".into())))
    };
    let resume = if running { Html::none() } else { button("/layout/resume", Press::Main, "続きから進める", &[("id", &c.id)]) };
    let stop = if c.can_abort() {
        html!(
            r#"<div class="leave"><p>中止すると、元の構成に戻します。確認コードはいりません。</p>{}</div>"#,
            button("/layout/abort", Press::Danger, "中止して、元に戻す", &[("id", &c.id)])
        )
    } else {
        html!(r#"<p class="meta">新しい構成の計算が終わったので、中止はできません。仕上げが終わるまで待ってください。</p>"#)
    };
    Ok(section("進み具合", html!("{}{}{}{}", track(c), status, resume, stop)))
}

fn track(c: &LayoutChange) -> Html {
    let middle = match c.kind {
        ChangeKind::RemoveData => "ファイルの移動",
        ChangeKind::RemoveParity => "構成の切り替え",
        _ => "HDD の初期化",
    };
    let here = match c.state {
        ChangeState::Requested | ChangeState::Confirmed | ChangeState::Preparing => 0,
        ChangeState::Initializing | ChangeState::Moving => 1,
        ChangeState::Syncing => 2,
        _ if c.synced => 3,
        _ => 2,
    };
    let items = Html::join(["準備", middle, "パリティの計算", "仕上げ"].iter().enumerate().map(|(i, name)| {
        let class = if i < here { "past" } else if i == here { "here" } else { "" };
        html!(r#"<li class="{}">{}</li>"#, class, *name)
    }));
    html!(r#"<ol class="track">{}</ol>"#, items)
}

fn confirmation(desk: &Desk, c: &LayoutChange, title: &str) -> Outcome<Option<Html>> {
    let Some(waiting) = Confirmation::new(desk.env.clone()).waiting()?.filter(|w| w.id == c.confirmation_id) else { return Ok(None) };
    let again = c.state == ChangeState::Reconfirming || c.asked;
    let mut facts = vec![];
    let mut warnings = vec![];
    for line in waiting.operation.display.lines().skip(1) {
        let fact = line.starts_with("初期化する HDD") || line.starts_with("外す HDD") || line.ends_with("になります。");
        if fact { facts.push(line) } else { warnings.push(line) }
    }
    let target = html!(
        r#"{}{}{}"#,
        if again { notice(Tone::Warn, "状況が変わったので、止めています", html!("<p>{}</p>", c.reason.clone().unwrap_or_default())) } else { Html::none() },
        Html::join(facts.iter().map(|f| html!("<p>{}</p>", *f))),
        if warnings.is_empty() {
            Html::none()
        } else {
            notice(Tone::Warn, "始める前に確認してください", html!("<ul>{}</ul>", Html::join(warnings.iter().map(|w| html!("<li>{}</li>", *w)))))
        }
    );
    let mut extra = vec![hidden("id", &c.id)];
    if let Some(disk) = &c.new_disk
        && !again
    {
        if !disk.is_blank() {
            extra.push(html!(r#"<label class="pick"><input type="checkbox" name="disposed" value="yes" required><span>この HDD の中身は、退避済みか不要です。</span></label>"#));
        }
        if disk.has_serial() {
            extra.push(html!(r#"<label class="field"><span>この HDD のシリアル（HDD のラベルを見て入力）</span><input name="serial" autocomplete="off" autocapitalize="characters" spellcheck="false" required><small>違う HDD を消さないための確認です。画面を写さず、HDD 本体のラベルを見て入力してください。</small></label>"#));
        }
    }
    let effect = match c.kind {
        _ if c.asked => "元の構成で、件数の上限を超えた変更を 1 回だけ sync して、中止を終えます。",
        _ if again => "止めたところから、続けます。",
        ChangeKind::AddData => "選んだ HDD を初期化して、データ用に加えます。/srv/pool の容量が増えます。",
        ChangeKind::RemoveData => "この HDD のファイルを、ほかのデータ用に移してから、構成から外します。移している間、/srv/pool は読み取り専用です。",
        ChangeKind::AddParity => "選んだ HDD を初期化して、パリティ用に加えます。全体を計算するので、時間がかかります。",
        ChangeKind::RemoveParity => "この HDD を構成から外します。同時に故障しても復元できる台数が、1 台減ります。",
        ChangeKind::SwapParity => "この HDD を外し、選んだ HDD を初期化してパリティ用にします。全体を計算するので、時間がかかります。",
    };
    let erases = !again && c.new_disk.is_some();
    let label = match c.kind {
        _ if again => "続ける",
        ChangeKind::RemoveData => "取り外しを始める",
        ChangeKind::RemoveParity => "取り外す",
        _ => "この HDD を消して始める",
    };
    let panel = Panel { action: "/layout/confirm", button: label, effect, extra: Html::join(extra), about: Some((title.to_string(), target)), cancel: CANCEL };
    let shown = if erases { panel.show(desk, &c.confirmation_id)? } else { panel.show_calm(desk, &c.confirmation_id)? };
    // 依頼の取り消しは、変更の状態にも残す。
    let cancel = if c.asked {
        Html::none()
    } else if again {
        button("/layout/abort", Press::Plain, "中止して、元に戻す", &[("id", &c.id)])
    } else {
        button("/layout/cancel", Press::Plain, "この依頼をやめる", &[("id", &c.id)])
    };
    Ok(shown.map(|panel| html!("{}{}", panel, cancel)))
}
