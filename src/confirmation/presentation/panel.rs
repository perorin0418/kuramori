//! 確認コードの入力欄。どの操作でも、同じ形で示す。

use crate::confirmation::application::confirmation::{Confirmation, WaitingView};
use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::html::{Html, Press, Tone, commands, form, hidden, icon, submit};
use crate::foundation::presentation::screen::{Action, Desk};
use crate::foundation::presentation::web::Form;
use crate::html;

pub const ACTIONS: &[Action] = &[Action {
    path: "/confirmation/cancel",
    page: "",
    done: "依頼を取り消しました。何も実行していません。",
    run: cancel,
}];

fn cancel(desk: &Desk, form: &Form) -> Outcome<()> {
    Confirmation::new(desk.env.clone()).cancel_waiting(form.get("id"))
}

/// 確認コードを入れる欄。`extra` は、コードのほかに求める入力。
pub struct Panel<'a> {
    pub action: &'a str,
    pub button: &'a str,
    /// 実行すると何が起きるか。
    pub effect: &'a str,
    pub extra: Html,
    /// 依頼の文の代わりに示す、見出しと対象。
    pub about: Option<(String, Html)>,
    /// 取り消すボタンの文。空なら、呼び出し側が別に置く。
    pub cancel: &'a str,
}

pub const CANCEL: &str = "依頼を取り消す";

impl Panel<'_> {
    /// 確認を待っている依頼 `id` の入力欄。もう待っていなければ None。
    pub fn show(&self, desk: &Desk, id: &str) -> Outcome<Option<Html>> {
        let waiting = Confirmation::new(desk.env.clone()).waiting()?.filter(|w| w.id == id);
        Ok(waiting.map(|w| self.render(desk, &w, false, Html::none())))
    }

    /// データを失わない操作の入力欄。赤は、消える操作や戻せない操作だけに使う。
    pub fn show_calm(&self, desk: &Desk, id: &str) -> Outcome<Option<Html>> {
        let waiting = Confirmation::new(desk.env.clone()).waiting()?.filter(|w| w.id == id);
        Ok(waiting.map(|w| self.render(desk, &w, true, Html::none())))
    }

    /// `beside` は、実行のボタンの横に置く、同じフォームの別のボタン。`calm` は `show_calm` と同じ。
    pub fn show_beside(&self, desk: &Desk, id: &str, calm: bool, beside: Html) -> Outcome<Option<Html>> {
        let waiting = Confirmation::new(desk.env.clone()).waiting()?.filter(|w| w.id == id);
        Ok(waiting.map(|w| self.render(desk, &w, calm, beside)))
    }

    fn render(&self, desk: &Desk, w: &WaitingView, calm: bool, beside: Html) -> Html {
        // 取り消しのボタンは実行のボタンの横に置き、送り先のフォームは枠の末尾に置く。
        let (beside, cancel) = if self.cancel.is_empty() {
            (beside, Html::none())
        } else {
            (
                html!(r#"<button type="submit" form="cancel-{}" class="button plain">{}</button>"#, w.id, self.cancel),
                html!(r#"<form method="post" action="/confirmation/cancel" id="cancel-{}" hidden>{}</form>"#, w.id, hidden("id", &w.id)),
            )
        };
        let fields = html!(
            r#"{}<label class="field code"><span>確認コード（8 桁の数字）</span><input name="code" inputmode="numeric" autocomplete="off" maxlength="20" required><small>あと {} 回間違えると、この依頼は取り消されます</small></label><div class="row actions">{}{}</div>"#,
            self.extra,
            w.remaining_tries.to_string(),
            submit(if calm { Press::Main } else { Press::Danger }, self.button),
            beside,
        );
        let (title, target) = match &self.about {
            Some((title, target)) => (title.clone(), target.clone()),
            None => (
                w.operation.operation.label().to_string(),
                html!(r#"<dl class="facts"><div><dt>対象</dt><dd>{}</dd></div></dl>"#, w.operation.display),
            ),
        };
        // 期限は、今日のうちなら時刻だけにして、残りの時間を添える。
        let now = desk.env.now();
        let full = w.expires_at.display();
        let until = match full.split_once(' ') {
            Some((_, time)) if w.expires_at.date() == now.date() => time.to_string(),
            _ => full.clone(),
        };
        let minutes = (w.expires_at.seconds_since(&now).max(0) + 59) / 60;
        html!(
            r#"<div class="confirm{}" data-waiting="{}"><h3>{}<span>{}</span></h3>{}
<dl class="facts"><div><dt>実行すると</dt><dd>{}</dd></div><div><dt>期限</dt><dd><time>{}</time> まで（あと {} 分）</dd></div></dl>
<ol class="how"><li>Pi の端末で、次のコマンドを実行します。{}</li><li>端末に出た操作と対象が、上の内容と同じことを確かめます。</li><li>端末に出た確認コードを入力します。</li></ol>
{}
{}</div>"#,
            Html::join(calm.then(|| html!(" calm"))),
            w.id,
            icon(Tone::Warn),
            title,
            target,
            self.effect,
            until,
            minutes.to_string(),
            commands(&["sudo kuramori code".to_string()]),
            form(self.action, fields),
            cancel,
        )
    }
}
