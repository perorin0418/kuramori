//! 件数の上限の変更。大きくするときだけ、確認コードを求める。

use crate::confirmation::application::confirmation::Confirmation;
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::Outcome;
use crate::foundation::infrastructure::env::Env;
use crate::foundation::infrastructure::store;
use crate::protection::domain::change_limit::ChangeLimit;
use crate::protection::domain::shared::ConfirmedOperation;
use crate::protection::infrastructure::settings;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 確認を待っている引き上げ。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitRequest {
    pub confirmation_id: String,
    pub limit: ChangeLimit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LimitChange {
    Saved,
    NeedsConfirmation(LimitRequest),
}

#[derive(Clone)]
pub struct Limits {
    env: Env,
    confirmation: Confirmation,
}

impl Limits {
    pub fn new(env: Env) -> Self {
        Self { confirmation: Confirmation::new(env.clone()), env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("limit-request.json")
    }

    pub fn current(&self) -> Outcome<ChangeLimit> {
        settings::load(&self.env)
    }

    pub fn change(&self, wanted: ChangeLimit) -> Outcome<LimitChange> {
        let now = self.current()?;
        if !wanted.is_raised_from(&now) {
            settings::save(&self.env, &wanted)?;
            return Ok(LimitChange::Saved);
        }
        let operation = ConfirmedOperation {
            operation: GuardedOperation::RaiseLimit,
            key: wanted.key(),
            display: format!("{} から、{} に変える", now.describe(), wanted.describe()),
        };
        let request = LimitRequest { confirmation_id: self.confirmation.request(operation)?, limit: wanted };
        store::save(&self.path(), &request)?;
        Ok(LimitChange::NeedsConfirmation(request))
    }

    /// 確認を待っている引き上げ。期限が切れていれば None。
    pub fn waiting(&self) -> Outcome<Option<LimitRequest>> {
        let Some(r) = store::load::<LimitRequest>(&self.path())? else { return Ok(None) };
        if self.confirmation.is_waiting(&r.confirmation_id)? {
            return Ok(Some(r));
        }
        store::remove(&self.path())?;
        Ok(None)
    }

    pub fn confirm(&self, request: &LimitRequest, code: &str) -> Outcome<()> {
        self.confirmation.confirm(&request.confirmation_id, code, true)?;
        self.raise(&request.confirmation_id, request.limit)
    }

    /// 確認した値だけを保存する。違う値なら拒否する（INV-0312）。
    pub fn raise(&self, confirmation_id: &str, limit: ChangeLimit) -> Outcome<()> {
        self.confirmation.consume(confirmation_id, GuardedOperation::RaiseLimit, &limit.key())?;
        settings::save(&self.env, &limit)?;
        store::remove(&self.path())
    }

    pub fn cancel(&self, request: &LimitRequest) -> Outcome<()> {
        self.confirmation.cancel(&request.confirmation_id, "人が取り消しました。")?;
        store::remove(&self.path())
    }
}
