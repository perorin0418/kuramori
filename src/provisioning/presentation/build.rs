//! 構築の画面。段階を順に示し、いまの段階だけを操作できるようにする。

use super::initialization::{self, slot_of};
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::presentation::html::{Html, Press, Tone, aside, badge, button, commands, details, form, hidden, lines, notice, submit};
use crate::foundation::presentation::screen::{Action, Desk};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::inventory::application::inventory::Inventory;
use crate::inventory::domain::disk_survey::{DiskSurvey, Mark, SurveyedDisk};
use crate::inventory::presentation::survey;
use crate::provisioning::application::build::Build;
use crate::provisioning::application::initialize::Initialize;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::application::software::Software;
use crate::provisioning::domain::disk_initialization::{DiskInitialization, Purpose, describe_found};
use crate::provisioning::domain::shared::{DiskIdentity, DiskSlot};
use crate::provisioning::domain::software_setup::{RpmSource, SoftwareStatus};
use crate::provisioning::domain::storage_build::{DEFAULT_MINFREE, StorageBuild};
use std::collections::BTreeMap;

const GB: u64 = 1_000_000_000;
/// 人に示した mergerfs の RPM を、導入の依頼に添える欄の名前。
const SHOWN: &str = "mergerfs-rpm";

pub const ACTIONS: &[Action] = &[
    Action { path: "/software/install", page: "/build", done: "ソフトを入れ始めました。", run: install },
    Action { path: "/build/assign", page: "/build", done: "割り当てを保存しました。次は、1 台ずつ初期化します。", run: assign },
    Action { path: "/register/again", page: "", done: "対応表を保存しました。", run: register_again },
    Action { path: "/build/pool", page: "/build", done: "1 つのフォルダにまとめ始めました。", run: pool },
    Action { path: "/build/drop", page: "/build", done: "登録を取り消しました。代わりの HDD を選んでください。", run: |d, f| Build::new(d.env.clone()).drop_failed(slot_of(f)?) },
];

fn install(desk: &Desk, form: &Form) -> Outcome<()> {
    let agreed = form.all("name");
    if agreed.is_empty() {
        return Err(Problem::new("入れるソフトが選ばれていません。", "入れてよいソフトにチェックを付けて、もう一度押してください。"));
    }
    let software = Software::new(desk.env.clone());
    let shown = form.get(SHOWN).to_string();
    desk.jobs.start("ソフトの導入", desk.env.now(), move || software.install(&agreed, &shown))
}

fn assign(desk: &Desk, form: &Form) -> Outcome<()> {
    let survey = Inventory::new(desk.env.clone())
        .last_survey()
        .ok_or_else(|| Problem::new("HDD の調査がまだです。", "先に、HDD を調べてください。"))?;
    let register = Inventory::new(desk.env.clone()).register()?.unwrap_or_default();
    let mut wanted: BTreeMap<DiskSlot, DiskIdentity> = BTreeMap::new();
    for slot in DiskSlot::INITIAL {
        if let Some(d) = register.disks.get(&slot) {
            wanted.insert(slot, d.identity.clone());
            continue;
        }
        let key = form.get(&slot.name());
        let disk = survey.disks.iter().find(|d| d.identity.key() == key).ok_or_else(|| {
            Problem::new(format!("{slot} の HDD が選ばれていません。"), "5 台すべてに、別々の HDD を選んでください。")
        })?;
        wanted.insert(slot, disk.identity.clone());
    }
    Build::new(desk.env.clone()).assign(&wanted)
}

fn pool(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let gigabytes: i64 = form.get("minfree").trim().parse().ok().filter(|n| (0..=1_000_000).contains(n)).ok_or_else(|| {
        Problem::new("残す空きは、0 以上の整数（GB）で入れてください。", "例：50")
    })?;
    let build = Build::new(desk.env.clone());
    build.set_options(form.get("owner").trim(), gigabytes * GB as i64)?;
    desk.jobs.start("/srv/pool の作成", desk.env.now(), move || {
        if !build.current()?.is_some_and(|b| b.has_pool()) {
            build.mount_pool()?;
        }
        build.configure()
    })
}

/// 構築の段階。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Software,
    Assign,
    Initialize,
    Pool,
    Done,
}

/// いまの段階と、残っている HDD。
pub fn stage(desk: &Desk) -> Outcome<(Stage, Vec<DiskSlot>)> {
    let build = Build::new(desk.env.clone()).current()?;
    if build.as_ref().is_some_and(StorageBuild::is_configured) {
        return Ok((Stage::Done, vec![]));
    }
    if !Software::new(desk.env.clone()).check()?.is_ready() {
        return Ok((Stage::Software, vec![]));
    }
    let register = Inventory::new(desk.env.clone()).register()?.unwrap_or_default();
    let left: Vec<DiskSlot> = DiskSlot::INITIAL.into_iter().filter(|s| !register.disks.contains_key(s)).collect();
    let assigned = build.is_some_and(|b| DiskSlot::INITIAL.iter().all(|s| b.assigned.contains_key(s)));
    Ok(match (assigned, left.is_empty()) {
        (_, true) => (Stage::Pool, left),
        (true, false) => (Stage::Initialize, left),
        (false, false) => (Stage::Assign, left),
    })
}

fn step(number: usize, title: &str, state: std::cmp::Ordering, body: Html) -> Html {
    let (class, label) = match state {
        std::cmp::Ordering::Less => ("done", badge(Tone::Good, "済み")),
        std::cmp::Ordering::Equal => ("now", badge(Tone::Info, "いまここ")),
        std::cmp::Ordering::Greater => ("later", badge(Tone::Quiet, "この後")),
    };
    html!(r#"<li class="step {}"><div class="step-head"><span class="number" aria-hidden="true">{}</span><h2>{}</h2>{}</div><div class="step-body">{}</div></li>"#, class, number, title, label, body)
}

/// 構築の 4 段階。5 段階目の動作の試験は、protection が続ける。
pub fn steps(desk: &Desk) -> Outcome<Html> {
    let (now, left) = stage(desk)?;
    let at = |s: Stage, title: &str, body: fn(&Desk, &[DiskSlot]) -> Outcome<Html>, after: &str| -> Outcome<Html> {
        let order = s.cmp(&now);
        let body = match order {
            std::cmp::Ordering::Equal => body(desk, &left)?,
            std::cmp::Ordering::Greater => html!("<p>{}</p>", after),
            std::cmp::Ordering::Less => Html::none(),
        };
        Ok(step(s as usize + 1, title, order, body))
    };
    Ok(html!(
        "{}{}{}{}",
        at(Stage::Software, "ソフトを入れる", software_step, "")?,
        at(Stage::Assign, "HDD を調べて、割り当てを決める", assign_step, "接続している 5 台を調べ、パリティ用の 1 台とデータ用の 4 台を決めます。")?,
        at(Stage::Initialize, "5 台を初期化する", initialize_step, "1 台ずつ、中身を確かめてから初期化します。")?,
        at(Stage::Pool, "1 つのフォルダにまとめる", pool_step, "データ用の 4 台を、/srv/pool という 1 つのフォルダに見せます。")?,
    ))
}

fn software_step(desk: &Desk, _: &[DiskSlot]) -> Outcome<Html> {
    let software = Software::new(desk.env.clone());
    let setup = software.check()?;
    let purpose = |name: &str| match name {
        "snapraid" => "パリティを作り、故障した HDD の中身を復元する",
        "mergerfs" => "4 台を 1 つのフォルダに見せる（2.41.0 以上）",
        "xfsprogs" => "HDD を初期化する",
        "smartmontools" => "HDD の故障の兆候を調べる",
        "gdisk" => "HDD を区切る",
        _ => "",
    };
    let mut choosable = false;
    let rows = Html::join(setup.items.iter().map(|i| {
        let version = i.version.clone().unwrap_or_default();
        let state = match i.status {
            SoftwareStatus::Installed => badge(Tone::Good, &format!("{version} が入っています")),
            SoftwareStatus::Missing => badge(Tone::Warn, "入っていません"),
            SoftwareStatus::TooOld => badge(Tone::Warn, &format!("{version} は古いので、新しくします")),
        };
        let needed = i.status != SoftwareStatus::Installed;
        let (can, about) = if needed && i.name == "mergerfs" { mergerfs_source(&software) } else { (needed, Html::none()) };
        let check = if can { html!(r#"<input type="checkbox" name="name" value="{}" checked>"#, i.name) } else { Html::none() };
        choosable |= can;
        html!(r#"<li><label class="pick">{}<span><strong>{}</strong><small>{}</small></span></label>{}{}</li>"#, check, i.name, purpose(&i.name), state, about)
    }));
    let press = if choosable { submit(Press::Main, "選んだソフトを入れる") } else { Html::none() };
    Ok(html!(
        "<p>この Pi に足りないソフトだけを入れます。チェックを外したものは入れません。</p>{}",
        form("/software/install", html!(r#"<ul class="picks">{}</ul>{}"#, rows, press))
    ))
}

/// mergerfs を選べるかと、了承の前に示す取得元。
fn mergerfs_source(software: &Software) -> (bool, Html) {
    match software.offer() {
        None => (false, html!(r#"<p class="source">{}</p>"#, "取得元を調べています。1 分たっても変わらなければ、ページを読み直してください。")),
        Some(Ok(rpm)) => {
            let from = match rpm.source {
                RpmSource::Official => "取得元：mergerfs の公式のリリース",
                RpmSource::Own => "取得元：kuramori のリリース。公式にこの Fedora 用の RPM が無いので、公式のソースを変えずに作ったものを入れます",
            };
            let link = format!("https://github.com/{}/releases", rpm.source.repository());
            (true, html!(
                r#"<p class="source">{}（<a href="{}" rel="noreferrer">{}</a>）<br><code>{}</code></p>{}"#,
                from, link, rpm.source.repository(), rpm.asset.name, hidden(SHOWN, &rpm.key())
            ))
        }
        Some(Err(p)) => (false, notice(Tone::Warn, "いまは mergerfs を入れられません", html!("<p>{}</p><p>{}</p><p>5 分ごとに、自動で調べ直します。ほかのソフトは先に入れられます。</p>", lines(&p.cause), p.next))),
    }
}

/// 調査の結果を見て、接続位置を登録し直す。
fn register_again(desk: &Desk, _: &Form) -> Outcome<()> {
    let inventory = Inventory::new(desk.env.clone());
    match inventory.last_survey() {
        Some(found) => inventory.update_ports(&found),
        None => inventory.rewrite_copies(),
    }
    .map(|_| ())
}

/// 接続位置の変化と、対応表のコピーを書けていない HDD。
pub fn registration(desk: &Desk) -> Outcome<Html> {
    let inventory = Inventory::new(desk.env.clone());
    let outdated = Build::new(desk.env.clone()).update_register_commands()?;
    if !outdated.is_empty() {
        return Ok(notice(
            Tone::Bad,
            "Pi の対応表が古くなっています",
            html!(
                "<p>microSD をバックアップに戻した後などに起こります。使っている HDD を「欠けている」と示すことがあるので、交換や初期化はしないでください。Pi の端末で次のコマンドを順に実行すると、HDD に残っている新しい対応表に戻せます。</p>{}",
                commands(&outdated)
            ),
        ));
    }
    let moved = inventory.last_survey().map(|s| inventory.moved_ports(&s)).unwrap_or_default();
    let stale = inventory.stale_copies()?;
    let again = |label| button("/register/again", Press::Plain, label, &[]);
    let moved = if moved.is_empty() {
        Html::none()
    } else {
        let rows = Html::join(moved.iter().map(|(slot, from, to)| html!("<li>{}：{} → {}</li>", slot.name(), from, to)));
        notice(
            Tone::Info,
            "HDD の接続位置が変わりました",
            html!("<ul>{}</ul><p>同じ HDD として、そのまま使えます。登録し直すと、いまの接続位置を対応表に残します。</p>{}", rows, again("登録し直す")),
        )
    };
    let stale = if stale.is_empty() {
        Html::none()
    } else {
        let names: Vec<String> = stale.iter().map(|s| s.name()).collect();
        notice(
            Tone::Warn,
            &format!("{} に、対応表のコピーを書けていません", names.join("、")),
            html!("<p>コピーは、OS を入れ直したときに、元の設定へ戻すために使います。HDD の状態を確かめてから、書き直してください。</p>{}", again("コピーを書き直す")),
        )
    };
    Ok(html!("{}{}", moved, stale))
}

/// 前の NAS の HDD があるときの手順。
pub fn old_nas(desk: &Desk, found: &DiskSurvey) -> Html {
    if !found.disks.iter().any(|d| d.mark == Some(Mark::OldNas)) {
        return Html::none();
    }
    let steps = Build::new(desk.env.clone()).readopt_commands(found);
    if steps.is_empty() {
        return notice(
            Tone::Warn,
            "この NAS で使っていた HDD が見つかりました",
            html!("<p>対応表のコピーを読み取れる HDD がありません。データ用の 4 台をすべて接続して、調べ直してください。この HDD は、初期化の対象にしません。</p>"),
        );
    }
    notice(
        Tone::Warn,
        "この NAS で使っていた HDD が見つかりました",
        html!(
            "<p>OS を入れ直した場合は、初期化しないでください。Pi の端末で次のコマンドを順に実行すると、中のファイルを残したまま、元の設定に戻せます。</p>{}<p>前と同じ名前・同じユーザー ID のユーザーを、先に作っておいてください。</p>",
            commands(&steps)
        ),
    )
}

fn assign_step(desk: &Desk, _: &[DiskSlot]) -> Outcome<Html> {
    let inventory = Inventory::new(desk.env.clone());
    let Some(found) = inventory.last_survey() else {
        return Ok(html!("<p>USB で接続した 5 台の HDD を調べます。中を見るだけで、書き込みません。</p>{}", survey::survey_button("/survey/build", Press::Main, false)));
    };
    let register = inventory.register()?.unwrap_or_default();
    let assigned = Build::new(desk.env.clone()).current()?.map(|b| b.assigned).unwrap_or_default();
    let (proposal, why) = match found.propose() {
        Ok(p) => (p.0, None),
        Err(why) => (BTreeMap::new(), Some(why)),
    };
    let choose = |slot: DiskSlot| {
        let label = if slot.is_parity() { "パリティ用（一番大きい HDD）" } else { "データ用" };
        if let Some(d) = register.disks.get(&slot) {
            return html!(r#"<div class="field"><span>{}：{}</span><p>{} {}</p></div>"#, slot.name(), label, d.identity.describe(), badge(Tone::Good, "初期化済み"));
        }
        let picked = assigned.get(&slot).filter(|i| found.find(i).is_some()).or(proposal.get(&slot)).map(|i| i.key());
        let options = Html::join(found.disks.iter().filter(|d| !matches!(d.mark, Some(Mark::InUse(_) | Mark::LooksLike(_) | Mark::OldNas))).map(|d| {
            let on = if picked.as_deref() == Some(d.identity.key().as_str()) { Html(" selected".into()) } else { Html::none() };
            let id = &d.identity;
            let (data, alert) = if d.is_blank() { ("", "no") } else { ("データあり　", "yes") };
            let note = format!("シリアル {}・接続位置 {}・中身：{}", if d.has_serial() { &id.serial } else { "読めない" }, id.port, describe_found(d));
            html!(
                r#"<option value="{}" data-note="{}" data-alert="{}"{}>{}　{}{}（{}）</option>"#,
                id.key(), note, alert, on, id.capacity.to_string(), data, id.model, id.port
            )
        }));
        html!(r#"<label class="field"><span>{}：{}</span><select name="{}" required><option value="">選んでください</option>{}</select><small class="picked" hidden></small></label>"#, slot.name(), label, slot.name(), options)
    };
    let form = form(
        "/build/assign",
        html!(
            r#"<div class="fields two">{}</div><div class="row">{}{}</div>"#,
            Html::join([DiskSlot::PARITY1, DiskSlot::D1, DiskSlot::D2, DiskSlot::D3, DiskSlot::D4].into_iter().map(choose)),
            submit(Press::Main, "この割り当てにする"),
            aside("/survey/build", "HDD を調べ直す")
        ),
    );
    let plan = match why {
        Some(w) if register.disks.is_empty() => html!(
            r#"{}<div class="row">{}</div>"#,
            notice(Tone::Warn, "割り当て案を作れません", html!("<p>{}</p>", w)),
            survey::survey_button("/survey/build", Press::Main, true)
        ),
        _ => html!(
            "<h3>割り当て</h3><p>一番大きい 1 台を parity1（パリティ用）、残りを d1〜d4（データ用）にする案です。パリティは、1 台が故障したときに中身を計算し直すためのデータです。変えることもできます。まだ何も消しません。</p>{}",
            form
        ),
    };
    let none = |_: &SurveyedDisk| Html::none();
    Ok(html!("{}{}{}", old_nas(desk, &found), survey::list(&found, none), plan))
}

fn initialize_step(desk: &Desk, left: &[DiskSlot]) -> Outcome<Html> {
    let inventory = Inventory::new(desk.env.clone());
    let latest = Initialize::new(desk.env.clone()).current()?.filter(|i| i.purpose == Purpose::Build);
    let open = latest.as_ref().filter(|i| i.is_open());
    let register = inventory.register()?.unwrap_or_default();
    let found = inventory.last_survey();
    let assigned = Build::new(desk.env.clone()).current()?.map(|b| b.assigned).unwrap_or_default();
    let states: BTreeMap<_, _> = Pool::new(desk.env.clone()).states()?.into_iter().collect();
    let row = |slot: DiskSlot| {
        let name = match assigned.get(&slot) {
            Some(i) if open.is_some() => format!("{}・{}", i.model, i.capacity),
            Some(i) => i.describe(),
            None => String::new(),
        };
        let side = if register.disks.contains_key(&slot) {
            let ready = states.get(&slot).is_some_and(|s| s.is_ready());
            if ready {
                badge(Tone::Good, "初期化済み")
            } else {
                html!("{}{}", badge(Tone::Bad, "接続が切れています"), button("/build/drop", Press::Plain, "この HDD は故障した", &[("slot", &slot.name())]))
            }
        } else if open.is_some_and(|i| i.slot == slot) {
            badge(Tone::Info, "確認中")
        } else if open.is_some() {
            badge(Tone::Quiet, "この後")
        } else {
            request_side(slot, assigned.get(&slot), found.as_ref(), left.first() == Some(&slot))
        };
        html!(r#"<li><div><strong>{}</strong><span>{}</span></div><div class="side">{}</div></li>"#, slot.name(), name, side)
    };
    // 確認の欄は、対象の HDD のすぐ下に開く。
    let panel = match open {
        Some(i) => html!(r#"<li class="opened">{}</li>"#, initialization::panel(desk, i, "/initialize/acknowledge", "/initialize/confirm")?),
        None => Html::none(),
    };
    let list = html!(
        r#"<ul class="rows">{}</ul>"#,
        Html::join(DiskSlot::INITIAL.into_iter().map(|s| if open.is_some_and(|i| i.slot == s) { html!("{}{}", row(s), panel) } else { row(s) }))
    );
    let below = match &latest {
        Some(i) if i.is_open() => Html::none(),
        Some(i) => initialization::failure(i),
        None => Html::none(),
    };
    let again = if open.is_some() {
        Html::none()
    } else {
        details(
            "build-survey",
            "接続している HDD を見る・調べ直す",
            html!("{}{}", found.as_ref().map(|f| survey::list(f, |d| other_slot(d, f, left))).unwrap_or_default(), survey::survey_button("/survey/build", Press::Plain, true)),
        )
    };
    Ok(html!("<p>初期化すると、HDD の中身はすべて消えます。1 台ごとに、中身・シリアル・確認コードで確かめます。</p>{}{}{}", list, below, again))
}

fn request_side(slot: DiskSlot, identity: Option<&DiskIdentity>, found: Option<&DiskSurvey>, first: bool) -> Html {
    let press = if first { Press::Main } else { Press::Plain };
    let ask = |d: &SurveyedDisk| button("/initialize/request", press, "初期化に進む", &[("slot", &slot.name()), ("disk", &d.identity.key())]);
    match (identity, found) {
        (Some(i), Some(f)) => match f.find(i) {
            Some(d) => match f.refusal(d) {
                None => ask(d),
                Some(why) => html!(r#"{}<p class="why">{}</p>"#, badge(Tone::Warn, "まだ初期化できません"), why),
            },
            None => badge(Tone::Warn, "接続されていません。接続して、調べ直してください"),
        },
        _ => badge(Tone::Warn, "HDD を調べてください"),
    }
}

/// 割り当てと違う HDD を選び直す操作。故障した HDD の代わりを選ぶときに使う。
fn other_slot(d: &SurveyedDisk, found: &DiskSurvey, left: &[DiskSlot]) -> Html {
    if let Some(why) = found.refusal(d) {
        return html!(r#"<p class="why">{}</p>"#, why);
    }
    let options = Html::join(left.iter().map(|s| html!(r#"<option value="{}">{}</option>"#, s.name(), s.name())));
    form(
        "/initialize/request",
        html!(
            r#"{}<label class="field short"><span>割り当て名</span><select name="slot">{}</select></label>{}"#,
            hidden("disk", &d.identity.key()),
            options,
            submit(Press::Plain, "この HDD を初期化に進める")
        ),
    )
}

fn pool_step(desk: &Desk, _: &[DiskSlot]) -> Outcome<Html> {
    let build = Build::new(desk.env.clone()).current()?.unwrap_or_else(|| StorageBuild::new(String::new()));
    let small: Vec<String> = build.small_disks().iter().map(|(s, c)| format!("{s}（{c}）")).collect();
    let small = if small.is_empty() {
        Html::none()
    } else {
        notice(Tone::Warn, "1 TB 未満の HDD があります", html!("<p>{}：50 GB を残すと、使える容量が目立って減ります。残す空きを小さくできます。</p>", small.join("、")))
    };
    let same: Vec<String> = build.as_large_as_parity().iter().map(|s| s.to_string()).collect();
    let same = if same.is_empty() {
        Html::none()
    } else {
        notice(Tone::Warn, "パリティ用と同じ容量の HDD があります", html!("<p>{}：いっぱいまで使うと、パリティが parity1 に収まらず、sync が失敗するおそれがあります。残す空きを 50 GB より小さくしないでください。</p>", same.join("、")))
    };
    let failed = failed_disks(desk)?;
    let minfree = if build.id.is_empty() { DEFAULT_MINFREE } else { build.minfree } / GB;
    let fields = html!(
        r#"<div class="fields"><label class="field"><span>ファイルの持ち主にする Linux のユーザー名</span><input name="owner" value="{}" autocomplete="off" autocapitalize="none" spellcheck="false" required><small>/srv/pool に読み書きするユーザーです。</small></label>
<label class="field"><span>HDD ごとに残す空き（GB）</span><input name="minfree" inputmode="numeric" value="{}" required><small>空きがこれより少なくなった HDD には、新しいファイルを入れません。</small></label></div>{}"#,
        build.owner,
        minfree,
        submit(Press::Main, "/srv/pool を作る")
    );
    Ok(html!(
        "<p>d1〜d4 を /srv/pool にまとめ、SnapRAID の設定を作ります。新しいファイルは、空きの多い HDD ほど選ばれやすい抽選で振り分けます。</p>{}{}{}{}",
        failed, small, same, form("/build/pool", fields)
    ))
}

fn failed_disks(desk: &Desk) -> Outcome<Html> {
    let bad: Vec<Html> = Pool::new(desk.env.clone())
        .states()?
        .into_iter()
        .filter(|(_, s)| !s.is_ready())
        .map(|(slot, s)| html!(r#"<li><div><strong>{}</strong><span>{}</span></div><div class="side">{}</div></li>"#, &slot.name(), s.describe(), button("/build/drop", Press::Plain, "この HDD は故障した", &[("slot", &slot.name())])))
        .collect();
    Ok(if bad.is_empty() { Html::none() } else { html!(r#"<ul class="rows">{}</ul>"#, Html::join(bad)) })
}

/// 構築が済んだ後に、作り直す手順。
pub fn rebuild(desk: &Desk) -> Html {
    details(
        "rebuild",
        "NAS を最初から作り直すには",
        html!(
            "<p>間違えて消さないように、画面からは作り直せません。必要なファイルを別の場所へコピーしてから、Pi の端末で次のコマンドを順に実行してください。設定だけを消すので、HDD のファイルは残ります。その後の構築で初期化すると、消えます。</p>{}",
            commands(&Build::new(desk.env.clone()).teardown_commands())
        ),
    )
}

/// 進んでいる初期化があるか。画面を自動で更新するかを決めるのに使う。
pub fn open_initialization(desk: &Desk) -> Option<DiskInitialization> {
    Initialize::new(desk.env.clone()).current().ok().flatten().filter(DiskInitialization::is_open)
}
