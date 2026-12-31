//! HDD の交換の画面。いまの段階の操作だけを示す。

use super::restore;
use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::presentation::panel::{CANCEL, Panel};
use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::html::{Html, Press, Tone, badge, button, details, hidden, notice, section, submit, form, working};
use crate::foundation::presentation::screen::{Action, Advice, Desk, Topic};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_survey::{DiskSurvey, SurveyedDisk};
use crate::inventory::presentation::survey;
use crate::journal::presentation::history::last_sync;
use crate::protection::application::health::Health;
use crate::provisioning::application::initialize::Initialize;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::presentation::initialization::{self, slot_of};
use crate::recovery::application::replacement::Replacement;
use crate::recovery::application::restore::Restore;
use crate::recovery::application::tolerance;
use crate::recovery::domain::disk_replacement::{DiskReplacement, ReplacementState};
use crate::recovery::domain::recovery_run::RecoveryState;

pub const ACTIONS: &[Action] = &[
    Action { path: "/replace/begin", page: "/replace", done: "交換を始めました。sync と、/srv/pool への書き込みを止めました。", run: |d, f| replacement(d).begin(slot_of(f)?) },
    Action { path: "/replace/abort-giveup", page: "/replace", done: "受け付けました。まだ何も変えていません。確認コードを入力すると、復元をあきらめて交換を始めます。", run: |d, f| replacement(d).request_abort_give_up(slot_of(f)?) },
    Action { path: "/replace/abort-giveup/confirm", page: "/replace", done: "確認できました。復元をあきらめて、交換を始めました。", run: |d, f| replacement(d).confirm_abort_give_up(f.get("code")) },
    Action { path: "/replace/withdraw", page: "/replace", done: "交換を取りやめました。", run: |d, _| replacement(d).withdraw() },
    Action { path: "/replace/choose", page: "/replace", done: "交換用の HDD を選びました。まだ何も消していません。", run: choose },
    Action { path: "/replace/initialize", page: "/replace", done: "確認できました。初期化を始めました。", run: initialize },
    Action { path: "/replace/restore", page: "/replace", done: "復元を受け付けました。まだ何も書き込んでいません。", run: request_restore },
    Action { path: "/replace/again", page: "/replace", done: "交換用の HDD を、もう一度選べるようにしました。", run: |d, _| replacement(d).replace_again() },
    Action { path: "/replace/give-up", page: "/replace", done: "受け付けました。確認コードを入力すると、復元をあきらめます。", run: give_up },
    Action { path: "/replace/returned", page: "/replace", done: "確認しました。/srv/pool の書き込みを再開しました。ほかに止めている理由があれば、「状態」に出ます。", run: returned },
];

fn replacement(desk: &Desk) -> Replacement {
    Replacement::new(desk.env.clone())
}

fn choose(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    replacement(desk).choose(form.get("disk"))
}

fn initialize(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let r = replacement(desk);
    Initialize::new(desk.env.clone()).confirm(form.get("id"), form.get("code"), form.get("serial"))?;
    desk.jobs.start("交換用の HDD の初期化", desk.env.now(), move || r.run_initialization())
}

fn request_restore(desk: &Desk, _: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    replacement(desk).request_restore()
}

fn give_up(desk: &Desk, _: &Form) -> Outcome<()> {
    replacement(desk).give_up()?;
    Restore::new(desk.env.clone()).request_accept()
}

fn returned(desk: &Desk, form: &Form) -> Outcome<()> {
    replacement(desk).confirm_returned(form.get("observation"))
}

fn open(desk: &Desk) -> Outcome<Option<DiskReplacement>> {
    Ok(replacement(desk).current()?.filter(DiskReplacement::is_open))
}

/// 交換の対象のほかに欠けていて、復元を始められない HDD。パリティの台数で復元できる欠けは数えない。
fn others_missing(desk: &Desk, slot: DiskSlot) -> Outcome<Vec<DiskSlot>> {
    Ok(tolerance::exceeded(&desk.env, slot)?.unwrap_or_default())
}

pub fn advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    let Some(r) = open(desk)? else { return Ok(vec![]) };
    let next = match r.state {
        ReplacementState::Detected | ReplacementState::Holding if !r.can_unplug => "sync か scrub が終わるのを待っています。",
        ReplacementState::Detected | ReplacementState::Holding => "交換用の HDD を接続して、選んでください。",
        ReplacementState::Initializing => "交換用の HDD の初期化を進めてください。",
        ReplacementState::Initialized => "初期化が済みました。次は、復元です。",
        _ => match Restore::new(desk.env.clone()).current()?.map(|x| x.state) {
            Some(RecoveryState::Requested | RecoveryState::Reconfirmed) => "確認コードを入力すると、復元を始めます。",
            Some(RecoveryState::Interrupted) => "復元が途中で止まりました。もう一度復元してください。",
            Some(RecoveryState::Incomplete) => {
                let title = format!("{} の交換で、復元できないファイルが残っています", r.slot);
                let text = "一覧を確認し、もう一度復元するか、受け入れるかを選んでください。";
                return Ok(vec![Advice::new(Topic::Unrecoverable, title, text).link("/replace", "一覧を見る")]);
            }
            _ => "復元が終わるまでお待ちください。",
        },
    };
    let data = "交換が終わるまで、/srv/pool は読み取り専用で、sync は止まっています。";
    Ok(vec![Advice::new(Topic::Recovery, format!("{} の交換の途中です", r.slot), next).data(data).link("/replace", "交換の続きへ")])
}

pub fn page(desk: &Desk) -> Outcome<Html> {
    match open(desk)? {
        Some(r) => html_open(desk, &r),
        None => html_start(desk),
    }
}

/// 欠けていた HDD が戻ったことの確認。
fn returned_panel(desk: &Desk) -> Outcome<Html> {
    let pool = Pool::new(desk.env.clone());
    let reasons = pool.reasons()?;
    let back: Vec<String> =
        pool.states()?.iter().filter(|(s, st)| st.is_ready() && reasons.is_missing(*s)).map(|(s, _)| s.name()).collect();
    if back.is_empty() {
        return Ok(Html::none());
    }
    let seen = Health::new(desk.env.clone()).last().map(|o| o.id).unwrap_or_default();
    Ok(section(
        &format!("{} が戻りました", back.join("、")),
        html!(
            "<p>また外れないように、ケーブルと電源を確かめてください。確認すると、/srv/pool に書き込めるようになります。外れたときの USB の切断も、確認したことにします。</p>{}",
            button("/replace/returned", Press::Main, "戻ったことを確認した。書き込みを再開する", &[("observation", &seen)])
        ),
    ))
}

fn html_start(desk: &Desk) -> Outcome<Html> {
    let r = replacement(desk);
    let ended = match r.current()? {
        Some(last) if last.state == ReplacementState::Completed => notice(
            Tone::Good,
            &format!("{} の交換が終わりました", last.slot),
            html!("<p>外した HDD：{}</p><p>中身が復元できていることを /srv/pool で確かめるまで、外した HDD は処分しないでください。</p>", last.old.describe()),
        ),
        _ => Html::none(),
    };
    let register = Inventory::new(desk.env.clone()).register()?.unwrap_or_default();
    let reasons = Pool::new(desk.env.clone()).reasons()?;
    let eligible = r.eligible()?;
    let missing = eligible.iter().any(|s| reasons.is_missing(*s));
    let rows = Html::join(eligible.into_iter().map(|slot| {
        let sign = Health::new(desk.env.clone()).has_sign(slot).unwrap_or_default();
        let why = if sign && !reasons.is_missing(slot) { badge(Tone::Warn, "故障の兆候があります") } else { badge(Tone::Bad, "欠けています") };
        let name = register.disks.get(&slot).map(|d| d.identity.describe()).unwrap_or_default();
        // 中止中で台数が足りないときは、復元をあきらめる道だけを出す。
        let start = if r.can_abort_give_up(slot).unwrap_or_default() {
            button("/replace/abort-giveup", Press::Danger, &format!("{slot} の復元をあきらめて交換する"), &[("slot", &slot.name())])
        } else {
            button("/replace/begin", Press::Main, "この HDD の交換を始める", &[("slot", &slot.name())])
        };
        html!(
            r#"<li><div><strong>{}</strong><span>{}</span>{}</div><div class="side">{}</div></li>"#,
            &slot.name(), name, why, start
        )
    }));
    let body = if rows.is_empty() {
        html!(r#"<p class="empty">交換が必要な HDD はありません。欠けているか、故障の兆候がある HDD だけを交換できます。</p>"#)
    } else {
        let cable = if missing {
            let hope = match last_sync(desk)? {
                Some(at) => format!("交換すると、中身は最後の sync（{at}）の時点に復元できる見込みです。"),
                None => "sync がまだ成功していないので、交換しても中身は復元できません。".into(),
            };
            notice(Tone::Info, "ケーブルや電源が原因なら、交換は要りません", html!("<p>先に、接続と電源を確認してください。つなぎ直すと、5 分ごとの点検で見つけて、この画面が変わります。</p><p>{}</p>", hope))
        } else {
            Html::none()
        };
        let wait = if missing { "" } else { "HDD は、画面に「外して」と出てから外してください。" };
        html!(
            r#"{}<p>始めると、sync と /srv/pool への書き込みを止めます。まだ何も消しません。{}</p><ul class="rows">{}</ul>"#,
            cable, wait, rows
        )
    };
    let give_up = match r.abort_give_up_waiting()? {
        Some(slot) => abort_give_up_panel(desk, slot)?,
        None => Html::none(),
    };
    Ok(html!("{}{}{}{}{}", give_up, ended, returned_panel(desk)?, section("HDD を交換する", body), flow()))
}

/// 中止中の変更で、復元をあきらめて交換を始めるための確認。
fn abort_give_up_panel(desk: &Desk, slot: DiskSlot) -> Outcome<Html> {
    let Some(waiting) = Confirmation::new(desk.env.clone()).waiting()? else { return Ok(Html::none()) };
    let target = html!("<p>{} のファイルは復元できません。交換した HDD は、空の状態で加わります。元に戻せません。</p>", slot.name());
    let panel = Panel {
        action: "/replace/abort-giveup/confirm",
        button: "復元をあきらめて交換を始める",
        effect: "この HDD のファイルをあきらめて、交換を始めます。初期化の後に、復元できないファイルの一覧を確認して受け入れます。",
        extra: Html::none(),
        about: Some((format!("{slot} の復元をあきらめる"), target)),
        cancel: CANCEL,
    };
    Ok(panel.show(desk, &waiting.id)?.map(|p| section("確認", p)).unwrap_or_default())
}

/// 交換の流れ。始める前に、必要なものが分かるようにする。
fn flow() -> Html {
    details(
        "replace-flow",
        "交換の流れと、用意するもの",
        html!("<ol><li>交換を始めると、sync と書き込みが止まります。</li><li>故障した HDD を外し、新しい HDD を接続します。必要な容量は、始めると表示します。</li><li>新しい HDD を初期化します（確認コードが必要です）。</li><li>残りの HDD から計算して、中身を復元します（確認コードが必要です）。1 TB あたり数時間かかることがあります。</li><li>すべてのファイルを確かめ終わると、書き込みと sync が元に戻ります。</li></ol>"),
    )
}

fn html_open(desk: &Desk, r: &DiskReplacement) -> Outcome<Html> {
    let reached = match r.state {
        ReplacementState::Detected | ReplacementState::Holding if !r.can_unplug => 0,
        ReplacementState::Detected | ReplacementState::Holding => 1,
        ReplacementState::Initializing => 2,
        _ => 3,
    };
    let names = ["sync 停止", "HDD を選ぶ", "初期化する", "復元する"];
    let track = Html::join(names.iter().enumerate().map(|(i, name)| {
        let (class, current) = match i.cmp(&reached) {
            std::cmp::Ordering::Less => ("past", Html::none()),
            std::cmp::Ordering::Equal => ("here", Html(r#" aria-current="step""#.into())),
            std::cmp::Ordering::Greater => ("ahead", Html::none()),
        };
        html!(r#"<li class="{}"{}>{}</li>"#, class, current, name)
    }));
    let why = if r.reason.is_empty() { Html::none() } else { notice(Tone::Info, "前の操作の結果", html!(r#"<p class="lines">{}</p>"#, r.reason)) };
    let others = others_missing(desk, r.slot)?;
    let body = match r.state {
        ReplacementState::Detected | ReplacementState::Holding if !r.can_unplug => {
            html!("{}<p>まだ HDD を外さないでください。</p>", working("いま動いている sync か scrub が終わるのを待っています"))
        }
        ReplacementState::Detected | ReplacementState::Holding => choose_disk(desk, r)?,
        ReplacementState::Initializing => match Initialize::new(desk.env.clone()).current()?.filter(|i| i.id == r.initialization_id) {
            Some(i) => initialization::panel(desk, &i, "/replace/acknowledge", "/replace/initialize")?,
            None => Html::none(),
        },
        ReplacementState::Initialized => initialized(r, &others),
        ReplacementState::Restoring => match Restore::new(desk.env.clone()).current()?.filter(|x| x.id == r.recovery_id) {
            Some(run) => html!("{}{}", restore::panel(desk, &run, "/replace/restore")?, stuck(&run.state, &others)),
            None => Html::none(),
        },
        ReplacementState::Completed | ReplacementState::Withdrawn => Html::none(),
    };
    let leave = if r.registered {
        Html::none()
    } else {
        html!(
            r#"<div class="leave"><p>交換用の HDD を初期化する前なら、交換そのものをやめられます。</p>{}</div>"#,
            button("/replace/withdraw", Press::Quiet, &format!("{} の交換をすべて取りやめる", r.slot), &[])
        )
    };
    Ok(html!(
        r#"{}<section><h2>{} の交換</h2><p>外す HDD：{}</p><ol class="track">{}</ol>{}{}{}</section>"#,
        returned_panel(desk)?, r.slot.name(), r.old.describe(), track, why, body, leave
    ))
}

fn choose_disk(desk: &Desk, r: &DiskReplacement) -> Outcome<Html> {
    let range = replacement(desk).capacity(r)?;
    let sign = if r.by_sign {
        html!("<p>外した HDD がまだ読めるなら、復元できないファイルが出たときに、そこからコピーできます。交換が終わるまで、消さずに保管してください。</p>")
    } else {
        Html::none()
    };
    let found = Inventory::new(desk.env.clone()).last_survey();
    let look = if found.is_some() { survey::survey_button("/survey/replace", Press::Plain, true) } else { survey::survey_button("/survey/replace", Press::Main, false) };
    let replacing = replacement(desk);
    let refusal = |found: &DiskSurvey, d: &SurveyedDisk| {
        if replacing.has_removed(r, found, d).unwrap_or(true) {
            Some("この交換で外す HDD です。".to_string())
        } else {
            found.refusal(d).or_else(|| range.check(d.identity.capacity).err().map(|p| p.cause))
        }
    };
    let ready = found.as_ref().is_some_and(|f| f.disks.iter().any(|d| refusal(f, d).is_none()));
    let list = match &found {
        None => Html::none(),
        Some(found) => survey::list(found, |d: &SurveyedDisk| match refusal(found, d) {
            Some(why) => html!(r#"<p class="why">{}</p>"#, why),
            None => form("/replace/choose", html!("{}{}", hidden("disk", &d.identity.key()), submit(Press::Main, "この HDD を使う"))),
        }),
    };
    let guide = if ready {
        notice(Tone::Info, "交換用の HDD を選んでください", html!("<p>選んでも、まだ何も消しません。{} を外していなければ、外してください（シリアル {}）。</p>", r.slot.name(), r.old.serial))
    } else {
        notice(Tone::Good, &format!("{} を外して、交換用の HDD を接続してください", r.slot), html!("<p>接続したら、下のボタンで調べます。外す HDD のシリアルは {} です。</p>", r.old.serial))
    };
    let clash = details(
        "one-disk",
        "シリアルが同じか読めない HDD を使うとき",
        html!("<ol><li>Pi から、ほかの HDD をすべて外し、交換用の HDD だけを接続します。</li><li>「HDD を調べ直す」を押し、その HDD を選んで、初期化します。</li><li>初期化が終わったら、ほかの HDD を元の端子に接続し直します。</li><li>この画面で、HDD が戻ったことを確認してから、復元に進みます。</li></ol>"),
    );
    Ok(html!(
        r#"{}<p>必要な容量：<strong>{}</strong></p>{}{}<div class="row">{}</div>{}"#,
        guide,
        range.describe(),
        sign,
        list,
        look,
        clash
    ))
}

fn names(slots: &[DiskSlot]) -> String {
    slots.iter().map(|s| s.name()).collect::<Vec<_>>().join("、")
}

fn initialized(r: &DiskReplacement, others: &[DiskSlot]) -> Html {
    if !others.is_empty() {
        return other_missing(others);
    }
    let text = if r.slot.is_parity() { "データ用の HDD を読んで、パリティを作り直します。" } else { "残りの HDD とパリティから、中身を計算して書き戻します。" };
    html!(
        r#"<p>交換用の HDD の準備ができました。{}</p><div class="row">{}{}</div>"#,
        text,
        button("/replace/restore", Press::Main, "復元を依頼する", &[]),
        again()
    )
}

fn again() -> Html {
    button("/replace/again", Press::Plain, "この HDD も故障したので、別の HDD に替える", &[])
}

fn other_missing(others: &[DiskSlot]) -> Html {
    html!(
        r#"{}<div class="row">{}{}</div>"#,
        notice(
            Tone::Bad,
            &format!("{} も欠けているので、復元を始められません", names(others)),
            html!("<p>まず、接続と電源を確認してください。戻れば、続けられます。どうしても戻らないときだけ、あきらめて、その HDD の交換に進めます。あきらめると、欠けている HDD のファイルはすべて失われます。</p>")
        ),
        again(),
        button("/replace/give-up", Press::Danger, "復元をあきらめて、受け入れる", &[]),
    )
}

/// 復元が途中で止まったときの、ほかの進め方。
fn stuck(state: &RecoveryState, others: &[DiskSlot]) -> Html {
    match state {
        RecoveryState::Interrupted | RecoveryState::Incomplete if !others.is_empty() => other_missing(others),
        RecoveryState::Interrupted | RecoveryState::Incomplete => html!(r#"<div class="row">{}</div>"#, again()),
        _ => Html::none(),
    }
}
