//! 画面の試験。HTTP の受け口の手前（Site）に、要求をそのまま渡す。

use crate::replace::{begin_missing, registered, signs};
use crate::restore::incomplete;
use crate::software::settle;
use crate::steps::{slot, text_of};
use crate::sync::{at, corrupt, delete, synced};
use crate::world::{GB, TB, World, fail};
use kuramori::confirmation::domain::confirmed_operation::{ConfirmedOperation, GuardedOperation};
use kuramori::entry::startup::Ticker;
use kuramori::entry::web::{Site, actions};
use kuramori::foundation::domain::timestamp::Timestamp;
use kuramori::foundation::infrastructure::store;
use kuramori::foundation::presentation::web::{Form, Request, Response, encode};
use kuramori::inventory::domain::disk_survey::Mark;
use kuramori::journal::application::journal::Ending;
use kuramori::journal::domain::operation_record::{OperationKind, OperationOutcome};
use kuramori::protection::domain::change_limit::ChangeLimit;
use kuramori::protection::domain::protection_setup::{ProtectionSetup, SetupState};
use kuramori::provisioning::domain::disk_initialization::Purpose;
use kuramori::provisioning::domain::shared::DiskSlot;
use kuramori::recovery::domain::disk_replacement::ReplacementState;
use kuramori::recovery::domain::recovery_run::RecoveryState;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const HOST: &str = "192.168.1.10:8470";
const PAGES: [&str; 8] = ["/", "/build", "/restore", "/replace", "/layout", "/share", "/history", "/settings"];
const HOOK: &str = "https://discord.com/api/webhooks/123456/SECRET-token_1";

/// 確認コードを求めない操作（AC-0003-06）のパス。
const FREE: [&str; 7] =
    ["/signs/acknowledge", "/replace/returned", "/limits/change", "/software/install", "/replace/withdraw", "/trial/reboot", "/webhook/set"];

fn request(method: &str, url: &str, form: &[(&str, &str)]) -> Request {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let body: Vec<String> = form.iter().map(|(n, v)| format!("{}={}", encode(n), encode(v))).collect();
    Request {
        method: method.into(),
        path: path.into(),
        query: Form::parse(query),
        form: Form::parse(&body.join("&")),
        host: HOST.into(),
        origin: (method == "POST").then(|| format!("http://{HOST}")),
        from: "/".into(),
        remote: "192.168.1.20".parse().unwrap(),
    }
}

fn body(r: &Response) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// タグを除いた、画面に見える文。
fn seen(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    let main = html.split_once("<main").map_or(html, |(_, m)| m);
    for c in main.chars() {
        match c {
            '<' => tag = true,
            '>' => {
                tag = false;
                out.push(' ');
            }
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) struct Browser {
    site: Site,
}

impl Browser {
    pub(crate) fn new(w: &World) -> Self {
        Self { site: Site::new(w.env()) }
    }

    pub(crate) fn get(&self, url: &str) -> String {
        let r = self.site.handle(&request("GET", url, &[]));
        assert_eq!(r.status, 200, "{url}: {}", seen(&body(&r)));
        body(&r)
    }

    pub(crate) fn see(&self, url: &str) -> String {
        seen(&self.get(url))
    }

    /// 操作し、動き始めた処理が終わるまで待つ。
    pub(crate) fn post(&self, path: &str, form: &[(&str, &str)]) -> Response {
        let r = self.site.handle(&request("POST", path, form));
        println!("実際: {path} の応答={} {}", r.status, r.location.as_deref().unwrap_or_default());
        self.site.jobs().wait();
        r
    }

    /// 受け付けられ、処理も失敗しない操作。
    pub(crate) fn ok(&self, path: &str, form: &[(&str, &str)]) {
        let r = self.post(path, form);
        assert_eq!(r.status, 303, "{path}: {}", seen(&body(&r)));
        let failed = self.site.jobs().failed();
        assert!(failed.is_none(), "{path}: {failed:?}");
    }

    /// 画面に出たフォームの隠し項目に、利用者が入力する値を加えて送る。
    pub(crate) fn send_shown_form(&self, url: &str, action: &str, typed: &[(&str, &str)]) {
        let page = self.get(url);
        let form = page.split_once(&format!(r#"action="{action}">"#)).unwrap_or_else(|| panic!("{action} のフォーム")).1;
        let form = form.split_once("</form>").unwrap().0;
        let quoted = |text: &str, key: &str| text.split_once(key).unwrap().1.split_once('"').unwrap().0.to_string();
        let shown: Vec<(String, String)> = form
            .split(r#"<input type="hidden" "#)
            .skip(1)
            .map(|input| (quoted(input, r#"name=""#), quoted(input, r#"value=""#)))
            .collect();
        let mut fields: Vec<(&str, &str)> = shown.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        fields.extend_from_slice(typed);
        self.ok(action, &fields);
    }

    /// 「次にすること」の見出しを、上から順に返す。
    pub(crate) fn todo(&self) -> Vec<String> {
        let page = self.get("/");
        let Some((_, list)) = page.split_once(r#"<ol class="todo">"#) else { return vec![] };
        let list = list.split_once("</ol>").unwrap().0;
        let all: Vec<String> = list.split("<li>").skip(1).map(seen).collect();
        println!("実際: 見出し={}、次にすること={all:?}", self.verdict());
        all
    }

    fn verdict(&self) -> String {
        let page = self.get("/");
        page.split_once(r#"<p class="verdict">"#).unwrap().1.split_once("</p>").unwrap().0.to_string()
    }
}

/// 動作の試験に合格したことにする。
fn enabled(w: &World) {
    store::save(&w.paths().var("trial.json"), &ProtectionSetup { state: SetupState::Enabled, ..Default::default() }).unwrap();
    w.enable_timers();
}

fn safe(n: usize) -> World {
    let w = synced(n);
    enabled(&w);
    w
}

fn has(text: &str, parts: &[&str]) {
    for p in parts {
        assert!(text.contains(p), "「{p}」が無い: {text}");
    }
}

#[test]
fn ac_0013_01_safe() {
    let w = safe(8);
    let b = Browser::new(&w);
    let page = b.see("/");
    println!("実際: 見出し={}、次にすること={} 件", b.verdict(), b.todo().len());
    assert_eq!(b.verdict(), "問題ありません");
    assert!(b.todo().is_empty());
    has(&page, &["最後に成功 2026-12-27 12:00", "d1", "d4", "parity1", "正常"]);
}

#[test]
fn ac_0013_02_unsafe() {
    let w = safe(8);
    w.unplug(&w.name_of("d2"));
    w.pool().inspect().unwrap();
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!(b.verdict(), "安全ではありません");
    has(&todo[0], &["d2 が欠けています", "読み取り専用", "交換"]);
    has(&b.see("/replace"), &["d2", "この HDD の交換を始める"]);
}

#[test]
fn ac_0013_03_fresh() {
    let w = World::with_disks();
    w.with(|s| s.installed.remove("snapraid"));
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!((todo.len(), b.verdict().as_str()), (1, "NAS の構築が済んでいません"));
    has(&todo[0], &["ソフトを入れます", "構築を進める"]);
}

#[test]
fn ac_0013_04_format() {
    let w = World::built();
    w.with(|s| s.now = Timestamp::parse("2026-12-27T03:00:00+09:00").unwrap());
    assert!(w.sync().is_success());
    enabled(&w);
    let page = Browser::new(&w).see("/");
    println!("実際: 2026-12-27 03:00 がある={}", page.contains("最後に成功 2026-12-27 03:00 "));
    assert!(page.contains("最後に成功 2026-12-27 03:00 "));
}

fn from_address(remote: &str) -> u16 {
    let w = World::new();
    let mut r = request("GET", "/settings", &[]);
    r.remote = remote.parse().unwrap();
    let status = Site::new(w.env()).handle(&r).status;
    println!("実際: 接続元 {remote} の応答={status}");
    status
}

#[test]
fn ac_0013_05_lan() {
    assert!(["192.168.1.20", "10.0.0.5", "fe80::1"].iter().all(|a| from_address(a) == 200));
}

#[test]
fn ac_0013_06_wan() {
    assert_eq!(from_address("203.0.113.5"), 403);
}

#[test]
fn ac_0013_14_lan6() {
    assert!(["2001:db8:1::20", "172.16.0.5", "fd00::5", "127.0.0.1"].iter().all(|a| from_address(a) == 200));
}

#[test]
fn ac_0013_15_wan6() {
    assert_eq!(from_address("2001:db8:2::20"), 403);
}

#[test]
fn ac_0013_18_mapped() {
    assert_eq!((from_address("::ffff:192.168.1.20"), from_address("::ffff:203.0.113.5")), (200, 403));
}

#[test]
fn ac_0013_08_cross_site() {
    let w = World::new();
    let mut r = request("POST", "/limits/change", &[("removed", "10"), ("updated", "10")]);
    r.origin = Some("http://evil.example".into());
    let status = Site::new(w.env()).handle(&r).status;
    println!("実際: 応答={status}、上限={}", w.limits().current().unwrap().describe());
    assert_eq!((status, w.limits().current().unwrap()), (403, ChangeLimit::default()));
}

fn with_host(host: &str) -> u16 {
    let w = World::new();
    let mut r = request("GET", "/", &[]);
    r.host = host.into();
    let status = Site::new(w.env()).handle(&r).status;
    println!("実際: Host {host:?} の応答={status}");
    status
}

#[test]
fn ac_0013_09_rebinding() {
    for host in ["evil.example:8470", "", "192.168.1.99:8470", "kura-pi.evil.example"] {
        assert_eq!(with_host(host), 403);
    }
}

#[test]
fn ac_0013_10_own_hosts() {
    for host in ["192.168.1.10:8470", "[2001:db8:1::10]:8470", "kura-pi:8470", "KURA-PI.local:8470", "kura-pi.local", "localhost:8470", "127.0.0.1:8470"] {
        assert_eq!(with_host(host), 200);
    }
}

#[test]
fn ac_0013_11_held() {
    let w = safe(4);
    signs(&w, "d2", 5);
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!(b.verdict(), "安全ではありません");
    has(&todo[0], &["d2 に故障の兆候", "代替処理済みセクター 5", "兆候を確認する"]);
    has(&b.see("/replace"), &["兆候を確認した。このまま続ける", "d2"]);
}

#[test]
fn ac_0013_12_untested() {
    let w = World::built();
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!((b.verdict().as_str(), todo.len()), ("まだ守られていません", 1));
    has(&todo[0], &["動作の試験"]);
}

/// d2 の欠けは、交換の続きと同じ HDD だと分かる文にする（合議から引き継いだ確認）。
#[test]
fn ac_0013_13_order() {
    let w = registered();
    enabled(&w);
    signs(&w, "d3", 5);
    w.advance(73 * 3600);
    let todo = Browser::new(&w).todo();
    assert_eq!(todo.len(), 4, "{todo:?}");
    has(&todo[0], &["d2 の交換の途中"]);
    has(&todo[1], &["d2 が欠けています", "いま交換している HDD"]);
    has(&todo[2], &["d3 に故障の兆候"]);
    has(&todo[3], &["73 時間"]);
}

/// 設定・状態のファイルの内容。履歴と、画面を開くだけで変わるものは無い。
fn files(w: &World) -> Vec<(String, String)> {
    ["var/lib/kuramori", "etc/kuramori"].iter().flat_map(|d| crate::world::tree(&w.root().join(d))).collect()
}

/// 状態を変えるすべての操作を対象にする（合議から引き継いだ確認）。
#[test]
fn ac_0013_16_every_action_checks_origin() {
    let w = safe(4);
    signs(&w, "d2", 5);
    let site = Site::new(w.env());
    let before = files(&w);
    w.clear_log();
    let paths: Vec<&str> = actions().map(|a| a.path).collect();
    for free in FREE.iter().chain(&["/initialize/request", "/restore/request", "/confirmation/cancel"]) {
        assert!(paths.contains(free), "{free} が操作の一覧に無い");
    }
    let mut refused = 0;
    for path in &paths {
        for origin in [Some("http://evil.example"), Some("null"), None] {
            let observation = w.health().last().unwrap().id;
            let form = [("removed", "1"), ("updated", "1"), ("observation", observation.as_str()), ("url", HOOK), ("name", "snapraid"), ("slot", "d2")];
            let mut r = request("POST", path, &form);
            r.origin = origin.map(String::from);
            assert_eq!(site.handle(&r).status, 403, "{path} {origin:?}");
            refused += 1;
        }
    }
    println!("実際: 操作={} 種類、拒否={refused} 回、状態の変化={}", paths.len(), files(&w) != before);
    assert_eq!(files(&w), before);
    assert_eq!(w.ran("reboot") + w.ran("dnf"), 0);
}

#[test]
fn ac_0013_17_same_origin() {
    let w = World::new();
    let r = Browser::new(&w).post("/limits/change", &[("removed", "50"), ("updated", "50")]);
    println!("実際: 上限={}", w.limits().current().unwrap().describe());
    assert_eq!((r.status, w.limits().current().unwrap().max_removed), (303, 50));
}

#[test]
fn ac_0013_19_skipped() {
    let w = safe(120);
    delete(&w, 0..101);
    w.sync();
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!(b.verdict(), "安全ではありません");
    has(&todo[0], &["見送りました", "101 件", "復元するか", "1 回だけ通すか"]);
    has(&b.see("/restore"), &["削除（101 件）", "photos/0000.jpg", "この変更を 1 回だけ通す", "削除したファイルを調べる"]);
}

#[test]
fn ac_0013_20_a_sync_failed() {
    let w = safe(8);
    w.disk_write("d1", "new.txt", "x");
    w.fake_snapraid("sync", 1, "");
    w.sync();
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!(b.verdict(), "安全ではありません");
    has(&todo[0], &["sync が失敗で終わりました"]);
}

#[test]
fn ac_0013_20_b_corruption() {
    let w = safe(8);
    corrupt(&w, 5);
    w.runner().scrub(true);
    // その後の scrub が見送りや停止で終わっても、直すまで示す。
    signs(&w, "d3", 5);
    w.runner().scrub(false);
    let b = Browser::new(&w);
    let todo = b.todo();
    assert_eq!(b.verdict(), "安全ではありません");
    assert!(todo.iter().any(|t| t.contains("scrub で")), "{todo:?}");
    has(&b.see("/"), &["sudo snapraid -e fix", "sudo kuramori scrub", "photos/0005.jpg"]);
}

#[test]
fn unreadable_state_is_not_safe() {
    let w = safe(4);
    fs::write(w.paths().var("hold.json"), "{").unwrap();
    let b = Browser::new(&w);
    println!("実際: 見出し={}", b.verdict());
    assert_eq!(b.verdict(), "安全ではありません");

    let w = safe(4);
    fs::write(w.paths().var("signs.json"), "{").unwrap();
    let verdict = Browser::new(&w).verdict();
    println!("実際: signs.json が壊れたときの見出し={verdict}");
    assert_eq!(verdict, "安全ではありません");

    let w = safe(4);
    fs::write(w.paths().var("confirmation.json"), "{").unwrap();
    let page = Browser::new(&w).see("/restore");
    println!("実際: confirmation.json が壊れたときの画面={page}");
    assert!(page.contains("confirmation.json") && w.confirmation().recover().is_err());
}

/// 送れなかった通知と、Webhook の設定の有無を、画面に示す（AC-0012-07・AC-0012-09）。
#[test]
fn ac_0012_07_undelivered_is_shown() {
    let w = World::new();
    w.with(|s| s.webhook_status = "500".into());
    let b = Browser::new(&w);
    b.ok("/webhook/set", &[("url", HOOK)]);
    let run = w.journal().begin("test", OperationKind::Sync, "", "").unwrap();
    w.journal().finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).unwrap();
    for _ in 0..200 {
        w.journal().deliver_due().unwrap();
        w.advance(5);
    }
    let page = b.see("/settings");
    println!("実際: 画面={page}");
    assert!(page.contains("送れなかった通知") && page.contains("設定済み"));
}

/// 画面を開いたときに片付けた期限切れも、ログに残す。
#[test]
fn expiry_found_by_a_page_is_logged() {
    let w = safe(4);
    delete(&w, 1..2);
    let b = Browser::new(&w);
    b.ok("/restore/search", &[]);
    b.ok("/restore/request", &[("path", "photos/0001.jpg")]);
    w.advance(601);
    b.get("/restore");
    let logged = w.state().said.iter().filter(|l| l.contains("期限切れ")).count();
    println!("実際: ログ={logged} 件");
    assert_eq!(logged, 1);
}

/// 対応表が古いときは、状態のページに戻す手順を出し、書き直すボタンを出さない。
#[test]
fn outdated_register_is_guided() {
    let w = synced(4);
    let before = fs::read_to_string(w.paths().var("register.json")).unwrap();
    begin_missing(&w, "parity1", "sdf", 4 * TB);
    crate::replace::initialize(&w, "sdf");
    crate::replace::restore(&w);
    fs::write(w.paths().var("register.json"), before).unwrap();
    w.start_service();
    let b = Browser::new(&w);
    let page = b.see("/");
    println!("実際: 画面={page}");
    assert!(page.contains("対応表が古くなっています") && page.contains("sudo cp ") && !page.contains("コピーを書き直す"));
    assert_eq!(b.verdict(), "安全ではありません");
}

/// 使い終わった依頼を取り消しても、取り消せたとは答えない。
#[test]
fn ended_confirmation_cannot_be_cancelled() {
    let w = safe(4);
    delete(&w, 1..2);
    let b = Browser::new(&w);
    b.ok("/restore/search", &[]);
    b.ok("/restore/request", &[("path", "photos/0001.jpg")]);
    let id = w.restore().current().unwrap().unwrap().confirmation_id;
    b.ok("/confirmation/cancel", &[("id", &id)]);
    let r = b.post("/confirmation/cancel", &[("id", &id)]);
    println!("実際: 2 回目={} {}", r.status, seen(&body(&r)));
    assert!(r.status == 400 && body(&r).contains("もう取り消せません"));
}

/// 画面だけで、構築から動作の試験の合格までを進める。
#[test]
fn builds_from_the_screen() {
    let w = World::with_disks();
    w.fill("sdb", &[("旧データ/<b>写真</b>.jpg", "old")]);
    let b = Browser::new(&w);
    has(&b.see("/build"), &["接続している HDD を調べる"]);
    b.ok("/survey/build", &[]);
    let page = b.get("/build");
    assert!(page.contains("&lt;b&gt;") || page.contains("旧データ"), "中身を示す");
    assert!(!page.contains("<b>写真</b>"), "HDD の中の名前を HTML として解釈しない");
    let plan = w.survey().propose().unwrap().0;
    let keys: Vec<(String, String)> = plan.iter().map(|(s, i)| (s.name().to_string(), i.key())).collect();
    b.ok("/build/assign", &keys.iter().map(|(a, k)| (a.as_str(), k.as_str())).collect::<Vec<_>>());
    for (s, key) in &keys {
        b.ok("/initialize/request", &[("slot", s), ("disk", key)]);
        let i = w.init().current().unwrap().unwrap();
        if i.needs_acknowledgement() {
            has(&b.see("/build"), &["データが入っています", "退避済みか不要なので、続ける"]);
            assert_eq!(w.disk("sdb").writes, 0);
            b.ok("/initialize/acknowledge", &[("id", &i.id)]);
        }
        let identity = &i.seen.identity;
        has(&b.see("/build"), &[&identity.model, &identity.serial, &identity.capacity.to_string(), "sudo kuramori code", "すべて消えます"]);
        b.send_shown_form("/build", "/initialize/confirm", &[("code", &w.code()), ("serial", &identity.serial)]);
    }
    has(&b.see("/build"), &["残す空き", "ユーザー名"]);
    let bad = b.post("/build/pool", &[("owner", "alice"), ("minfree", "abc")]);
    assert_eq!(bad.status, 400);
    has(&seen(&body(&bad)), &["残す空きは、0 以上の整数", "次にすること"]);
    b.ok("/build/pool", &[("owner", "alice"), ("minfree", "50")]);
    has(&b.see("/"), &["まだ守られていません"]);
    b.ok("/trial/start", &[]);
    has(&b.see("/build"), &["試験用のファイルの復元", "sudo kuramori code"]);
    b.ok("/trial/restore/confirm", &[("code", &w.code())]);
    has(&b.see("/build"), &["Pi を再起動してもよいですか"]);
    assert_eq!(w.state().reboots, 0);
    b.ok("/trial/reboot", &[]);
    w.reboot();
    w.start_service();
    kuramori::recovery::application::service::continue_trial(&w.env()).unwrap();
    let b = Browser::new(&w);
    println!("実際: 見出し={}", b.verdict());
    assert_eq!(b.verdict(), "問題ありません");
    has(&b.see("/build"), &["7 項目に合格", "作り直すには"]);
}

/// 画面だけで、HDD の交換を最後まで進める。
#[test]
fn replaces_from_the_screen() {
    let w = safe(12);
    w.unplug(&w.name_of("d2"));
    w.tick();
    let b = Browser::new(&w);
    b.ok("/replace/begin", &[("slot", "d2")]);
    w.tick();
    w.plug("sdf", "NEW", "N-sdf", 2 * TB, "2-3.1");
    w.plug("sdg", "SMALL", "N-sdg", GB / 2, "2-3.2");
    b.ok("/survey/replace", &[]);
    has(&b.see("/replace"), &["交換用の HDD を選んでください", "必要な容量", "この HDD を使う", "SMALL", "では交換できません"]);
    b.ok("/replace/choose", &[("disk", &w.key("sdf"))]);
    has(&b.see("/replace"), &["N-sdf", "sudo kuramori code"]);
    b.send_shown_form("/replace", "/replace/initialize", &[("code", &w.code()), ("serial", "N-sdf")]);
    has(&b.see("/replace"), &["復元を依頼する"]);
    b.ok("/replace/restore", &[]);
    has(&b.see("/replace"), &["交換した HDD だけに"]);
    b.ok("/replace/restore/confirm", &[("code", &w.code())]);
    let r = w.replacement().current().unwrap().unwrap();
    println!("実際: 交換={:?}、見出し={}、プール={}", r.state, b.verdict(), w.pool_mode());
    assert_eq!((r.state, w.pool_mode()), (ReplacementState::Completed, "rw"));
    has(&b.see("/replace"), &["d2 の交換が終わりました"]);
}

/// 画面で選んだファイルだけを復元する。
#[test]
fn restores_from_the_screen() {
    let w = safe(12);
    delete(&w, 1..2);
    delete(&w, 6..7);
    let b = Browser::new(&w);
    b.ok("/restore/search", &[]);
    has(&b.see("/restore"), &["photos/", "2 件", "中を見る"]);
    has(&b.see("/restore?dir=photos"), &["0001.jpg", "0006.jpg", "上のフォルダへ"]);
    b.ok("/restore/request", &[("path", "photos/0001.jpg")]);
    has(&b.see("/restore"), &["削除したファイル 1 件の復元", "上書きしません"]);
    b.ok("/restore/confirm", &[("code", &w.code())]);
    println!("実際: 0001={}、0006={}", at(&w, 1).exists(), at(&w, 6).exists());
    assert!(at(&w, 1).exists() && !at(&w, 6).exists());
    has(&b.see("/restore"), &["復元が終わりました"]);
}

#[test]
fn incomplete_restore_is_shown() {
    let w = incomplete();
    enabled(&w);
    let b = Browser::new(&w);
    has(&b.todo()[0], &["復元できないファイルが 1 件"]);
    has(&b.see("/restore"), &["photos/0001.jpg", "もう一度復元する", "受け入れて、sync を再開する"]);
    b.ok("/restore/accept", &[]);
    has(&b.see("/restore"), &["二度と復元できなくなります"]);
    b.ok("/restore/accept/confirm", &[("code", &w.code())]);
    assert_eq!(w.restore().current().unwrap().unwrap().state, RecoveryState::Accepted);
}

#[test]
fn ac_0010_02_warns() {
    let w = safe(12);
    delete(&w, 1..3);
    let b = Browser::new(&w);
    b.ok("/restore/search", &[]);
    let page = b.see("/restore");
    let parts = ["最後の sync より後に、作ったか変えたファイル", "複数の HDD から削除したファイル", "sync の後に、ほかの HDD のファイルを変えた場合", "復元できないことがある"];
    println!("実際: 示した文={}", parts.iter().filter(|p| page.contains(**p)).count());
    has(&page, &parts);
}

#[test]
fn ac_0001_19_removed_disk_is_not_an_old_nas() {
    let w = registered();
    let b = Browser::new(&w);
    b.ok("/replace/restore", &[]);
    b.ok("/replace/restore/confirm", &[("code", &w.code())]);
    // 外した HDD を、別の端子に接続する。
    let old = w.state().disks.iter().find(|d| !d.connected && d.label == "d2").unwrap().name.clone();
    w.edit(&old, |d| d.port = "2-4.4".into());
    w.replug(&old);
    let found = w.survey();
    let mark = found.disks.iter().find(|d| d.identity.port == "2-4.4").unwrap().mark.clone();
    println!("実際: 印={mark:?}");
    assert!(matches!(mark, Some(Mark::Removed { slot: DiskSlot::D2, .. })), "{mark:?}");
    for page in PAGES {
        assert!(!b.see(page).contains("元の設定に戻せます"), "{page}");
    }
}

#[test]
fn ac_0005_02_resumes() {
    let w = World::with_disks();
    let survey = w.survey();
    w.build().assign(&survey.propose().unwrap().0).unwrap();
    for s in ["d1", "d2"] {
        let port = w.build().current().unwrap().unwrap().assigned[&slot(s)].port.clone();
        let name = w.state().disks.iter().find(|d| d.port == port).unwrap().name.clone();
        w.initialize(s, &name, Purpose::Build).unwrap();
    }
    w.reboot();
    w.start_service();
    let b = Browser::new(&w);
    let page = b.see("/build");
    println!("実際: 初期化済み={} 台、次にすること={:?}", page.matches("初期化済み").count(), b.todo());
    assert_eq!(page.matches("初期化済み").count(), 2);
    has(&b.todo()[0], &["d3 を初期化します", "残り 3 台"]);
}

#[test]
fn ac_0005_06_small_disk() {
    let w = World::new();
    for (i, size) in [500 * GB, 2 * TB, 2 * TB, 3 * TB, 4 * TB].into_iter().enumerate() {
        w.plug(&format!("sd{}", (b'a' + i as u8) as char), "M", &format!("S{i}"), size, &format!("2-1.{}", i + 1));
    }
    w.initialized();
    let small = w.build().current().unwrap().unwrap().small_disks()[0].0;
    let page = Browser::new(&w).see("/build");
    println!("実際: 小さい HDD={small}");
    has(&page, &["1 TB 未満の HDD", &format!("{small}（500 GB）"), "残す空きを小さくできます", "HDD ごとに残す空き（GB）"]);
}

#[test]
fn warns_when_data_is_as_large_as_parity() {
    let w = World::new();
    for i in 0..5u8 {
        w.plug(&format!("sd{}", (b'a' + i) as char), "M", &format!("S{i}"), 2 * TB, &format!("2-1.{}", i + 1));
    }
    w.initialized();
    has(&Browser::new(&w).see("/build"), &["パリティ用と同じ容量", "収まらず"]);
}

#[test]
fn ac_0005_12_content_from_d2() {
    let w = synced(12);
    let before = w.disk_hashes("d1");
    w.unplug(&w.name_of("d1"));
    // root なら、書き込みを禁止した空のフォルダも読める。一般ユーザーの試験では、権限を付けて同じ条件にする。
    fs::set_permissions(w.paths().disk("d1"), fs::Permissions::from_mode(0o755)).unwrap();
    // 元より小さい 2 TB でも、中のファイルが収まるので選べる。
    begin_missing(&w, "d1", "sdf", 2 * TB);
    fs::remove_file(w.paths().at("/var/lib/snapraid/snapraid.content")).unwrap();
    let b = Browser::new(&w);
    b.ok("/replace/choose", &[("disk", &w.key("sdf"))]);
    let id = w.init().current().unwrap().unwrap().id;
    b.ok("/replace/initialize", &[("id", &id), ("code", &w.code()), ("serial", "N-sdf")]);
    b.ok("/replace/restore", &[]);
    b.ok("/replace/restore/confirm", &[("code", &w.code())]);
    let photos = |all: Vec<(String, String)>| all.into_iter().filter(|(p, _)| p.contains("photos/")).collect::<Vec<_>>();
    let (before, after) = (photos(before), photos(w.disk_hashes("d1")));
    println!("実際: 復元したファイル={} 件、ハッシュ値の一致={}", after.len(), before == after);
    assert!(!after.is_empty() && before == after);
}

#[test]
fn ac_0005_14_emptied_disk() {
    let w = synced(12);
    fs::remove_dir_all(w.paths().disk("d1").join("photos")).unwrap();
    let s = w.sync();
    let forced = w.state().log.iter().filter(|c| c.program == "snapraid" && c.args.iter().any(|a| a.starts_with("--force"))).count();
    println!("実際: 強制のオプション={forced} 回");
    assert!(s.is_success() && forced == 0);
}

#[test]
fn ac_0012_01_four_endings() {
    let w = World::new();
    let j = w.journal();
    let all = [OperationOutcome::Succeeded, OperationOutcome::Skipped, OperationOutcome::Held, OperationOutcome::Failed];
    for (i, o) in all.iter().enumerate() {
        w.advance(60);
        let run = j.begin("test", OperationKind::Sync, "", "").unwrap();
        j.finish("test", &run, *o, Ending::because(format!("理由{i}"))).unwrap();
    }
    let page = Browser::new(&w).see("/history?kind=sync");
    println!("実際: 記録={} 件", page.matches("理由").count());
    has(&page, &["2026-12-27 12:01", "2026-12-27 12:04", "成功", "見送り", "停止", "失敗", "理由0", "理由3"]);
}

#[test]
fn ac_0012_02_killed_sync() {
    let w = synced(4);
    w.cut_power_at(" diff");
    w.until_power_cut(|| w.sync());
    w.reboot();
    w.start_service();
    w.start_service();
    let failed = w.outcomes(OperationKind::Sync).iter().filter(|o| **o == OperationOutcome::Failed).count();
    println!("実際: 失敗の記録={failed} 件");
    assert_eq!(failed, 1);
    has(&Browser::new(&w).see("/history?kind=sync"), &["失敗", "電源"]);
}

#[test]
fn ac_0012_04_one_work() {
    let w = safe(8);
    let j = w.journal();
    for o in [OperationOutcome::Interrupted, OperationOutcome::Succeeded] {
        let run = j.begin("test", OperationKind::Restore, "ファイル", "abcdef123456").unwrap();
        j.finish("test", &run, o, Ending::because("")).unwrap();
    }
    let page = Browser::new(&w).see("/history?kind=recovery");
    println!("実際: 同じ作業の番号={} 件", page.matches("作業 abcdef").count());
    assert_eq!(page.matches("作業 abcdef").count(), 2);
    has(&page, &["中断", "成功"]);
}

#[test]
fn ac_0012_13_overdue_everywhere() {
    let w = safe(4);
    w.journal().set_webhook(HOOK).unwrap();
    w.advance(72 * 3600 + 60);
    let mut ticker = Ticker::default();
    ticker.tick(&w.env());
    ticker.tick(&w.env());
    let b = Browser::new(&w);
    let shown = PAGES.iter().filter(|p| b.see(p).contains("最後に sync が成功してから 72 時間")).count();
    let sent = w.state().log.iter().filter(|c| c.program == "curl").count();
    println!("実際: 警告のあるページ={shown}、履歴={} 件、送信={sent} 件", w.records(OperationKind::Overdue).len());
    let logged = w.state().said.iter().filter(|l| l.contains("72 時間が過ぎました")).count();
    println!("実際: ログ={logged} 件");
    assert_eq!((shown, w.records(OperationKind::Overdue).len(), sent, logged), (PAGES.len(), 1, 1, 1));
}

fn all_pages(b: &Browser) -> String {
    PAGES.iter().map(|p| b.get(p)).collect()
}

#[test]
fn ac_0003_03_code_is_hidden() {
    let w = safe(8);
    w.journal().set_webhook(HOOK).unwrap();
    delete(&w, 1..2);
    let b = Browser::new(&w);
    b.ok("/restore/search", &[]);
    b.ok("/restore/request", &[("path", "photos/0001.jpg")]);
    let code = w.code();
    let mut shown = all_pages(&b);
    let wrong = if code.starts_with('0') { "11111111" } else { "00000000" };
    shown += &body(&b.post("/restore/confirm", &[("code", wrong)]));
    b.ok("/restore/confirm", &[("code", &code)]);
    shown += &all_pages(&b);
    // Discord への通知も調べるために、通知するものを 1 件起こす。
    w.hold().raise_recovering("R").unwrap();
    w.sync();
    w.journal().deliver_due().unwrap();
    assert!(w.ran("curl") > 0);
    let logged = w.state().said.join("\n");
    let history = fs::read_to_string(w.paths().var("history.jsonl")).unwrap();
    let sent: String = w.state().log.iter().filter_map(|c| c.stdin.clone()).collect();
    let plain: String = code.chars().filter(char::is_ascii_digit).collect();
    let found = [&shown, &history, &sent, &logged].iter().filter(|t| t.contains(&code) || t.contains(&plain)).count();
    println!("実際: 確認コードを含むもの={found} 件");
    assert_eq!(found, 0);
}

#[test]
fn ac_0012_10_webhook_is_hidden() {
    let w = World::new();
    let b = Browser::new(&w);
    b.ok("/webhook/set", &[("url", HOOK)]);
    w.with(|s| s.webhook_status = "500".into());
    let failed = b.post("/webhook/test", &[]);
    let run = w.journal().begin("test", OperationKind::Sync, "", "").unwrap();
    w.journal().finish("test", &run, OperationOutcome::Failed, Ending::because("失敗")).unwrap();
    for _ in 0..100 {
        w.journal().deliver_due().unwrap();
        w.advance(5);
    }
    let logged = w.state().said.join("\n");
    assert!(logged.contains("Discord に送信できませんでした"));
    let text = all_pages(&b) + &body(&failed) + &logged + &fs::read_to_string(w.paths().var("history.jsonl")).unwrap_or_default();
    println!("実際: 試し送信の応答={}、URL を含む={}、トークンを含む={}", failed.status, text.contains("webhooks/123456"), text.contains("SECRET-token"));
    assert_eq!(failed.status, 400);
    assert!(!text.contains("webhooks/123456") && !text.contains("SECRET-token"));
}

/// 依頼だけをして、確認コード無しで実行を要求する。
#[test]
fn ac_0003_05_eight_need_a_code() {
    let mut refused = vec![];
    let mut check = |w: &World, b: &Browser, op: GuardedOperation, path: &str, form: &[(&str, &str)]| {
        assert_eq!(w.confirmation().waiting().unwrap().unwrap().operation.operation, op);
        let before = w.ran("mkfs") + w.snapraid("fix") + w.snapraid("sync");
        let r = b.post(path, form);
        let ran = w.ran("mkfs") + w.snapraid("fix") + w.snapraid("sync") - before;
        println!("実際: {}={}、実行={ran} 回", op.label(), r.status);
        assert_eq!((r.status, ran), (400, 0));
        assert!(seen(&body(&r)).contains("確認コード"));
        refused.push(op);
    };

    let w = World::with_disks();
    let b = Browser::new(&w);
    let i = w.init().request(slot("d1"), &w.key("sda"), Purpose::Build).unwrap();
    check(&w, &b, GuardedOperation::Initialize, "/initialize/confirm", &[("id", &i.id), ("serial", &w.disk("sda").serial)]);

    let w = safe(120);
    let b = Browser::new(&w);
    b.ok("/limits/change", &[("removed", "200"), ("updated", "500")]);
    check(&w, &b, GuardedOperation::RaiseLimit, "/limits/confirm", &[]);
    b.ok("/confirmation/cancel", &[("id", &w.confirmation().waiting().unwrap().unwrap().id)]);
    delete(&w, 0..101);
    w.sync();
    b.ok("/pass/request", &[("list", &w.runner().skipped_changes().unwrap().id)]);
    check(&w, &b, GuardedOperation::PassSync, "/pass/confirm", &[]);
    b.ok("/pass/cancel", &[]);
    b.ok("/restore/search", &[]);
    b.ok("/restore/request", &[("path", "photos/0001.jpg")]);
    check(&w, &b, GuardedOperation::Restore, "/restore/confirm", &[]);

    let w = incomplete();
    let b = Browser::new(&w);
    b.ok("/restore/accept", &[]);
    check(&w, &b, GuardedOperation::AcceptLoss, "/restore/accept/confirm", &[]);

    let w = synced(8);
    let b = Browser::new(&w);
    w.unplug(&w.name_of("parity1"));
    w.tick();
    b.ok("/replace/begin", &[("slot", "parity1")]);
    w.tick();
    w.plug("sdf", "NEW", "N-sdf", 8 * TB, "2-3.1");
    b.ok("/replace/choose", &[("disk", &w.key("sdf"))]);
    let id = w.init().current().unwrap().unwrap().id;
    b.ok("/replace/initialize", &[("id", &id), ("code", &w.code()), ("serial", "N-sdf")]);
    b.ok("/replace/restore", &[]);
    check(&w, &b, GuardedOperation::RebuildParity, "/replace/restore/confirm", &[]);

    let w = crate::share::ready();
    let b = Browser::new(&w);
    b.ok("/share/password", &[("password", crate::share::PASSWORD), ("again", crate::share::PASSWORD)]);
    let id = w.confirmation().waiting().unwrap().unwrap().id;
    check(&w, &b, GuardedOperation::SharePassword, "/share/password/confirm", &[("id", &id)]);
    assert_eq!(w.ran("smbpasswd"), 0);

    let w = World::built();
    let b = Browser::new(&w);
    b.ok("/layout/request", &[("kind", "remove_data"), ("slot", "d1")]);
    let change = kuramori::protection::application::change_guard::layout_change(w.env()).current().unwrap().unwrap().id;
    check(&w, &b, GuardedOperation::LayoutChange, "/layout/confirm", &[("id", &change)]);
    assert!(GuardedOperation::ALL.iter().all(|o| refused.contains(o)));
}

#[test]
fn ac_0003_06_seven_need_no_code() {
    let mut accepted = vec![];
    let mut check = |w: &World, b: &Browser, path: &'static str, form: &[(&str, &str)]| {
        b.ok(path, form);
        let waiting = w.confirmation().waiting().unwrap().is_some();
        println!("実際: {path} で確認コードを求めた={waiting}");
        assert!(!waiting);
        accepted.push(path);
    };
    let w = World::new();
    w.with(|s| s.installed.remove("snapraid"));
    let b = Browser::new(&w);
    check(&w, &b, "/software/install", &[("name", "snapraid")]);
    check(&w, &b, "/webhook/set", &[("url", HOOK)]);
    check(&w, &b, "/limits/change", &[("removed", "10"), ("updated", "10")]);

    let w = safe(4);
    let b = Browser::new(&w);
    signs(&w, "d2", 5);
    let seen = w.health().last().unwrap().id;
    check(&w, &b, "/signs/acknowledge", &[("observation", &seen)]);
    let d3 = w.name_of("d3");
    w.unplug(&d3);
    w.tick();
    w.replug(&d3);
    w.tick();
    has(&b.see("/replace"), &["d3 が戻りました"]);
    w.health().check().unwrap();
    let seen = w.health().last().unwrap().id;
    check(&w, &b, "/replace/returned", &[("observation", &seen)]);
    assert_eq!(w.pool_mode(), "rw");
    b.ok("/replace/begin", &[("slot", "d2")]);
    check(&w, &b, "/replace/withdraw", &[]);

    let w = World::built();
    let b = Browser::new(&w);
    let waiting = ProtectionSetup { state: SetupState::AwaitingReboot, ..Default::default() };
    store::save(&w.paths().var("trial.json"), &waiting).unwrap();
    check(&w, &b, "/trial/reboot", &[]);
    assert!(FREE.iter().all(|p| accepted.contains(p)), "{accepted:?}");
}

#[test]
fn ac_0003_16_other_file() {
    let w = synced(8);
    delete(&w, 1..3);
    let b = Browser::new(&w);
    b.ok("/restore/search", &[]);
    b.ok("/restore/request", &[("path", "photos/0001.jpg")]);
    let id = w.restore().current().unwrap().unwrap().confirmation_id;
    let shown = w.confirmation().waiting().unwrap().unwrap().operation;
    w.confirmation().confirm(&id, &w.code(), true).unwrap();
    let other = w.confirmation().consume(&id, GuardedOperation::Restore, "別のファイルの値");
    let parity = w.confirmation().consume(&id, GuardedOperation::RebuildParity, &shown.key);
    println!("実際: ファイル B={}、パリティ={}、fix={} 回", text_of(other.clone()), text_of(parity.clone()), w.snapraid("fix"));
    assert!(other.is_err() && parity.is_err());
    assert_eq!(w.snapraid("fix"), 0);
    assert!(!at(&w, 1).exists() && !at(&w, 2).exists());
}

#[test]
fn ac_0003_17_withdrawn() {
    let w = safe(8);
    begin_missing(&w, "d2", "sdf", 2 * TB);
    let b = Browser::new(&w);
    b.ok("/replace/choose", &[("disk", &w.key("sdf"))]);
    let id = w.init().current().unwrap().unwrap().id;
    let code = w.code();
    let before = w.fingerprint("sdf");
    b.ok("/replace/withdraw", &[]);
    let r = b.post("/replace/initialize", &[("id", &id), ("code", &code), ("serial", "N-sdf")]);
    println!("実際: 書き込みなし={}", before == w.fingerprint("sdf"));
    assert_eq!((r.status, before), (400, w.fingerprint("sdf")));
}

/// ほかのページにも、確認を待っている操作と取り消しを示す。
#[test]
fn waiting_request_is_shown_everywhere() {
    let w = World::new();
    let operation = ConfirmedOperation { operation: GuardedOperation::RaiseLimit, key: "k".into(), display: "対象の文".into() };
    w.confirmation().request(operation).unwrap();
    let b = Browser::new(&w);
    assert!(PAGES.iter().all(|p| b.see(p).contains("確認コードを待っている操作があります")));
}

#[test]
fn pages_do_not_load_outside_files() {
    let w = safe(4);
    let b = Browser::new(&w);
    for p in PAGES {
        let r = b.site.handle(&request("GET", p, &[]));
        let html = body(&r);
        assert!(!html.contains("src=\"http") && !html.contains("<style") && !html.contains(" style=") && !html.contains("onclick"), "{p}");
        let policy = r.headers().into_iter().find(|(n, _)| *n == "Content-Security-Policy").unwrap().1;
        assert!(policy.contains("default-src 'none'") && policy.contains("frame-ancestors 'none'"));
    }
    for f in ["/style.css", "/app.js", "/icon.svg"] {
        assert_eq!(b.site.handle(&request("GET", f, &[])).status, 200);
    }
    assert_eq!(b.site.handle(&request("GET", "/none", &[])).status, 404);
    assert_eq!(b.site.handle(&request("GET", "/trial/start", &[])).location.as_deref(), Some("/build"));
}

/// 画面を開くだけでは、何も変えない。
#[test]
fn opening_pages_changes_nothing() {
    let w = safe(8);
    let before = files(&w);
    all_pages(&Browser::new(&w));
    assert_eq!(files(&w), before);
}

/// 本物の HTTP で、受け口から応答までを通す。
#[test]
fn answers_over_http() {
    use std::io::{Read, Write};
    let w = World::new();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    let site = Site::new(w.env());
    let talk = |text: String| {
        let client = std::thread::spawn(move || {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(text.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        });
        kuramori::entry::server::answer(&site, server.recv().unwrap());
        client.join().unwrap()
    };
    let got = talk(format!("GET /settings HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"));
    println!("実際: GET={}", got.lines().next().unwrap());
    assert!(got.starts_with("HTTP/1.1 200") && got.contains("Content-Security-Policy") && got.contains("Discord"));
    let form = "removed=20&updated=30";
    let post = |origin: &str| {
        format!("POST /limits/change HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: {origin}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form}", form.len())
    };
    assert!(talk(post("http://evil.example")).starts_with("HTTP/1.1 403"));
    let saved = talk(post(&format!("http://localhost:{port}")));
    println!("実際: POST={}、上限={}", saved.lines().next().unwrap(), w.limits().current().unwrap().describe());
    assert!(saved.starts_with("HTTP/1.1 303") && saved.contains("Location: /settings?done="));
    assert_eq!(w.limits().current().unwrap().max_removed, 20);
}

/// 履歴を読めないとき、守れているとは示さない。
#[test]
fn unreadable_history_is_not_safe() {
    let w = safe(4);
    let b = Browser::new(&w);
    assert_eq!(b.verdict(), "問題ありません");
    fs::write(w.paths().var("history.jsonl"), [0xff, 0xfe]).unwrap();
    let shown = PAGES.iter().filter(|p| b.see(p).contains("history.jsonl")).count();
    println!("実際: 判定={}、理由を示すページ={shown}", b.verdict());
    assert_eq!((b.verdict().as_str(), shown), ("安全ではありません", PAGES.len()));
}

#[test]
fn ac_0012_19_four_scrubs() {
    let w = safe(4);
    w.runner().scrub(false);
    w.hold().raise_recovering("R").unwrap();
    w.runner().scrub(false);
    w.hold().release("R", false).unwrap();
    w.fake_snapraid("-p", 1, "");
    w.runner().scrub(false);
    w.unplug(&w.name_of("d3"));
    w.runner().scrub(false);
    let r = w.outcomes(OperationKind::Scrub);
    let page = Browser::new(&w).see("/history?kind=scrub");
    println!("実際: 記録={r:?}");
    assert_eq!(r, [OperationOutcome::Succeeded, OperationOutcome::Held, OperationOutcome::Failed, OperationOutcome::Skipped]);
    has(&page, &["成功", "停止", "失敗", "見送り"]);
}

/// 復元と交換の記録が、同じ交換のものと分かる。
#[test]
fn ac_0012_20_replacement_and_restore_share_a_work_id() {
    let w = registered();
    crate::replace::restore(&w);
    let of = |kind| w.records(kind).pop().unwrap().work_id;
    let (restored, replaced) = (of(OperationKind::Restore), of(OperationKind::Replacement));
    let page = Browser::new(&w).see("/history?kind=recovery");
    println!("実際: 復元の作業={restored}、交換の作業={replaced}");
    assert_eq!(restored, replaced);
    assert_eq!(page.matches(&format!("作業 {}", &replaced[..6])).count(), 2);
}

/// 調べるだけでは、対応表も HDD も書き換えない。登録し直すのは、人が選んだとき（REQ-0001-07）。
#[test]
fn ac_0001_15_survey_does_not_register() {
    let w = safe(4);
    w.with(|s| s.disks.iter_mut().filter(|d| !d.os).for_each(|d| d.port = d.port.replace("2-1.", "2-2.")));
    w.reboot();
    let register = || fs::read_to_string(w.paths().var("register.json")).unwrap();
    let copies = || ["d1", "d2", "d3", "d4"].map(|d| fs::read_to_string(w.paths().disk(d).join(".kuramori-register.json")).unwrap());
    let before = (register(), copies());
    let b = Browser::new(&w);
    b.ok("/survey/replace", &[]);
    println!("実際: 調査で書き換えた={}", before != (register(), copies()));
    assert_eq!(before, (register(), copies()));
    has(&b.see("/"), &["接続位置が変わりました", "2-1.1 → 2-2.1", "登録し直す"]);
    b.ok("/register/again", &[]);
    println!("実際: 登録し直した後のコピーの一致={}", copies().iter().all(|c| *c == register()));
    assert!(register().contains("2-2.1") && copies().iter().all(|c| *c == register()));
    assert!(!b.see("/").contains("接続位置が変わりました"));
}

#[test]
fn ac_0001_18_copy_failure_is_shown() {
    let w = safe(4);
    let b = Browser::new(&w);
    assert!(!b.see("/").contains("対応表のコピー"));
    let d3 = w.disk(&w.name_of("d3")).content;
    fs::remove_file(d3.join(".kuramori-register.json")).unwrap();
    fs::set_permissions(&d3, fs::Permissions::from_mode(0o555)).unwrap();
    b.ok("/register/again", &[]);
    has(&b.see("/"), &["d3 に、対応表のコピーを書けていません"]);
    let logged = w.state().said.iter().filter(|l| l.contains("コピーを書けなかった HDD：d3")).count();
    println!("実際: ログ={logged} 件");
    assert_eq!(logged, 1);
    fs::set_permissions(&d3, fs::Permissions::from_mode(0o755)).unwrap();
    b.ok("/register/again", &[]);
    assert!(!b.see("/").contains("対応表のコピー"));
}

/// 同時に 2 つの操作が届いても、処理は 1 つだけ始まる。
#[test]
fn only_one_job_starts() {
    let jobs = kuramori::foundation::presentation::jobs::Jobs::default();
    let now = World::new().state().now;
    let gate = std::sync::Arc::new(std::sync::Barrier::new(8));
    let started: usize = (0..8)
        .map(|_| {
            let (jobs, gate) = (jobs.clone(), gate.clone());
            std::thread::spawn(move || {
                gate.wait();
                jobs.start("調査", now, || { std::thread::sleep(std::time::Duration::from_millis(300)); Ok(()) }).is_ok()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| usize::from(t.join().unwrap()))
        .sum();
    println!("実際: 始まった処理={started}");
    assert_eq!(started, 1);
}

fn missing_software(official: &[&str], own: &[&str]) -> World {
    let w = World::new();
    let list = |repo: &str, names: &[&str]| {
        let assets: Vec<_> = names
            .iter()
            .map(|n| json!({"name": n, "digest": "sha256:00", "browser_download_url": format!("https://github.com/{repo}/releases/download/v1/{n}")}))
            .collect();
        json!([{"tag_name": "v1", "prerelease": false, "draft": false, "published_at": "2026-12-01T00:00:00Z", "assets": assets}])
    };
    w.with(|s| {
        s.installed.remove("mergerfs");
        s.installed.remove("snapraid");
        s.releases = list("trapexit/mergerfs", official);
        s.own_releases = list("perorin0418/kuramori", own);
    });
    w
}

#[test]
fn ac_0002_16_shows_source_before_consent() {
    const RPM: &str = "mergerfs-2.42.0-1.fc45.aarch64.rpm";
    for old in [false, true] {
        let w = missing_software(&["mergerfs-2.42.0-1.fc44.aarch64.rpm"], &[RPM]);
        if old {
            w.with(|s| s.installed.insert("mergerfs".into(), "2.40.2".into()));
        }
        let b = Browser::new(&w);
        b.get("/build");
        settle(&w);
        let page = b.get("/build");
        let text = seen(&page);
        println!("実際: 古い mergerfs がある={old}、画面={}", text.split_once("mergerfs").unwrap().1.chars().take(260).collect::<String>());
        assert!(text.contains("kuramori のリリース") && text.contains(RPM) && text.contains("2.41.0 以上"));
        assert_eq!(text.contains("2.40.2 は古い"), old);
        assert!(page.contains(r#"name="name" value="mergerfs""#) && page.contains(r#"name="mergerfs-rpm""#));
    }
}

#[test]
fn ac_0002_18_cannot_choose_without_source() {
    let blocked = |repo: &'static str| {
        let w = missing_software(&[], &["mergerfs-2.42.0-1.fc45.aarch64.rpm"]);
        w.on(&format!("/repos/{repo}/"), 99, |_| Some(fail(22, "curl: (22)")));
        w
    };
    for (w, why) in [
        (blocked("trapexit/mergerfs"), "公式の mergerfs のリリースの一覧を読めません"),
        (blocked("perorin0418/kuramori"), "kuramori のリリースの一覧を読めません"),
        (missing_software(&[], &[]), "kuramori のリリースにもありません"),
    ] {
        let b = Browser::new(&w);
        b.get("/build");
        settle(&w);
        let page = b.get("/build");
        println!("実際: 理由={why}、示された={}", seen(&page).contains(why));
        assert!(seen(&page).contains(why));
        assert!(!page.contains(r#"name="name" value="mergerfs""#) && page.contains(r#"name="name" value="snapraid""#));
        b.ok("/software/install", &[("name", "snapraid")]);
        assert_eq!(w.commands().iter().filter(|c| *c == "dnf install --assumeyes snapraid").count(), 1);
    }
}

/// 通信が詰まっていても、画面は待たずに返り、調べるのは 1 回だけ。
#[test]
fn build_page_does_not_wait_for_github() {
    let w = missing_software(&[], &["mergerfs-2.42.0-1.fc45.aarch64.rpm"]);
    let (open, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    w.on("/repos/trapexit/mergerfs/", 1, move |_| {
        let _ = gate.lock().unwrap().recv_timeout(std::time::Duration::from_secs(30));
        None
    });
    let b = Browser::new(&w);
    let started = std::time::Instant::now();
    let pages: Vec<String> = (0..6).map(|_| b.see("/build")).collect();
    let took = started.elapsed();
    println!("実際: 6 回開いた時間={took:?}、調べた回数={}", w.ran("/repos/trapexit/mergerfs/"));
    assert!(pages.iter().all(|p| p.contains("取得元を調べています")) && took.as_secs() < 15);
    assert!(w.ran("/repos/trapexit/mergerfs/") <= 1);
    open.send(()).unwrap();
    settle(&w);
    assert!(b.see("/build").contains("kuramori のリリース"));
}
