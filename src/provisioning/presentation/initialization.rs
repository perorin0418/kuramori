//! 1 台の HDD の初期化の画面。構築と交換で、同じものを使う。

use crate::confirmation::presentation::panel::Panel;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::presentation::html::{Html, Press, Tone, button, hidden, notice, working};
use crate::foundation::presentation::screen::{Action, Desk};
use crate::foundation::presentation::web::Form;
use crate::html;
use crate::provisioning::application::initialize::Initialize;
use crate::provisioning::domain::disk_initialization::{DiskInitialization, InitializationState, Purpose, describe_found};
use crate::provisioning::domain::shared::DiskSlot;

const ACKNOWLEDGED: &str = "中身が不要なことを受け付けました。続けて、確認コードを入力してください。";

pub const ACTIONS: &[Action] = &[
    Action { path: "/initialize/request", page: "/build", done: "初期化を受け付けました。まだ何も消していません。", run: request },
    Action { path: "/initialize/acknowledge", page: "/build", done: ACKNOWLEDGED, run: acknowledge },
    Action { path: "/initialize/confirm", page: "/build", done: "確認できました。初期化を始めました。", run: confirm },
    Action { path: "/initialize/cancel", page: "", done: "初期化を取り消しました。何も消していません。", run: |d, f| Initialize::new(d.env.clone()).cancel(f.get("id")) },
    Action { path: "/replace/acknowledge", page: "/replace", done: ACKNOWLEDGED, run: acknowledge },
];

pub fn slot_of(form: &Form) -> Outcome<DiskSlot> {
    DiskSlot::parse(form.get("slot")).ok_or_else(|| Problem::new("HDD の割り当て名が正しくありません。", "画面を開き直して、選び直してください。"))
}

fn request(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    Initialize::new(desk.env.clone()).request(slot_of(form)?, form.get("disk"), Purpose::Build).map(|_| ())
}

fn acknowledge(desk: &Desk, form: &Form) -> Outcome<()> {
    Initialize::new(desk.env.clone()).acknowledge(form.get("id"))
}

fn confirm(desk: &Desk, form: &Form) -> Outcome<()> {
    desk.jobs.refuse_if_busy()?;
    let init = Initialize::new(desk.env.clone());
    let i = init.current()?.filter(|i| i.id == form.get("id") && i.purpose == Purpose::Build).ok_or_else(|| {
        Problem::new("この初期化の依頼は、もう使えません。", "依頼からやり直してください。")
    })?;
    init.confirm(&i.id, form.get("code"), form.get("serial"))?;
    desk.jobs.start(&format!("{} の初期化", i.slot), desk.env.now(), move || init.run(&i.id))
}

/// 進んでいる初期化の画面。
pub fn panel(desk: &Desk, i: &DiskInitialization, acknowledge: &str, confirm: &str) -> Outcome<Html> {
    let id = &i.seen.identity;
    let serial = if i.seen.has_serial() { id.serial.clone() } else { "読めない".into() };
    let disk = html!(
        r#"<div><dt>型番</dt><dd>{}</dd></div><div><dt>シリアル</dt><dd class="mono strong">{}</dd></div><div><dt>容量</dt><dd>{}</dd></div><div><dt>接続位置</dt><dd class="mono">{}</dd></div>"#,
        id.model, serial, id.capacity.to_string(), id.port
    );
    let facts = html!(
        r#"<dl class="facts"><div><dt>割り当て</dt><dd>{}</dd></div>{}<div><dt>いまの中身</dt><dd>{}</dd></div></dl>"#,
        i.slot.name(), disk, describe_found(&i.seen)
    );
    if i.is_running() {
        return Ok(html!("{}{}", working(&format!("{} を初期化しています", i.slot)), facts));
    }
    let cancel = if i.purpose == Purpose::Build { "初期化をやめる" } else { "初期化をやめて、HDD を選び直す" };
    if i.needs_acknowledgement() {
        let hint = if !i.seen.found.readable { "中を読めないので、何が入っているかを確かめられません。" } else { "初期化すると、この中身はすべて消えます。" };
        return Ok(html!(
            r#"{}{}<div class="row">{}{}</div>"#,
            notice(Tone::Bad, "この HDD には、データが入っています", html!("<p>{}必要なものがあれば、取り消して、先に別の場所へコピーしてください。</p>", hint)),
            facts,
            button(acknowledge, Press::Danger, "退避済みか不要なので、続ける", &[("id", &i.id)]),
            button("/initialize/cancel", Press::Plain, cancel, &[("id", &i.id)]),
        ));
    }
    let blank = i.seen.is_blank();
    let what = if blank { "を初期化します" } else { "の中身をすべて消します" };
    let title = format!("{} にする HDD（{}・{}）{what}", i.slot, id.model, id.capacity);
    let effect = if blank { "この HDD を、空の状態から使えるようにします。いま入っている区画の情報は消え、元には戻せません。" } else { "この HDD の中身がすべて消えます。元には戻せません。" };
    let lost = if blank {
        notice(Tone::Info, "この HDD に、データはありません", Html::none())
    } else {
        notice(Tone::Warn, &format!("消えるデータ：{}", describe_found(&i.seen)), Html::none())
    };
    let target = html!(r#"{}<dl class="facts">{}</dl>"#, lost, disk);
    let ask = if i.seen.has_serial() {
        html!(r#"{}<label class="field"><span>この HDD のシリアル（HDD のラベルを見て入力）</span><input name="serial" autocomplete="off" autocapitalize="characters" spellcheck="false" required><small>違う HDD を消さないための確認です。画面の表示を書き写さず、HDD 本体のラベルを見て入力してください。</small></label>"#, hidden("id", &i.id))
    } else {
        hidden("id", &i.id)
    };
    let panel = Panel { action: confirm, button: "この HDD を消して初期化する", effect, extra: ask, about: Some((title, target)), cancel };
    Ok(panel.show(desk, &i.confirmation_id)?.unwrap_or(facts))
}

/// 最後の初期化が失敗したか、取り消されたときの理由。
pub fn failure(i: &DiskInitialization) -> Html {
    let title = match i.state {
        InitializationState::Failed => format!("{} の初期化に失敗しました", i.slot),
        InitializationState::Cancelled => format!("{} の初期化を取り消しました", i.slot),
        _ => return Html::none(),
    };
    let tone = if i.state == InitializationState::Failed { Tone::Bad } else { Tone::Info };
    notice(tone, &title, html!(r#"<p class="lines">{} {}</p>"#, i.reason, i.next))
}
