//! ファイル共有の開始・パスワードの設定・プールの状態への追従。

use crate::confirmation::application::confirmation::{Confirmation, WaitingView};
use crate::confirmation::domain::confirmed_operation::GuardedOperation;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::foundation::infrastructure::env::{Env, random_hex, text};
use crate::foundation::infrastructure::store::{self, Lock};
use crate::journal::application::journal::{Ending, Journal};
use crate::journal::domain::operation_record::{OperationKind, OperationOutcome};
use crate::provisioning::application::pool::Pool;
use crate::provisioning::application::software::Software;
use crate::provisioning::domain::shared::DiskSlot;
use crate::provisioning::domain::storage_pool::PoolState;
use crate::sharing::domain::share_account::{ShareAccount, USER};
use crate::sharing::domain::shared::{ConfirmedOperation, PoolAccess};
use crate::sharing::domain::shared_folder::SharedFolder;
use crate::sharing::domain::trash_bin::FOLDER;
use crate::sharing::infrastructure::samba;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

/// 終わりを記録していない実行を保存するフォルダの名前。
pub const OWNER: &str = "sharing";

/// 共有を始めるときだけ要るソフト。後ろは、SELinux の許可を設定するためのもの。
const PACKAGES: [&str; 2] = ["samba", "policycoreutils"];

/// 確認コードの照合を通ったパスワード。使えるのは 1 回だけ。
pub struct Confirmed(String);

/// 保存する状態。パスワードもそのハッシュ値も持たない。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub password_set: bool,
    pub enabled: bool,
    /// 開始の手順の途中。終わっていなければ、起動したときと 5 分ごとにやり直す（INV-0703）。
    #[serde(default)]
    pub starting: bool,
    /// 接続の切断が、まだ済んでいない。
    #[serde(default)]
    pub unapplied: bool,
}

#[derive(Clone)]
pub struct Sharing {
    env: Env,
    journal: Journal,
    pool: Pool,
    software: Software,
}

impl Sharing {
    pub fn new(env: Env) -> Self {
        Self { journal: Journal::new(env.clone()), pool: Pool::new(env.clone()), software: Software::new(env.clone()), env }
    }

    fn path(&self) -> PathBuf {
        self.env.paths.var("sharing.json")
    }

    fn lock(&self) -> Outcome<Lock> {
        Lock::wait(&self.env.paths.run("sharing.lock"))
    }

    pub fn state(&self) -> Outcome<State> {
        Ok(store::load(&self.path())?.unwrap_or_default())
    }

    fn save(&self, state: &State) -> Outcome<()> {
        store::save(&self.path(), state)
    }

    /// 足りないソフトの名前。
    pub fn missing_software(&self) -> Outcome<Vec<String>> {
        self.software.missing(&PACKAGES)
    }

    /// 人が了承した後に呼ぶ。
    pub fn install_software(&self) -> Outcome<()> {
        self.software.install_named(&PACKAGES)
    }

    fn require_software(&self) -> Outcome<()> {
        let missing = self.missing_software()?;
        if missing.is_empty() {
            return Ok(());
        }
        Err(Problem::new(format!("{} が入っていません。", missing.join("、")), "画面の「共有」で、ソフトの導入を了承してください。"))
    }

    fn require_pool(&self) -> Outcome<PoolAccess> {
        let access = self.pool.access()?;
        if !access.built {
            return Err(Problem::new("NAS の構築が済んでいません。", "画面の「構築」を最後まで進めてください。"));
        }
        if access.state == PoolState::Unmounted {
            return Err(Problem::new("/srv/pool がマウントされていません。", "画面の「状態」で、HDD を確認してください。"));
        }
        Ok(access)
    }

    /// パスワードの設定か変更を依頼する。確認コードを照合するまで、何も変えない。
    pub fn request_password(&self, password: &str) -> Outcome<String> {
        ShareAccount::check_password(password)?;
        self.require_software()?;
        self.require_pool()?;
        // パスワードやハッシュ値から作らない値で照合する（INV-0708）。
        let key = random_hex(16);
        let id = Confirmation::new(self.env.clone()).request(ConfirmedOperation {
            operation: GuardedOperation::SharePassword,
            key: key.clone(),
            display: format!("ユーザー {USER} のパスワードの設定"),
        })?;
        self.env.secrets.keep(&key, password);
        Ok(id)
    }

    /// 確認を待っている、パスワードの依頼。
    pub fn pending(&self) -> Outcome<Option<WaitingView>> {
        let waiting = Confirmation::new(self.env.clone()).waiting()?;
        let waiting = waiting.filter(|w| w.operation.operation == GuardedOperation::SharePassword);
        if waiting.is_none() {
            self.env.secrets.forget();
        }
        Ok(waiting)
    }

    /// 確認コードを照合する。通れば、依頼したときのパスワードを返す。設定は `set_password` で行う。
    pub fn confirm_password(&self, confirmation_id: &str, code: &str) -> Outcome<Confirmed> {
        let confirmation = Confirmation::new(self.env.clone());
        let gone = || Problem::new("この依頼は、もう使えません。", "パスワードの入力からやり直してください。");
        let waiting = self.pending()?.filter(|w| w.id == confirmation_id).ok_or_else(gone)?;
        let key = waiting.operation.key;
        let Some(password) = self.env.secrets.get(&key) else {
            confirmation.cancel(confirmation_id, "kuramori が再起動したので、パスワードが残っていません。")?;
            return Err(Problem::new("kuramori が再起動したので、設定していません。", "パスワードの入力からやり直してください。"));
        };
        confirmation.confirm(confirmation_id, code, true)?;
        confirmation.consume(confirmation_id, GuardedOperation::SharePassword, &key)?;
        self.env.secrets.forget();
        Ok(Confirmed(password))
    }

    /// 確認済みのパスワードを設定する。初めてなら、続けて共有を始める。
    pub fn set_password(&self, Confirmed(password): Confirmed) -> Outcome<()> {
        let was_set = self.state()?.password_set;
        self.recorded(if was_set { "パスワードの変更" } else { "パスワードの設定" }, || self.apply_password(&password))?;
        if self.state()?.enabled { Ok(()) } else { self.enable() }
    }

    fn apply_password(&self, password: &str) -> Outcome<()> {
        let _lock = self.lock()?;
        samba::ensure_user(&self.env, USER)?;
        // 変えた直後に電源が切れても、前のパスワードの接続を切れるように、先に残す。
        let mut state = self.state()?;
        state.unapplied |= state.enabled || state.starting;
        self.save(&state)?;
        samba::set_password(&self.env, USER, password)?;
        state.password_set = true;
        self.save(&state)?;
        self.apply(&mut state)
    }

    fn recorded(&self, target: &str, work: impl FnOnce() -> Outcome<()>) -> Outcome<()> {
        let run = self.journal.begin(OWNER, OperationKind::Share, target, "")?;
        let result = work();
        let (outcome, ending) = match &result {
            Ok(()) => (OperationOutcome::Succeeded, Ending::default()),
            Err(p) => (OperationOutcome::Failed, Ending::from(p)),
        };
        self.journal.finish(OWNER, &run, outcome, ending)?;
        result
    }

    /// 共有を始める。
    pub fn enable(&self) -> Outcome<()> {
        self.recorded("共有の開始", || self.try_enable(false))
    }

    /// `resume` は、途中で止まった開始の続きを行うとき。
    fn try_enable(&self, resume: bool) -> Outcome<()> {
        self.require_pool()?;
        self.require_software()?;
        if !self.state()?.password_set {
            return Err(Problem::new("共有のパスワードが決まっていません。", "画面の「共有」で、パスワードを設定してください。"));
        }
        // 時間がかかるので、ロックの外で行う。ロックを持つ間は、プールの切り替えの通知が待たされる。
        samba::allow(&self.env)?;
        let _lock = self.lock()?;
        let access = self.require_pool()?;
        let mut state = self.state()?;
        // 待っている間に、開始が終わったか取り消されていたら、何もしない。
        if resume && !state.starting {
            return Ok(());
        }
        // 途中からのやり直しでは、公開した後に削除されたファイルがごみ箱にあってもよい。
        let (was_enabled, resumed) = (state.enabled, state.starting);
        if !was_enabled && !resumed {
            self.require_usable_trash()?;
        }
        let before = samba::read_conf(&self.env)?;
        if SharedFolder::has_global_hosts(&before) {
            return Err(Problem::new(
                "/etc/samba/smb.conf の [global] に、接続元の制限（hosts allow か hosts deny）があります。このままだと、共有を家の中だけに限れません。",
                "その行を消してから、もう一度始めてください。",
            ));
        }
        let after = SharedFolder::replace(&before, &self.block(&access));
        // 途中で電源が切れても、続きを行えるように、書き換える前に残す。
        if !was_enabled {
            state.starting = true;
            state.unapplied = true;
            self.save(&state)?;
        }
        let written = if before == after { Ok(()) } else { samba::write_conf(&self.env, &before, &after) };
        if let Err(p) = written.and_then(|()| samba::enable(&self.env)).and_then(|()| samba::restart(&self.env)) {
            // 始まっていないのに共有が公開されたまま残らないように、設定を戻す。
            // 途中からのやり直しは、次の回にもう一度行う。
            if !was_enabled && !resumed {
                samba::restore_conf(&self.env, &before)?;
                let _ = samba::restart(&self.env);
                state.starting = false;
                state.unapplied = false;
                self.save(&state)?;
            }
            return Err(p);
        }
        (state.enabled, state.starting, state.unapplied) = (true, false, false);
        self.save(&state)
    }

    /// ごみ箱へ移せないと、削除したファイルは完全に消える。前からあったファイルは、30 日後に消える。
    /// どちらも起きないと確かめられるときだけ、共有を始める（INV-0713）。
    fn require_usable_trash(&self) -> Outcome<()> {
        let states = self.pool.states()?;
        for slot in DiskSlot::DATA {
            let name = slot.name();
            if !states.iter().any(|(s, st)| *s == slot && st.is_ready()) {
                return Err(Problem::new(
                    format!("{name} の HDD が使えないので、ごみ箱の中を確かめられません。"),
                    "画面の「状態」で HDD を確認してから、もう一度始めてください。",
                ));
            }
            let disk = self.env.paths.disk(name);
            let trash = disk.join(FOLDER);
            let unusable = |why: &str| {
                Problem::new(
                    format!("{name} の {FOLDER}（/srv/pool/{FOLDER}）{why}"),
                    "フォルダの名前を変えるか、中を空にしてから、もう一度始めてください。",
                )
            };
            let meta = match fs::symlink_metadata(&trash) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(unusable(&format!("を確かめられません：{e}"))),
            };
            let top = fs::metadata(&disk).map_err(|e| unusable(&format!("を確かめられません：{e}")))?;
            if !meta.is_dir() || meta.uid() != top.uid() || meta.mode() & 0o300 != 0o300 {
                return Err(unusable("は、ごみ箱に使えません（フォルダでないか、持ち主が書けません）。"));
            }
            let mut entries = fs::read_dir(&trash).map_err(|e| unusable(&format!("を読めません：{e}")))?;
            if entries.next().is_some() {
                return Err(unusable("に、既にファイルがあります。このまま始めると、30 日後に消えます。"));
            }
        }
        Ok(())
    }

    fn block(&self, access: &PoolAccess) -> String {
        SharedFolder::for_pool(access).block(&text(&self.env.paths.pool()), &access.owner)
    }

    fn apply(&self, state: &mut State) -> Outcome<()> {
        if (state.enabled || state.starting) && state.unapplied {
            samba::restart(&self.env)?;
            state.unapplied = false;
            self.save(state)?;
        }
        Ok(())
    }

    /// プールの状態に合わせる。`remounted` は、マウントが変わったと知らされたとき。
    pub fn follow(&self, access: &PoolAccess, remounted: bool) -> Outcome<()> {
        let _lock = self.lock()?;
        self.follow_locked(access, remounted)
    }

    fn follow_locked(&self, access: &PoolAccess, remounted: bool) -> Outcome<()> {
        let mut state = self.state()?;
        if !state.enabled && !state.starting {
            return Ok(());
        }
        // 読み込み・書き換え・切断に失敗しても、次の回にやり直せるように、先に残す。
        // microSD に書けなくても切断は行い、誤りは後で返す。
        let mut kept = Ok(());
        if remounted {
            state.unapplied = true;
            kept = self.save(&state);
        }
        let written = samba::read_conf(&self.env).and_then(|before| {
            let mut access = access.clone();
            // 開始の途中で [global] に接続元の制限があると、家の中だけに限れないので、接続を受け付けない。
            if !state.enabled && SharedFolder::has_global_hosts(&before) {
                access.state = PoolState::Unmounted;
            }
            let after = SharedFolder::replace(&before, &self.block(&access));
            if before == after {
                return Ok(());
            }
            state.unapplied = true;
            kept = self.save(&state);
            samba::write_conf(&self.env, &before, &after)
        });
        // 書き換えに失敗しても、接続中の端末は切断する。
        self.apply(&mut state)?;
        written.and(kept)
    }

    /// 起動したとき。途中で終わった実行を、失敗として記録する。
    pub fn recover(&self) -> Outcome<()> {
        for run in self.journal.open_runs(OWNER) {
            let why = Ending::because("途中で電源が切れたか、サービスが終わりました。").next("画面の「共有」を確認してください。");
            self.journal.finish(OWNER, &run, OperationOutcome::Failed, why)?;
        }
        Ok(())
    }

    /// 起動したときと 5 分ごと。通知が届かなくても、いまの状態に合わせる。
    pub fn check(&self) -> Outcome<()> {
        // 期限が切れた依頼のパスワードを、メモリに残さない。
        let pending = self.pending().map(|_| ());
        let state = self.state()?;
        if !state.enabled && !state.starting {
            return pending;
        }
        let followed = {
            let _lock = self.lock()?;
            self.follow_locked(&self.pool.access()?, false)
        };
        // 開始の途中なら、残りの手順を行う。失敗は「共有の開始」として履歴に残る。
        let resumed = if self.state()?.starting {
            self.recorded("共有の開始", || self.try_enable(true))
        } else {
            Ok(())
        };
        followed.and(resumed).and(pending)
    }
}

/// プールの状態が変わったと知らされたときの処理。
pub fn pool_changed(env: &Env, access: &PoolAccess) -> Outcome<()> {
    Sharing::new(env.clone()).follow(access, true)
}
