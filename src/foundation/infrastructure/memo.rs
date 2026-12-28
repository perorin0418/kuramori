//! 1 回の画面の表示の間、同じコマンドの結果を使い回す。応答の遅い HDD を、何度も待たないため。

use crate::foundation::domain::port::{Cmd, Exec, Output};
use crate::foundation::infrastructure::env::Env;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

struct Memo {
    inner: Arc<dyn Exec>,
    seen: Mutex<HashMap<String, Result<Output, String>>>,
}

impl Exec for Memo {
    fn run(&self, cmd: &Cmd) -> Result<Output, String> {
        let line = cmd.line();
        if let Some(r) = self.seen.lock().unwrap_or_else(|e| e.into_inner()).get(&line) {
            return r.clone();
        }
        let result = self.inner.run(cmd);
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).insert(line, result.clone());
        result
    }

    fn say(&self, line: &str, warning: bool) {
        self.inner.say(line, warning);
    }
}

/// 表示だけに使う環境。何かを変える処理には使わない。
pub fn snapshot(env: &Env) -> Env {
    Env { exec: Arc::new(Memo { inner: env.exec.clone(), seen: Mutex::default() }), ..env.clone() }
}
