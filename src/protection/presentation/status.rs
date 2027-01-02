//! 停止の理由・sync と scrub の終わり方・試験の段階から、次にすることを決める（REQ-0013-05）。

use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::html::{Html, Press, Tone, badge, button, commands, date, files, link, notice};
use crate::foundation::presentation::screen::{Action, Advice, Desk, Topic};
use crate::html;
use crate::inventory::application::inventory::Inventory;
use crate::journal::application::journal::Journal;
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome, OperationRecord};
use crate::journal::presentation::history::{last_sync, tone};
use crate::protection::application::health::{Caution, Health};
use crate::protection::application::hold::Hold;
use crate::protection::application::parity_state;
use crate::protection::application::runner::{OWNER, Runner};
use crate::protection::application::trial::Trial;
use crate::protection::domain::change_set::ChangeKind;
use crate::protection::domain::protection_setup::SetupState;
use crate::protection::domain::shared::DiskSlot;
use crate::protection::domain::sync_hold::HoldReason;
use crate::provisioning::application::build::Build;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::shared::DiskCapacity;

pub const ACTIONS: &[Action] = &[Action {
    path: "/signs/acknowledge",
    page: "/replace",
    done: "兆候を確認しました。同じ値のままなら sync を続け、悪くなったらまた止めて知らせます。",
    run: |d, f| Health::new(d.env.clone()).acknowledge(f.get("observation")),
}];

fn is_built(desk: &Desk) -> Outcome<bool> {
    Ok(Build::new(desk.env.clone()).current()?.is_some_and(|b| b.is_configured()))
}

/// 動作の試験の分を除いた、いちばん新しい記録。
fn latest(records: &[OperationRecord], kind: OperationKind) -> Option<&OperationRecord> {
    records.iter().rev().find(|r| r.kind == kind && r.target.is_empty())
}

/// 破損が見つかったままの scrub。その後の scrub が成功するまで、見送りや停止があっても残す。
fn damage(records: &[OperationRecord]) -> Option<&OperationRecord> {
    let mut scrubs = records.iter().rev().filter(|r| r.kind == OperationKind::Scrub);
    let judged = scrubs.find(|r| r.outcome == OperationOutcome::Succeeded || (r.outcome == OperationOutcome::Failed && !r.files.is_empty()))?;
    (judged.outcome == OperationOutcome::Failed).then_some(judged)
}

pub fn advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    if !is_built(desk)? {
        return Ok(vec![]);
    }
    let mut all = vec![];
    // 確認した兆候の記録を読めなければ、兆候が無いとは言えない。
    Health::new(desk.env.clone()).cautions()?;
    let synced = last_sync(desk)?;
    let kept = match &synced {
        Some(at) => format!("パリティは、最後の sync（{at}）の時点のまま残しています。"),
        None => "sync がまだ成功していないので、故障した HDD は復元できません。".to_string(),
    };
    for r in Hold::new(desk.env.clone()).load()?.reasons {
        if let HoldReason::DiskSign { slot, signs, .. } = r {
            let signs: Vec<String> = signs.iter().map(|s| s.describe()).collect();
            all.push(
                Advice::new(
                    Topic::DiskSign,
                    format!("{slot} に故障の兆候があり、sync を止めています：{}", signs.join("、")),
                    "兆候を確認し、HDD を交換するか、このまま続けるかを選んでください。",
                )
                .data(format!("{slot} は動いていますが、故障が近いおそれがあります。{kept}"))
                .held()
                .link("/replace", "兆候を確認する"),
            );
        }
    }
    if parity_state::is_unfinished(&desk.env) {
        all.push(
            Advice::new(
                Topic::Protection,
                "パリティの再作成が済んでいません",
                "復元か交換が残っていれば、先に終わらせてください。その後の sync で、パリティを作り直します。",
            )
            .data("ファイルは失われていませんが、いま HDD が故障すると復元できません。"),
        );
    }
    let history = Journal::new(desk.env.clone()).history()?;
    let skipped = Runner::new(desk.env.clone()).skipped_changes();
    if let Some(r) = latest(&history.records, OperationKind::Sync) {
        match r.outcome {
            OperationOutcome::Skipped if skipped.is_some() => all.push(
                Advice::new(
                    Topic::Protection,
                    format!("sync を見送りました：{}", r.reason),
                    "変わったファイルの一覧を見て、消したファイルを復元するか、この変更を 1 回だけ通すかを選んでください。",
                )
                .data(format!("{kept}間違って消したファイルは、いまなら復元できる見込みです。"))
                .held()
                .link("/restore", "一覧を見て選ぶ"),
            ),
            OperationOutcome::Skipped | OperationOutcome::Failed => all.push(run_advice("sync", r)),
            _ => {}
        }
    }
    if let Some(r) = damage(&history.records) {
        all.push(Advice::new(Topic::Protection, format!("scrub で、{}", r.reason), r.next.clone()));
    } else if let Some(r) = latest(&history.records, OperationKind::Scrub).filter(|r| matches!(r.outcome, OperationOutcome::Skipped | OperationOutcome::Failed)) {
        all.push(run_advice("scrub", r));
    }
    let trial = Trial::new(desk.env.clone()).current()?;
    let (title, next, label) = match trial.state {
        SetupState::Enabled => return Ok(all),
        SetupState::Testing => ("まだ守られていません（動作の試験の途中です）", "試験を最後まで進めてください。", "試験の続きへ"),
        SetupState::AwaitingReboot => ("まだ守られていません（動作の試験の途中です）", "Pi を再起動すると、残りの試験に進みます。", "再起動へ"),
        SetupState::Untested if !trial.failure.is_empty() => ("まだ守られていません（動作の試験が不合格でした）", "理由を確認し、もう一度試験してください。合格するまで、毎晩の sync は動きません。", "結果を見る"),
        SetupState::Untested => ("まだ守られていません（動作の試験がまだです）", "動作の試験をしてください。合格すると、毎晩の sync が動き始めます。大事なファイルは、その後で入れてください。", "動作の試験へ"),
    };
    all.push(Advice::new(Topic::Trial, title, next).link("/build", label));
    Ok(all)
}

fn run_advice(name: &str, r: &OperationRecord) -> Advice {
    let next = if r.next.is_empty() { "原因を取り除くと、次の回に自動でやり直します。" } else { &r.next };
    Advice::new(Topic::Protection, format!("{name} が{}で終わりました：{}", r.outcome.label(), r.reason), next).link("/history", "履歴を見る")
}

/// いま動いている sync か scrub。
pub fn running(desk: &Desk) -> Option<String> {
    let run = Journal::new(desk.env.clone()).open_runs(OWNER).into_iter().find(|r| r.ended.is_none() && matches!(r.kind, OperationKind::Sync | OperationKind::Scrub))?;
    Some(format!("{} を実行しています（{} から）", run.kind.label(), run.started_at.display()))
}

/// 守っている状態の要点。最後の sync と scrub、次の予定。
pub fn summary(desk: &Desk) -> Outcome<Html> {
    if !is_built(desk)? {
        return Ok(Html::none());
    }
    let history = Journal::new(desk.env.clone()).history()?;
    let synced = last_sync(desk)?;
    let absent = Pool::new(desk.env.clone()).states()?.iter().any(|(_, s)| !s.is_ready());
    let held = Hold::new(desk.env.clone()).load()?.reasons;
    let stopped = if absent {
        Some("停止中（HDD がそろうまで）")
    } else if held.iter().any(|r| matches!(r, HoldReason::Changing { .. })) {
        Some("停止中（構成の変更が終わるまで）")
    } else if held.iter().any(|r| !matches!(r, HoldReason::DiskSign { .. })) {
        Some("停止中（復元か交換が終わるまで）")
    } else if !held.is_empty() {
        Some("停止中（兆候を確認するまで）")
    } else {
        None
    };
    let skipped = Runner::new(desk.env.clone()).skipped_changes().is_some();
    let promise = match &synced {
        _ if parity_state::is_unfinished(&desk.env) => "パリティの再作成が済むまで、HDD の故障には備えられません。",
        _ if absent => "HDD がそろうまで、ほかの HDD の故障には備えられません。",
        Some(_) if skipped => "消したファイルを戻すか、変更を通すまで、HDD が故障したときに復元できないファイルが出ることがあります。",
        Some(_) if !held.is_empty() => "この日時までに保存し、その後変えていないファイルは、HDD が 1 台故障しても復元できる見込みです。",
        Some(_) => "この日時までに保存したファイルは、HDD が 1 台故障しても復元できます。",
        None => "sync が成功すると、HDD が 1 台故障しても復元できるようになります。",
    };
    let safe = synced.map_or(html!("まだありません"), |at| html!("<time>{}</time>", at));
    let ended = |kind| match latest(&history.records, kind) {
        Some(r) => html!("{} {}", badge(tone(r.outcome), r.outcome.label()), date(&r.at)),
        None => html!("まだ動いていません"),
    };
    let trial = Trial::new(desk.env.clone());
    let enabled = trial.current()?.state == SetupState::Enabled;
    let next = if enabled { trial.next_runs().unwrap_or_default() } else { vec![] };
    let planned = |name: &str| match next.iter().find(|(unit, _)| unit.contains(name)) {
        _ if enabled && stopped.is_some() => badge(Tone::Warn, stopped.unwrap_or_default()),
        Some((_, at)) => date(at),
        None if enabled => badge(Tone::Bad, "タイマーが動いていません"),
        None => html!("動作の試験に合格すると動きます"),
    };
    let damaged = match damage(&history.records) {
        Some(r) => files("damaged", "破損が見つかったファイル", &r.files),
        None => Html::none(),
    };
    Ok(html!(
        r#"<div class="runs"><div><h3>sync（パリティの更新）</h3><dl class="facts"><div><dt>最後に成功</dt><dd class="strong">{}</dd></div><div><dt>最後の回</dt><dd>{}</dd></div><div><dt>次の予定</dt><dd>{}</dd></div></dl><p class="note">{}</p></div>
<div><h3>scrub（データの点検）</h3><dl class="facts"><div><dt>最後の回</dt><dd>{}</dd></div><div><dt>次の予定</dt><dd>{}</dd></div></dl><p class="note">毎週およそ 8% ずつ、データが壊れていないかを調べます。</p>{}</div></div>"#,
        safe,
        ended(OperationKind::Sync),
        if skipped && stopped.is_none() { html!("{}<br><small>件数が上限を超えたままなら、また見送ります</small>", planned("sync")) } else { planned("sync") },
        promise,
        ended(OperationKind::Scrub),
        planned("scrub"),
        damaged,
    ))
}

/// 5 台の HDD を、使っている量と一緒に並べる。
pub fn shelf(desk: &Desk) -> Outcome<Html> {
    let register = Inventory::new(desk.env.clone()).register()?.unwrap_or_default();
    if register.disks.is_empty() {
        return Ok(Html::none());
    }
    let pool = Pool::new(desk.env.clone());
    let states = pool.states()?;
    let cautions = Health::new(desk.env.clone()).cautions()?;
    let (mut size_all, mut used_all) = (0, 0);
    let mut bays = vec![];
        // 最初の構築の途中なら、まだ初期化していない割り当て名も空きの枠として示す。
    let mut shown: std::collections::BTreeSet<DiskSlot> = register.slots().into_iter().collect();
    if !register.has_initial_layout() && register.removed.is_empty() {
        shown.extend(DiskSlot::INITIAL);
    }
    for slot in shown {
        let Some(d) = register.disks.get(&slot) else {
            bays.push(html!(r#"<li class="bay empty-bay"><strong>{}</strong><p>まだ初期化していません</p></li>"#, slot.name()));
            continue;
        };
        let usage = pool.usage(slot)?;
        let state = states.iter().find(|(s, _)| *s == slot).map(|(_, s)| s.clone());
        let mine: Vec<&Caution> = cautions.iter().filter(|c| c.slot == slot && !c.removed_disk).collect();
        let lost = state.as_ref().is_some_and(|s| !s.is_ready());
        let badge = match &state {
            Some(s) if !s.is_ready() => badge(Tone::Bad, "欠けています"),
            _ if mine.iter().any(|c| c.needs_check) => badge(Tone::Warn, "故障の兆候"),
            _ if !mine.is_empty() => badge(Tone::Warn, "注意"),
            _ => badge(Tone::Good, "正常"),
        };
        let known = matches!(usage, Some((size, _)) if size > 0);
        let fill = match usage {
            Some((size, used)) if size > 0 => {
                if !slot.is_parity() {
                    size_all += size;
                    used_all += used;
                }
                let percent = (used as f64 / size as f64 * 100.0).round() as u64;
                html!(
                    r#"{}<p class="fill-text"><b>{}</b> / {}<span>{}%</span></p>"#,
                    fill(percent), DiskCapacity::from_bytes(used).to_string(), DiskCapacity::from_bytes(size).to_string(), percent
                )
            }
            _ => {
                let why = if lost { state.as_ref().map(|s| s.describe().to_string()).unwrap_or_default() } else { "使用量を読めません".to_string() };
                html!(r#"{}<p class="fill-text">{}</p>"#, fill(0), why)
            }
        };
        let notes = Html::join(mine.iter().map(|c| html!("<li>{}</li>", c.text)));
        let notes = if notes.is_empty() { notes } else { html!(r#"<ul class="cautions">{}</ul>"#, notes) };
        bays.push(html!(
            r#"<li class="bay{}{}"><div class="bay-head"><strong>{}</strong><small>{}</small></div>{}{}<p class="bay-id">{}{}<br><span class="mono">{}</span></p>{}</li>"#,
            if slot.is_parity() { " parity" } else { "" },
            if lost { " lost" } else if mine.iter().any(|c| c.needs_check) { " caution" } else { "" },
            slot.name(),
            if slot.is_parity() { "パリティ用" } else { "データ用" },
            badge, fill, d.identity.model, if known { String::new() } else { format!(" {}", d.identity.capacity) }, d.identity.serial, notes
        ));
    }
    let total = if size_all > 0 {
        html!(r#"<p class="total"><b>{}</b> 使用 / {}（/srv/pool）</p>"#, DiskCapacity::from_bytes(used_all).to_string(), DiskCapacity::from_bytes(size_all).to_string())
    } else {
        Html::none()
    };
    let gone = Html::join(cautions.iter().filter(|c| c.removed_disk).map(|c| html!("<li>{}：{}</li>", c.disk, c.text)));
    let gone = if gone.is_empty() { gone } else { notice(Tone::Warn, "交換で外した HDD に、確認していない兆候が残っています", html!("<ul>{}</ul>", gone)) };
    Ok(html!(r#"{}<ul class="shelf">{}</ul>{}"#, total, Html::join(bays), gone))
}

/// 使っている量を、下から満ちる棒で示す。
fn fill(percent: u64) -> Html {
    let height = percent.min(100);
    html!(
        r#"<svg class="fill" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true"><rect class="space" width="100" height="100"/><rect class="used" y="{}" width="100" height="{}"/></svg>"#,
        100 - height, height
    )
}

/// まだ確認していない兆候と、確認する操作。
pub fn signs(desk: &Desk) -> Outcome<Html> {
    let health = Health::new(desk.env.clone());
    let unseen: Vec<Caution> = health.cautions()?.into_iter().filter(|c| c.needs_check).collect();
    let Some(seen) = health.last().filter(|_| !unseen.is_empty()) else { return Ok(Html::none()) };
    let rows = Html::join(unseen.iter().map(|c| {
        let gone = if c.removed_disk { "（交換で外した HDD）" } else { "" };
        html!("<li><strong>{}{}：{}</strong><span>{}</span><small>{}</small></li>", c.slot.name(), gone, c.text, c.meaning, c.disk)
    }));
    Ok(html!(
        r#"<section><h2>故障の兆候</h2>{}<ul class="signs">{}</ul><p>値が増え続けるときや、大事なデータがあるときは、下の「この HDD の交換を始める」で早めに交換してください。ケーブルの抜けや、一時的な電圧不足など、原因が分かっているときは、確認して続けられます。</p>{}</section>"#,
        notice(Tone::Warn, "確認するまで、sync と scrub を止めています", html!("<p>最後に調べた日時：{}</p>", date(&seen.at))),
        rows,
        button("/signs/acknowledge", Press::Plain, "兆候を確認した。このまま続ける", &[("observation", &seen.id)]),
    ))
}

/// 見送った sync の、変わったファイルの一覧。
pub fn skipped(desk: &Desk) -> Html {
    let Some(s) = Runner::new(desk.env.clone()).skipped_changes() else { return Html::none() };
    let list = |kind| s.changes.paths(kind);
    html!(
        r#"<section><h2>見送った変更</h2><p>{} の sync で見つかりました。</p>{}{}<div class="row">{}</div></section>"#,
        date(&s.at),
        files("skipped-removed", "削除", &list(ChangeKind::Removed)),
        files("skipped-updated", "書き換え", &list(ChangeKind::Updated)),
        link("/restore", Press::Main, "復元するか、1 回だけ通すかを選ぶ"),
    )
}

/// 破損を直すコマンド。
pub fn repair(desk: &Desk) -> Html {
    // 履歴を読めないことは、ほかの場所で示している。
    let history = Journal::new(desk.env.clone()).history().unwrap_or_default();
    if damage(&history.records).is_none() {
        return Html::none();
    }
    html!(
        "<section><h2>破損を直す</h2><p>Pi の端末で、次の順に実行してください。2 つ目が成功すれば、直っています。直すまでは、そのファイルを書き換えないでください。</p>{}</section>",
        commands(&["sudo snapraid -e fix".to_string(), "sudo kuramori scrub".to_string()])
    )
}
