//! 必要なソフトの確認と導入。了承されたものだけを入れる。

use super::service::OWNER;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, text};
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::domain::software_setup::{PACKAGES, SoftwareSetup, pick_mergerfs};
use crate::provisioning::infrastructure::packages;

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

    /// `agreed` は、人が画面で了承したソフトの名前。
    pub fn install(&self, agreed: &[String]) -> Outcome<()> {
        let setup = self.check()?;
        let wanted: Vec<String> = setup.needed().iter().map(|i| i.name.clone()).filter(|n| agreed.contains(n)).collect();
        if wanted.is_empty() {
            return Err(Problem::new("入れるソフトが選ばれていません。", "入れてよいソフトにチェックを付けて、もう一度押してください。"));
        }
        let run = self.journal.begin(OWNER, OperationKind::Software, wanted.join("、"), "")?;
        let result = self.install_all(&wanted);
        let (outcome, ending) = match &result {
            Ok(()) => (OperationOutcome::Succeeded, Ending::default()),
            Err(p) => (OperationOutcome::Failed, Ending::from(p)),
        };
        self.journal.finish(OWNER, &run, outcome, ending)?;
        result
    }

    fn install_all(&self, wanted: &[String]) -> Outcome<()> {
        let mut what = Vec::new();
        for name in wanted {
            if name == "mergerfs" { what.push(self.fetch_mergerfs()?) } else { what.push(name.clone()) }
        }
        packages::install(&self.env, &what)
    }

    fn fetch_mergerfs(&self) -> Outcome<String> {
        let (fedora, arch) = (packages::fedora_version(&self.env)?, packages::arch(&self.env)?);
        let assets = packages::releases(&self.env)?;
        let asset = pick_mergerfs(&assets, &fedora, &arch).ok_or_else(|| {
            Problem::new(
                format!("Fedora {fedora}（{arch}）に合う mergerfs 2.41.0 以上の RPM が、公式のリリースにありません。何も入れていません。"),
                "公式の手順（https://github.com/trapexit/mergerfs の「Build」）で RPM を作って入れるか、合う RPM が公開されるまで待ってください。",
            )
        })?;
        packages::download(&self.env, asset).map(|p| text(&p))
    }
}
