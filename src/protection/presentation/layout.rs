//! 構成の変更の画面。HDD・SSD の追加、取り外し、パリティ用の変更を、ここから始める。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::presentation::panel::{CANCEL, Panel};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::presentation::html::{Html, Press, Tone, aside, badge, button, hidden, link, notice, plain_cause, preview, raw_output, section, working};
use crate::foundation::presentation::screen::{Action, Advice, Desk, Topic};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_identity::{DiskCapacity, DiskIdentity, MAX_PARITY};
use crate::inventory::domain::disk_survey::Mark;
use crate::inventory::presentation::survey;
use crate::protection::application::change_guard::layout_change;
use crate::protection::application::runner::Runner;
use crate::protection::domain::change_set::ChangeKind as FileChange;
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
            let reason = plain_cause(&reason).map_or(reason, str::to_string);
            ("構成の変更の中止中です", format!("中止の理由：{reason} {} {}", restorable(desk, &c)?, aborting_next(desk, &c)?))
        }
        _ if is_running(desk) => ("構成の変更中です", "終わるのを待ってください。終わるまで、定時の sync と scrub はしません。".to_string()),
        _ if c.blocked => (
            "構成の変更が、開いているファイルを待っています",
            "ファイルを閉じてください。1 分ごとに、もう一度試します。終わるまで、定時の sync と scrub はしません。".to_string(),
        ),
        _ => {
            let choice = if c.can_abort() { "続きから進めるか、中止してください" } else { "続きから進めてください" };
            ("構成の変更が途中で止まっています", format!("「構成」の画面で、{choice}。終わるまで、定時の sync と scrub はしません。"))
        }
    };
    let title = format!("{title}（{}：{}、{}）", c.kind.label(), c.target, c.state.label());
    Ok(vec![Advice::new(Topic::Layout, title, next).held().link(PAGE, "構成の変更を開く")])
}

fn is_running(desk: &Desk) -> bool {
    desk.jobs.running().is_some() || layout_change(desk.env.clone()).is_running_now()
}

fn aborting_next(desk: &Desk, c: &LayoutChange) -> Outcome<String> {
    Ok(if c.asked {
        "「構成」の画面で内容を確認して、確認コードを入力してください。".into()
    } else if !Pool::new(desk.env.clone()).missing()?.is_empty() {
        "「交換」の画面で、欠けている HDD を交換してください。つなぎ直した場合は、同じ画面で戻ったことを確認してください。交換と復元、または確認が終わると、中止の続き（元の構成の sync）を自動で行います。".into()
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
        return Ok(section("構成の変更", html!(r#"<p>NAS の構築が終わると、HDD・SSD の追加や取り外しができます。</p><p><a class="button main" href="/build">構築を進める</a></p>"#)));
    }
    let current = layout_change(desk.env.clone()).current()?;
    match current {
        Some(c) if !c.state.is_over() => Ok(html!("{}{}{}", leftovers(desk)?, open(desk, &c)?, disks(desk, false, Some(&c))?)),
        last => Ok(html!(
            r#"{}{}{}<div id="add">{}</div>"#,
            leftovers(desk)?,
            last.as_ref().map(result).unwrap_or_default(),
            disks(desk, true, None)?,
            additions(desk)?
        )),
    }
}

/// 中止で消さずに残したコピー。
fn leftovers(desk: &Desk) -> Outcome<Html> {
    let found = layout_change(desk.env.clone()).leftover_copies()?;
    if found.is_empty() {
        return Ok(Html::none());
    }
    let rows = Html::join(found.iter().map(|path| html!(r#"<li class="mono">{}</li>"#, path)));
    Ok(notice(
        Tone::Warn,
        &format!("中止で消さずに残したコピーが {} 件あります", found.len()),
        html!("<p>移す元を読めないか、内容が一致しないので、消していません。元のファイルを確認して、要らなければ消してください。</p><ul>{}</ul>", rows),
    ))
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
            let why = match plain_cause(&reason) {
                Some(plain) => html!(
                    r#"<p>{}</p><p><b>次にすること：</b>HDD の電源と USB ケーブルを確認して、もう一度依頼してください。同じ失敗が続くときは、下の出力を確認してください。</p>{}"#,
                    plain,
                    raw_output("raw-reason", &reason)
                ),
                None => html!("<p>{}</p>", reason),
            };
            notice(Tone::Warn, &aborted_title(c), html!("{}{}", why, unplug))
        }
        _ => notice(Tone::Info, &format!("{what}は、始めませんでした"), html!("<p>{}</p>", reason)),
    }
}

fn aborted_title(c: &LayoutChange) -> String {
    // 人が中止したときは、失敗とは言わない。
    let how = if c.reason.as_deref() == Some("人が中止しました。") { "を中止しました" } else { "はできませんでした" };
    format!("{}（{}）{how}（元の構成に戻しました）", c.kind.label(), c.target)
}

/// 直近の構成の変更が中止で終わっていれば、状態のページでも知らせる。
pub fn aborted(desk: &Desk) -> Outcome<Html> {
    let Some(c) = layout_change(desk.env.clone()).current()?.filter(|c| c.state == ChangeState::Aborted) else { return Ok(Html::none()) };
    let reason = c.reason.clone().unwrap_or_default();
    let reason = plain_cause(&reason).map_or(reason, str::to_string);
    Ok(notice(Tone::Warn, &aborted_title(&c), html!("<p>{}</p><p>{}</p>", reason, link(PAGE, Press::Plain, "構成の画面で確認する"))))
}

/// いまの構成。`remove` なら、取り外せる HDD にボタンを出す。`change` があれば、対象と予定を示す。
fn disks(desk: &Desk, remove: bool, change: Option<&LayoutChange>) -> Outcome<Html> {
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
            button("/layout/request", Press::Small, &format!("{slot} を取り外す"), &[("kind", &kind), ("slot", &slot.name())])
        } else {
            Html::none()
        };
        let plan = change.filter(|c| c.target == *slot).map(|c| match c.kind {
            ChangeKind::RemoveData | ChangeKind::RemoveParity => badge(Tone::Warn, "取り外しの対象"),
            ChangeKind::SwapParity => badge(Tone::Warn, "入れ替えの対象"),
            ChangeKind::AddData | ChangeKind::AddParity => badge(Tone::Info, "追加の対象"),
        });
        let class = if plan.is_some() { "marked" } else { "" };
        html!(
            r#"<li class="{}"><div><strong>{}</strong><span>{}</span><span>{}</span><span class="mono">{}</span></div><div class="side">{}{}{}</div></li>"#,
            class, slot.name(), id.model, id.capacity.to_string(), id.serial, plan.unwrap_or_default(), state, action
        )
    }));
    // 追加や入れ替えで入る HDD は、予定の行にする。
    let planned = match change {
        Some(c) if !matches!(c.kind, ChangeKind::RemoveData | ChangeKind::RemoveParity) && (c.kind == ChangeKind::SwapParity || !slots.contains(&c.target)) => {
            c.new_disk.as_ref().map(|d| {
                let id = &d.identity;
                html!(
                    r#"<li class="planned"><div><strong>{}（予定）</strong><span>{}</span><span>{}</span><span class="mono">{}</span></div><div class="side">{}</div></li>"#,
                    c.target.name(), id.model, id.capacity.to_string(), id.serial,
                    badge(Tone::Info, if c.kind == ChangeKind::SwapParity { "入れ替え後の予定" } else { "追加の予定" })
                )
            })
        }
        _ => None,
    }
    .unwrap_or_default();
    // 復元できる台数は、HDD がそろっていて、構成がまだ変わっていないときだけ言える。
    let settled = states.iter().all(|(_, s)| s.is_ready()) && change.is_none_or(|c| c.state == ChangeState::Requested);
    let note = if settled { protection_note(parity) } else { String::new() };
    let add = if remove { html!(r##"<a class="button small" href="#add">HDD・SSD を追加する</a>"##) } else { Html::none() };
    Ok(html!(
        r#"<section><div class="titled"><h2>いまの構成</h2>{}</div><p class="meta">データ用 {} 台、パリティ用 {} 台。{}</p><ul class="rows">{}{}</ul></section>"#,
        add, data, parity, note, rows, planned
    ))
}

/// いまのパリティ用の台数で、同時に何台の故障まで復元できる構成か。
fn protection_note(parity: usize) -> String {
    // いまの復元の可否（sync や交換の復元の状況）は、状態の画面が示す。ここでは構成の台数だけを言う。
    let now = format!("この構成で復元できる台数は{} {parity} 台までです。", if parity > 1 { "、同時に" } else { "" });
    if parity >= usize::from(MAX_PARITY) {
        return now;
    }
    let more = parity + 1;
    format!("{now}パリティ用を {more} 台にすると、この台数は {more} 台になります。")
}

/// 接続している HDD を選んで、追加や入れ替えを依頼する。
fn additions(desk: &Desk) -> Outcome<Html> {
    let inventory = Inventory::new(desk.env.clone());
    let lead = html!("<p>USB で新しい HDD か SSD を接続してから調べます。中を見るだけで、書き込みません。</p>");
    let Some(found) = inventory.last_survey() else {
        return Ok(section("HDD・SSD を追加する・パリティ用を変更する", html!("{}{}", lead, survey::survey_button("/layout/survey", Press::Main, false))));
    };
    let parity = inventory.register()?.map(|r| r.parity_slots()).unwrap_or_default();
    let in_use = found.disks.iter().filter(|d| matches!(d.mark, Some(Mark::InUse(_)))).count();
    let addable = found.disks.iter().filter(|d| !matches!(d.mark, Some(Mark::InUse(_))) && found.refusal_in_place(d).is_none()).count();
    let headline = format!("追加できる HDD・SSD {addable} 台（使用中 {in_use} 台）");
    let list = survey::list_with(&found, &headline, |d| {
        if let Some(why) = found.refusal_in_place(d) {
            return html!(r#"<p class="meta">選べません：{}</p>"#, why);
        }
        let key = d.identity.key();
        let ask = |kind: &str, slot: &str, label: &str, result: &str| {
            let press = button("/layout/request", Press::Plain, label, &[("kind", kind), ("slot", slot), ("disk", &key)]);
            html!("<li>{}<small>{}</small></li>", press, result)
        };
        let swaps = Html::join(parity.iter().map(|s| {
            ask("swap_parity", &s.name(), &format!("{s} をこの HDD に入れ替える"), &format!("この HDD を消して {s} にします。今の {s} の HDD は外します。"))
        }));
        html!(
            r#"<ul class="choices">{}{}{}</ul>"#,
            ask("add_data", "", "データ用に追加", "この HDD を消して、/srv/pool の容量を増やします。"),
            ask("add_parity", "", "パリティ用に追加", "この HDD を消して、同時に故障しても復元できる台数を 1 台増やします。"),
            swaps
        )
    });
    Ok(section(
        "HDD・SSD を追加する・パリティ用を変更する",
        html!("{}{}{}", lead, survey::survey_button("/layout/survey", Press::Plain, true), list),
    ))
}

/// 終わっていない変更。
fn open(desk: &Desk, c: &LayoutChange) -> Outcome<Html> {
    let title = format!("{}（{}）", c.kind.label(), c.target);
    if (matches!(c.state, ChangeState::Requested | ChangeState::Reconfirming) || c.asked)
        && let Some(panel) = confirmation(desk, c, &title)?
    {
        return Ok(panel);
    }
    let running = is_running(desk);
    let status = if running {
        working(&format!("{title}：{}", c.state.label()))
    } else {
        let reason = c.reason.clone().unwrap_or_else(|| "続きから進めるか、中止してください。".into());
        let body = match plain_cause(&reason) {
            Some(plain) => html!("<p>{}続きから進めるか、中止してください。</p>{}", plain, raw_output("raw-reason", &reason)),
            None => html!("<p>{}</p>", reason),
        };
        notice(Tone::Warn, &format!("{title}が途中で止まっています（{}）", c.state.label()), body)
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
    let mut facts = vec![("対象".to_string(), html!("{}", c.target.name()))];
    let mut warnings = vec![];
    // 端末に出る依頼の文と同じ内容を、項目に分ける。
    for line in waiting.operation.display.lines().skip(1) {
        if let Some((disk, content)) = line.strip_prefix("初期化する HDD（").and_then(|l| l.split_once("）。中身：")) {
            facts.push(("初期化する HDD".into(), identity(disk)));
            facts.push(("中身".into(), html!("{}", content)));
        } else if let Some(disk) = line.strip_prefix("外す HDD（").and_then(|l| l.strip_suffix('）')) {
            facts.push(("外す HDD".into(), identity(disk)));
        } else if line.ends_with("になります。") {
            facts.push(("番号の付け替え".into(), html!("{}", line)));
        } else {
            warnings.push(line)
        }
    }
    if let Some((needed, free)) = c.moving.filter(|_| !again) {
        facts.push(("移す量".into(), html!("{}", DiskCapacity::from_bytes(needed).to_string())));
        facts.push(("ほかのデータ用の空き".into(), html!("{}", DiskCapacity::from_bytes(free).to_string())));
    }
    let mut cautions = vec![];
    if c.kind == ChangeKind::RemoveData {
        cautions.push("移している間、/srv/pool は読み取り専用です。ファイルを開くことはできます。追加・変更・削除はできません。");
    }
    cautions.extend(warnings);
    let target = html!(
        r#"{}<dl class="facts target">{}</dl>{}"#,
        if again {
            let reason = c.reason.clone().unwrap_or_default();
            let body = match plain_cause(&reason) {
                Some(plain) => html!("<p>{}</p>{}", plain, raw_output("raw-reason", &reason)),
                None => html!("<p>{}</p>", reason),
            };
            notice(Tone::Warn, "状況が変わったので、止めています", body)
        } else {
            Html::none()
        },
        Html::join(facts.iter().map(|(name, value)| html!("<div><dt>{}</dt><dd>{}</dd></div>", name, value))),
        if cautions.is_empty() {
            Html::none()
        } else {
            notice(Tone::Warn, "始める前に確認してください", html!("<ul>{}</ul>", Html::join(cautions.iter().map(|w| html!("<li>{}</li>", *w)))))
        }
    );
    // 件数の上限を超えた変更の確認し直しでは、通すファイルの一覧を示す。
    let skipped = Runner::new(desk.env.clone()).skipped_changes().filter(|s| Some(s.token()) == c.listed);
    let listed = match skipped {
        Some(s) => html!(
            "{}{}",
            preview("layout-removed", "削除", &s.changes.paths(FileChange::Removed)),
            preview("layout-updated", "書き換え", &s.changes.paths(FileChange::Updated))
        ),
        None => Html::none(),
    };
    let target = html!("{}{}", target, listed);
    let mut extra = vec![hidden("id", &c.id)];
    if let Some(disk) = &c.new_disk
        && !again
    {
        if !disk.is_blank() {
            extra.push(html!(r#"<label class="pick"><input type="checkbox" name="disposed" value="yes" required><span>この HDD の中身は、退避済みか不要です。</span></label>"#));
        }
        if disk.has_serial() {
            extra.push(html!(r#"<label class="field"><span>この HDD のシリアル（HDD のラベルを見て入力）</span><input name="serial" autocomplete="off" autocapitalize="characters" spellcheck="false" required><small>違う HDD を消さないための確認です。画面の表示を書き写さず、HDD 本体のラベルを見て入力してください。</small></label>"#));
        }
    }
    let effect = match c.kind {
        _ if c.asked => "元の構成で、件数の上限を超えた変更を 1 回だけ sync して、中止を終えます。",
        _ if again => "止めたところから、続けます。",
        ChangeKind::AddData => "選んだ HDD を初期化して、データ用に加えます。/srv/pool の容量が増えます。",
        ChangeKind::RemoveData => "この HDD のファイルを、ほかのデータ用に移してから、構成から外します。",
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
    // 依頼の取り消しは、変更の状態にも残す。中止中の確認（asked）は、確認の依頼だけを取り消す。
    let beside = if c.asked {
        Html::none()
    } else if again {
        aside("/layout/abort", "中止して、元に戻す")
    } else {
        aside("/layout/cancel", CANCEL)
    };
    let heading = if erases { format!("この HDD は初期化されます：{title}") } else { title.to_string() };
    let panel = Panel { action: "/layout/confirm", button: label, effect, extra: Html::join(extra), about: Some((heading, target)), cancel: if c.asked { CANCEL } else { "" } };
    panel.show_beside(desk, &c.confirmation_id, !erases, beside)
}

/// HDD の情報を、項目ごとの行にする。取り違えを防ぐため、シリアルは目立たせる。
fn identity(text: &str) -> Html {
    let rows = DiskIdentity::description_fields(text).map(|(name, value)| {
        let class = if name == "シリアル" { "serial" } else { "" };
        html!(r#"<li class="{}"><span>{}</span> <b>{}</b></li>"#, class, name, value)
    });
    html!(r#"<ul class="identity">{}</ul>"#, Html::join(rows))
}
