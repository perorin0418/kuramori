//! 必要なソフトの確認と導入。了承されたものだけを入れる。

use super::service::OWNER;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::domain::timestamp::Timestamp;
use crate::foundation::infrastructure::env::{Env, text};
use crate::foundation::infrastructure::store;
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::domain::software_setup::{MergerfsRpm, PACKAGES, SoftwareSetup};
use crate::provisioning::infrastructure::packages;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct Software {
    env: Env,
    journal: Journal,
}

impl Software {
    pub fn new(env: Env) -> Self {
        Self { journal: Journal::new(env.clone()), env }
    }

    pub fn check(&self) -> Outcome<SoftwareSetup> {
        let items = PACKAGES
            .iter()
            .map(|name| Ok(SoftwareSetup::judge(name, packages::installed(&self.env, name)?)))
            .collect::<Outcome<Vec<_>>>()?;
        Ok(SoftwareSetup { items })
    }

    /// `names` のうち、入っていないもの。構築の条件には含めない（INV-0224）。
    pub fn missing(&self, names: &[&str]) -> Outcome<Vec<String>> {
        let mut missing = vec![];
        for name in names {
            if packages::installed(&self.env, name)?.is_none() {
                missing.push(name.to_string());
            }
        }
        Ok(missing)
    }

    /// 依頼する側が指定したソフトを入れる。人の了承を得てから呼ぶ。
    pub fn install_named(&self, names: &[&str]) -> Outcome<()> {
        let wanted = self.missing(names)?;
        if wanted.is_empty() {
            return Ok(());
        }
        let run = self.journal.begin(OWNER, OperationKind::Software, wanted.join("、"), "")?;
        let result = packages::install(&self.env, &wanted);
        let (outcome, ending) = match &result {
            Ok(()) => (OperationOutcome::Succeeded, Ending::default()),
            Err(p) => (OperationOutcome::Failed, Ending::from(p)),
        };
        self.journal.finish(OWNER, &run, outcome, ending)?;
        result
    }

    /// `agreed` は、人が画面で了承したソフトの名前。`shown` は、そのとき示した mergerfs の RPM の値。
    pub fn install(&self, agreed: &[String], shown: &str) -> Outcome<()> {
        let setup = self.check()?;
        let wanted: Vec<String> = setup.needed().iter().map(|i| i.name.clone()).filter(|n| agreed.contains(n)).collect();
        if wanted.is_empty() {
            return Err(Problem::new("入れるソフトが選ばれていません。", "入れてよいソフトにチェックを付けて、もう一度押してください。"));
        }
        let run = self.journal.begin(OWNER, OperationKind::Software, wanted.join("、"), "")?;
        let result = self.install_all(&wanted, shown);
        let (outcome, ending) = match &result {
            Ok(()) => (OperationOutcome::Succeeded, Ending::default()),
            Err(p) => (OperationOutcome::Failed, Ending::from(p)),
        };
        self.journal.finish(OWNER, &run, outcome, ending)?;
        result
    }

    fn install_all(&self, wanted: &[String], shown: &str) -> Outcome<()> {
        let mut what = Vec::new();
        for name in wanted {
            if name == "mergerfs" { what.push(self.fetch_mergerfs(shown)?) } else { what.push(name.clone()) }
        }
        packages::install(&self.env, &what)
    }

    /// 画面に示す mergerfs の RPM。調べ終わっていなければ None。
    /// 画面は 5 秒ごとに読み直されるので、調べた結果を使い回す。通信が詰まっても画面が固まらないように、
    /// 調べるのは別のスレッドで、同時に 1 つだけにする。古くなった結果は、新しい結果が出るまで示す。
    pub fn offer(&self) -> Option<Outcome<MergerfsRpm>> {
        let kept = self.kept();
        if !kept.as_ref().is_some_and(|o| o.is_fresh(&self.env.now())) {
            match store::Lock::attempt(&self.env.paths.run(LOOKING)) {
                Ok(Some(lock)) => {
                    let me = self.clone();
                    std::thread::spawn(move || {
                        // ロックを取る前に、ほかのスレッドが調べ終えていることがある。
                        if !me.kept().is_some_and(|o| o.is_fresh(&me.env.now())) {
                            let _ = me.look();
                        }
                        drop(lock);
                    });
                }
                Ok(None) => {}
                Err(p) => return Some(Err(p)),
            }
        }
        kept.map(Offer::result)
    }

    fn kept(&self) -> Option<Offer> {
        store::load(&self.env.paths.run(OFFER)).ok().flatten()
    }

    /// GitHub を調べ直し、結果を残す。
    fn look(&self) -> Outcome<MergerfsRpm> {
        let found = packages::fedora_version(&self.env)
            .and_then(|fedora| packages::find_mergerfs(&self.env, &fedora, &packages::arch(&self.env)?));
        let (rpm, problem) = match &found {
            Ok(rpm) => (Some(rpm.clone()), None),
            Err(p) => (None, Some((p.cause.clone(), p.next.clone()))),
        };
        let offer = Offer { at: self.env.now(), rpm, problem };
        if let Err(p) = store::save(&self.env.paths.run(OFFER), &offer) {
            self.env.warn(format!("mergerfs の RPM を調べた結果を残せません: {}", p.cause));
        }
        found
    }

    /// `shown` は、人に示した RPM の値。調べ直した結果と違えば、取得も導入もしない。
    fn fetch_mergerfs(&self, shown: &str) -> Outcome<String> {
        // 画面のために調べている途中なら、終わるまで待つ。古い結果で上書きされないようにするため。
        let looking = store::Lock::wait(&self.env.paths.run(LOOKING))?;
        let rpm = self.look()?;
        drop(looking);
        if rpm.key() != shown {
            return Err(Problem::new(
                "入れる mergerfs の RPM が、画面に示したときから変わりました。何も入れていません。",
                "画面に示した新しい取得元とファイル名を確認して、もう一度押してください。",
            ));
        }
        packages::download(&self.env, &rpm).map(|p| text(&p))
    }
}

const OFFER: &str = "mergerfs-rpm.json";
const LOOKING: &str = "mergerfs-rpm.lock";

/// 調べた結果。GitHub は、認証の無い読み取りを 1 時間に 60 回までに制限している。
#[derive(Serialize, Deserialize)]
struct Offer {
    at: Timestamp,
    rpm: Option<MergerfsRpm>,
    problem: Option<(String, String)>,
}

impl Offer {
    fn is_fresh(&self, now: &Timestamp) -> bool {
        let keep = if self.rpm.is_some() { 600 } else { 300 };
        (0..keep).contains(&now.seconds_since(&self.at))
    }

    fn result(self) -> Outcome<MergerfsRpm> {
        let (cause, next) = self.problem.unwrap_or_default();
        self.rpm.ok_or_else(|| Problem::new(cause, next))
    }
}
