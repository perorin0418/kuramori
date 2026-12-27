//! 要求と応答の形。HTTP のライブラリには依存しない。

use super::html::Html;
use std::net::IpAddr;

/// 名前と値の組。同じ名前が 2 つ以上あることもある。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form(Vec<(String, String)>);

impl Form {
    /// `a=1&b=2` の形を読む。
    pub fn parse(text: &str) -> Self {
        let pair = |p: &str| {
            let (name, value) = p.split_once('=').unwrap_or((p, ""));
            (decode(name), decode(value))
        };
        Self(text.split('&').filter(|p| !p.is_empty()).map(pair).collect())
    }

    /// 無ければ空の文字列。
    pub fn get(&self, name: &str) -> &str {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()).unwrap_or_default()
    }

    pub fn all(&self, name: &str) -> Vec<String> {
        self.0.iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect()
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                i += 2;
            }
            (b'+', ..) => out.push(b' '),
            (c, ..) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// URL の値に入れる文字列にする。
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Form,
    pub form: Form,
    pub host: String,
    pub origin: Option<String>,
    /// 操作したページのパス。
    pub from: String,
    pub remote: IpAddr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub kind: &'static str,
    pub body: Vec<u8>,
    pub location: Option<String>,
}

impl Response {
    pub fn page(status: u16, html: Html) -> Self {
        Self { status, kind: "text/html; charset=utf-8", body: html.0.into_bytes(), location: None }
    }

    pub fn file(kind: &'static str, body: &[u8]) -> Self {
        Self { status: 200, kind, body: body.to_vec(), location: None }
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self { status, kind: "text/plain; charset=utf-8", body: body.as_bytes().to_vec(), location: None }
    }

    /// 操作の後に、別のページを開かせる。読み直しても、同じ操作は繰り返されない。
    pub fn see(location: String) -> Self {
        Self { status: 303, kind: "text/plain; charset=utf-8", body: vec![], location: Some(location) }
    }

    /// どの応答にも付けるヘッダー。外部のファイルの読み込みと、ほかのサイトへの埋め込みを禁止する。
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let mut all = vec![
            ("Content-Type", self.kind.to_string()),
            ("Cache-Control", "no-store".to_string()),
            ("X-Content-Type-Options", "nosniff".to_string()),
            // no-referrer にすると、フォームの Origin が null になる。
            ("Referrer-Policy", "same-origin".to_string()),
            (
                "Content-Security-Policy",
                "default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
                    .to_string(),
            ),
        ];
        all.extend(self.location.iter().map(|l| ("Location", l.clone())));
        all
    }
}
