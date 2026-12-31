//! 構築の段階・欠けている HDD・読み取り専用の理由から、次にすることを決める（REQ-0013-04）。

use super::build::{Stage, stage};
use crate::foundation::domain::problem::Outcome;
use crate::foundation::presentation::screen::{Advice, Desk, Topic};
use crate::journal::presentation::history::last_sync;
use crate::provisioning::application::build::Build;
use crate::provisioning::application::pool::Pool;
use crate::provisioning::domain::storage_build::StorageBuild;
use crate::provisioning::domain::storage_pool::{PoolReason, PoolState};

pub fn advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    let mut all = pool_advice(desk)?;
    let (now, left) = stage(desk)?;
    let (title, next) = match now {
        Stage::Done => return Ok(all),
        Stage::Software => ("構築：ソフトを入れる".to_string(), "最初に、必要なソフトを入れます。".to_string()),
        Stage::Assign => ("構築：HDD を調べて、割り当てを決める".into(), "接続している HDD を調べて、割り当てを決めます。".into()),
        Stage::Initialize => {
            let first = left.first().map(|s| s.name()).unwrap_or_default();
            (format!("構築：5 台を初期化する（残り {} 台）", left.len()), format!("{first} を初期化します。"))
        }
        Stage::Pool => ("構築：1 つのフォルダにまとめる".into(), "5 台の初期化が済みました。1 つのフォルダにまとめます。".into()),
    };
    all.push(Advice::new(Topic::Build, title, next).link("/build", "構築を進める"));
    Ok(all)
}

fn pool_advice(desk: &Desk) -> Outcome<Vec<Advice>> {
    if !Build::new(desk.env.clone()).current()?.is_some_and(|b| StorageBuild::has_pool(&b)) {
        return Ok(vec![]);
    }
    let pool = Pool::new(desk.env.clone());
    if pool.is_watch_suspended() {
        return Ok(vec![]);
    }
    let reasons = pool.reasons()?;
    let states = pool.states()?;
    let replacing = |slot| reasons.reasons.iter().any(|r| matches!(r, PoolReason::Replacing { slot: s, .. } if *s == slot));
    let mut all = vec![];
    let mut absent: Vec<_> = states.iter().filter(|(_, s)| !s.is_ready()).map(|(s, _)| *s).collect();
    // 交換して復元がまだの HDD は、接続されていても中身が無いので、欠けに数える。
    // この説明が画面の先頭に出るのは、復元できないファイルが残っているとき（交換の途中の案内は、それより先に出る）。
    let unrestored: Vec<_> = states.iter().map(|(s, _)| *s).filter(|s| replacing(*s) && !absent.contains(s)).collect();
    absent.extend(unrestored);
    let parity = states.iter().filter(|(s, _)| s.is_parity()).count();
    let spare = parity.saturating_sub(absent.len());
    let names = absent.iter().map(|s| s.name()).collect::<Vec<_>>().join("、");
    let data = if absent.is_empty() {
        "ファイルは読めます。確認が済むまで、/srv/pool には書き込めません。".to_string()
    } else if absent.len() > parity {
        format!("{} 台以上が欠けているので、パリティからは復元できません。まず、接続と電源を確認してください。", parity + 1)
    } else if absent.iter().all(|s| s.is_parity()) {
        let rest = if spare == 0 { "ほかの HDD の故障には備えられません。".to_string() } else { format!("備えられる故障は {spare} 台までです。") };
        format!("データ用の HDD のファイルは読めます。{names} が戻るまで、{rest}")
    } else {
        let lost = absent.iter().filter(|s| !s.is_parity()).map(|s| s.name()).collect::<Vec<_>>().join("、");
        match last_sync(desk) {
            Err(_) => format!("{lost} の中身を復元できるかは、履歴を読めないので分かりません。"),
            Ok(Some(at)) if spare == 0 => format!("{lost} の中身は、最後の sync（{at}）の時点に復元できる見込みです。もう 1 台故障すると、復元できなくなります。"),
            Ok(Some(at)) => format!("{lost} の中身は、最後の sync（{at}）の時点に復元できる見込みです。あと {spare} 台の故障までは復元できます。"),
            Ok(None) => format!("sync がまだ成功していないので、{lost} の中身は復元できません。接続と電源を確認してください。"),
        }
    };
    for (slot, state) in &states {
        let listed = reasons.is_missing(*slot);
        if state.is_ready() && !listed || reasons.is_detached(*slot) && !listed {
            continue;
        }
        let advice = if replacing(*slot) {
            Advice::new(Topic::MissingDisk, format!("{slot} が欠けています（いま交換している HDD です）"), "交換を最後まで進めると、/srv/pool に書き込めるように戻ります。").link("/replace", "交換へ")
        } else if state.is_ready() {
            Advice::new(Topic::MissingDisk, format!("欠けていた {slot} が戻りました。/srv/pool は、まだ読み取り専用です"), "接続が安定していることを確かめて、書き込みを再開してください。").link("/replace", "戻ったことを確認する")
        } else {
            Advice::new(
                Topic::MissingDisk,
                format!("{slot} が欠けています（{}）。/srv/pool は読み取り専用です", state.describe()),
                "まず、HDD の接続と電源を確認してください。つなぎ直すと、5 分ごとの点検で見つけて、この画面が変わります。戻らなければ、別の HDD に交換してください。",
            )
            .link("/replace", "交換へ")
        };
        all.push(advice.data(data.clone()));
    }
    if all.is_empty() && reasons.reasons.is_empty() && pool.state()? != PoolState::ReadWrite {
        all.push(Advice::new(
            Topic::MissingDisk,
            "/srv/pool に書き込めません",
            "5 分ごとの点検で、マウントし直します。続くときは、Pi の端末で journalctl -u kuramori を実行して、理由を確認してください。",
        ));
    }
    Ok(all)
}
