//! HTTP の受け口と、繰り返しの処理。

use super::startup::{self, Ticker};
use super::web::Site;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::presentation::web::{Form, Request, Response};
use crate::protection::application::change_guard::resume_change;
use crate::recovery::application::service::continue_trial;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Server};

pub const PORT: u16 = 8470;
const WORKERS: usize = 4;
const TICK: Duration = Duration::from_secs(5);
/// 復元するファイルを 500 件選んでも収まる大きさ。
const MAX_BODY: u64 = 8 << 20;

/// 画面を提供する。止められるまで戻らない。
pub fn serve(env: &Env) -> i32 {
    startup::wire();
    startup::recover(env).iter().for_each(|p| eprintln!("{p}"));
    // IPv6 を無効にした Pi では、IPv4 だけで待つ。
    let server = match Server::http(("::", PORT)).or_else(|_| Server::http(("0.0.0.0", PORT))) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("ポート {PORT} を開けません：{e}\nほかのプログラムが使っていないかを、ss -ltnp で確認してください。");
            return 1;
        }
    };
    println!("画面を提供しています：http://<Pi の IP アドレス>:{PORT}/");
    let site = Arc::new(Site::new(env.clone()));
    let trial = env.clone();
    // 再起動の前に始めた試験があれば、続ける。無ければ何もしない。
    let resumed = site.jobs().start("動作の試験の続き", env.now(), move || continue_trial(&trial));
    resumed.err().iter().for_each(|p| eprintln!("{p}"));
    // 電源が切れる前に進めていた構成の変更があれば、続ける。
    let changing = env.clone();
    let resumed = site.jobs().start("構成の変更の続き", env.now(), move || resume_change(&changing));
    resumed.err().iter().for_each(|p| eprintln!("{p}"));
    let ticking = env.clone();
    std::thread::spawn(move || {
        let mut ticker = Ticker::default();
        loop {
            ticker.tick(&ticking).iter().for_each(|p| eprintln!("{p}"));
            std::thread::sleep(TICK);
        }
    });
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (server, site) = (server.clone(), site.clone());
            std::thread::spawn(move || {
                while let Ok(request) = server.recv() {
                    answer(&site, request);
                }
            })
        })
        .collect();
    workers.into_iter().for_each(|w| drop(w.join()));
    eprintln!("画面の提供が止まりました。");
    1
}

pub fn answer(site: &Site, mut raw: tiny_http::Request) {
    // 1 つの要求の異常で、受け口のスレッドを止めない。
    let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match read(&mut raw) {
        Ok(r) => site.handle(&r),
        Err(refusal) => refusal,
    }))
    .unwrap_or_else(|_| Response::text(500, "画面を作れませんでした。Pi の端末で journalctl -u kuramori を実行して、内容を確認してください。"));
    let mut out = tiny_http::Response::from_data(response.body.clone()).with_status_code(response.status);
    for (name, value) in response.headers() {
        if let Ok(h) = Header::from_bytes(name, value.as_bytes()) {
            out.add_header(h);
        }
    }
    // 途中で画面を閉じられただけなので、記録しない。
    let _ = raw.respond(out);
}

fn read(raw: &mut tiny_http::Request) -> Result<Request, Response> {
    let header = |name: &'static str| raw.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.to_string());
    let remote = raw.remote_addr().map(|a| a.ip()).ok_or_else(|| Response::text(403, "接続元が分かりません。"))?;
    let host = header("Host").unwrap_or_default();
    let origin = header("Origin");
    let referer = header("Referer").unwrap_or_default();
    let from = referer.strip_prefix(&format!("http://{host}")).unwrap_or_default();
    let from = from.split(['?', '#']).next().unwrap_or_default().to_string();
    let method = raw.method().to_string();
    let url = raw.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let mut body = Vec::new();
    if method == "POST" {
        let read = raw.as_reader().take(MAX_BODY + 1).read_to_end(&mut body);
        if read.is_err() || body.len() as u64 > MAX_BODY {
            return Err(Response::text(413, "送られた内容が大きすぎます。選ぶ件数を減らすか、フォルダごと選んでください。"));
        }
    }
    let form = Form::parse(&String::from_utf8_lossy(&body));
    Ok(Request { method, path: path.into(), query: Form::parse(query), form, host, origin, from, remote })
}
