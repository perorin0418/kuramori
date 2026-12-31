//! 構成の変更（LayoutChange）：データ用の追加・取り外し、パリティ用の追加・取り外し・別の HDD への変更。
//! HDD の操作をしない規則だけを置く。

use super::shared::DiskSlot;
use crate::inventory::domain::disk_register::RegisteredDisk;
use crate::inventory::domain::disk_survey::SurveyedDisk;
use crate::foundation::domain::problem::{Outcome, Problem};
use crate::inventory::domain::disk_identity::MAX_PARITY;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    AddData,
    RemoveData,
    AddParity,
    RemoveParity,
    SwapParity,
}

impl ChangeKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::AddData => "データ用の追加",
            Self::RemoveData => "データ用の取り外し",
            Self::AddParity => "パリティ用の追加",
            Self::RemoveParity => "パリティ用の取り外し",
            Self::SwapParity => "パリティ用の変更",
        }
    }

    /// 新しい HDD を初期化するか。
    pub fn initializes(&self) -> bool {
        matches!(self, Self::AddData | Self::AddParity | Self::SwapParity)
    }

    pub fn changes_parity(&self) -> bool {
        matches!(self, Self::AddParity | Self::RemoveParity | Self::SwapParity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    Requested,
    Confirmed,
    Preparing,
    Initializing,
    Moving,
    Syncing,
    Integrating,
    Reconfirming,
    Aborting,
    Completed,
    Aborted,
    Cancelled,
}

impl ChangeState {
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Completed | Self::Aborted | Self::Cancelled)
    }

    /// 定時の sync・scrub などを止めておく間か。
    pub fn is_running(&self) -> bool {
        !self.is_over() && !matches!(self, Self::Requested)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Requested => "確認待ち",
            Self::Confirmed | Self::Preparing => "準備中",
            Self::Initializing => "HDD の初期化中",
            Self::Moving => "ファイルの移動中",
            Self::Syncing => "パリティの計算中",
            Self::Integrating => "仕上げ中",
            Self::Reconfirming => "再確認待ち",
            Self::Aborting => "中止中",
            Self::Completed => "完了",
            Self::Aborted => "中止しました",
            Self::Cancelled => "取り消しました",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutChange {
    pub id: String,
    pub kind: ChangeKind,
    pub state: ChangeState,
    /// 追加する割り当て名、または取り外し・変更の対象。
    pub target: DiskSlot,
    /// 初期化する HDD（確認の画面で示した調査の結果）。
    pub new_disk: Option<SurveyedDisk>,
    /// 初期化した HDD の登録内容。
    #[serde(default)]
    pub registration: Option<RegisteredDisk>,
    /// 外してよい HDD の説明（型番とシリアル）。
    #[serde(default)]
    pub unplug: Option<String>,
    /// 確認コードで 1 回だけ通す、件数の上限を超えた一覧（ID とハッシュ値）。
    #[serde(default)]
    pub pass_listed: Option<String>,
    /// 確認し直しの理由が件数の超過のときの、確認を待っている一覧。
    #[serde(default)]
    pub listed: Option<String>,
    /// 確認し直しで示した、新しい兆候。確認が通ったら `shown` に加える。
    #[serde(default)]
    pub worse: BTreeSet<String>,
    /// 確認し直しで示した内容。コードの期限が切れたら、同じ内容でコードを出し直す。
    #[serde(default)]
    pub asked_display: String,
    /// 中止の後始末が失敗して止まっている。
    #[serde(default)]
    pub failed: bool,
    /// 開いているファイルが閉じられるのを待っている。
    #[serde(default)]
    pub blocked: bool,
    /// 新しい構成の sync が終わった。これより後は中止しない。
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub new_uuid: String,
    pub confirmation_id: String,
    #[serde(default)]
    pub run_id: String,
    /// 再確認の後に戻る段階。
    #[serde(default)]
    pub resume_to: Option<ChangeState>,
    /// 中止で元の HDD を戻し終えるまで、中止する直前の段階（確認し直しを待っていたときは、戻る先の段階）を残す。
    #[serde(default)]
    pub restoring_from: Option<ChangeState>,
    #[serde(default)]
    pub reason: Option<String>,
    /// 確認のときに示した故障の兆候。増えたら確認し直す。
    #[serde(default)]
    pub shown: BTreeSet<String>,
    /// パリティ用の番号の付け替えで、別のレベルのパリティを書き込み始めた割り当て名。
    #[serde(default)]
    pub rewriting: Option<DiskSlot>,
    /// 中止の中で、欠けた HDD の交換を待っている。そろったら、続きを自動で行う。
    #[serde(default)]
    pub waiting: bool,
    /// 中止の中の sync が件数の上限を超えたので、確認を待っている。
    #[serde(default)]
    pub asked: bool,
    /// データ用の取り外しで、依頼のときに調べた移す量と、ほかのデータ用の空き（バイト）。
    #[serde(default)]
    pub moving: Option<(u64, u64)>,
}

fn refuse(cause: &str, next: &str) -> Problem {
    Problem::new(cause, next)
}

impl LayoutChange {
    pub fn confirm(&mut self) -> Outcome<()> {
        if self.state != ChangeState::Requested {
            return Err(refuse("確認を待っている構成の変更がありません。", "画面を開き直してください。"));
        }
        self.state = ChangeState::Confirmed;
        Ok(())
    }

    /// 確認し直しが通った。示した兆候と欠けを確認済みにし、件数の超過の確認なら一覧を通す。
    pub fn accept_shown(&mut self) {
        let worse = std::mem::take(&mut self.worse);
        self.shown.extend(worse);
        if let Some(list) = self.listed.take() {
            self.pass_listed = Some(list);
        }
    }

    pub fn cancel(&mut self) -> Outcome<()> {
        if !matches!(self.state, ChangeState::Requested | ChangeState::Confirmed) {
            return Err(refuse("始まった構成の変更は取り消せません。", "中止を選んでください。"));
        }
        self.state = ChangeState::Cancelled;
        Ok(())
    }

    /// 次の段階。順番を守る（INV-0X82DCN4-LAYOUT-ORDER）。
    pub fn advance(&mut self) -> Outcome<ChangeState> {
        use ChangeState::*;
        self.state = match self.state {
            Confirmed => Preparing,
            Preparing if self.kind.initializes() => Initializing,
            Preparing if self.kind == ChangeKind::RemoveData => Moving,
            Preparing => Syncing,
            Initializing | Moving => Syncing,
            Syncing if self.kind.changes_parity() => Completed,
            Syncing => Integrating,
            Integrating => Completed,
            _ => return Err(refuse("構成の変更は次の段階へ進めません。", "画面で状態を確認してください。")),
        };
        Ok(self.state)
    }

    /// 故障の兆候やパリティ用の欠けが増えた。段階を停止して確認し直す。
    pub fn suspend(&mut self) {
        if !self.state.is_over() && !matches!(self.state, ChangeState::Reconfirming | ChangeState::Aborting) {
            self.resume_to = Some(self.state);
            self.state = ChangeState::Reconfirming;
        }
    }

    pub fn resume_confirmed(&mut self) -> Outcome<()> {
        match (self.state, self.resume_to.take()) {
            (ChangeState::Reconfirming, Some(back)) => {
                self.state = back;
                Ok(())
            }
            _ => Err(refuse("確認し直しを待っていません。", "画面を開き直してください。")),
        }
    }

    /// 新しい構成の sync が成功するまでは中止できる。
    pub fn can_abort(&self) -> bool {
        use ChangeState::*;
        !self.synced && matches!(self.state, Confirmed | Preparing | Initializing | Moving | Syncing | Reconfirming)
    }

    /// 今の段階。再確認中は、戻る先の段階。
    pub fn stage(&self) -> Option<ChangeState> {
        if self.state == ChangeState::Reconfirming { self.resume_to } else { Some(self.state) }
    }

    /// 新しい HDD を初期化した後で、新しい構成の sync が成功する前。
    pub fn new_disk_unsynced(&self) -> bool {
        !self.new_uuid.is_empty() && !self.synced
    }

    pub fn abort(&mut self, reason: &str) -> Outcome<()> {
        if !self.can_abort() {
            return Err(refuse(
                "新しい構成の sync が終わったので、中止できません。",
                "仕上げが終わるのを待ってください。",
            ));
        }
        self.restoring_from = self.resume_to.take().or(Some(self.state));
        self.state = ChangeState::Aborting;
        self.reason = Some(reason.to_string());
        Ok(())
    }

    pub fn finish_abort(&mut self) {
        self.state = ChangeState::Aborted;
    }

    /// 電源が切れた後の扱い（INV-0X82DCR6-LAYOUT-RESUME）。初期化の途中なら中止する。
    pub fn after_restart(&mut self) -> Outcome<()> {
        if self.state == ChangeState::Initializing {
            self.abort("HDD の初期化の途中で電源が切れました。")?;
        }
        Ok(())
    }
}

/// 始めてよいかを調べるための、今の状態。
#[derive(Clone, Debug, Default)]
pub struct StartConditions {
    pub other_change: bool,
    pub recovery_open: bool,
    pub sync_running: bool,
    pub held_for_recovery: bool,
    pub missing_data: Vec<DiskSlot>,
    pub missing_parity: Vec<DiskSlot>,
    pub trial_running: bool,
    pub reboot_waiting: bool,
    pub open_files: Vec<String>,
    pub parity_unfinished: bool,
}

/// 欠けた HDD がある間の、次にすること。欠けは、つなぎ直しても画面で戻ったことを確認するまで続く。
fn reconnect_or_replace(names: &str) -> String {
    format!("先に、{names} をつなぎ直して「交換」の画面で戻ったことを確認するか、交換してください。")
}

/// パリティ用が 1 台でも欠けていれば、構成の変更を始めない。
pub fn check_parity_present(missing: &[DiskSlot]) -> Outcome<()> {
    if missing.is_empty() {
        return Ok(());
    }
    let names = missing.iter().map(DiskSlot::name).collect::<Vec<_>>().join("、");
    Err(refuse(
        &format!("パリティ用の {names} が欠けています。"),
        &reconnect_or_replace(&names),
    ))
}

/// INV-0X82DCMH-LAYOUT-START。始められないときは、理由と次にすることを返す。
pub fn check_start(c: &StartConditions) -> Outcome<()> {
    let names = |s: &[DiskSlot]| s.iter().map(DiskSlot::name).collect::<Vec<_>>().join("、");
    if c.other_change {
        return Err(refuse("ほかの構成の変更が終わっていません。", "先に、その変更を終えるか中止してください。"));
    }
    if c.recovery_open {
        return Err(refuse("終わっていない復元か交換があります。", "先に、復元か交換を終えてください。"));
    }
    if c.sync_running {
        return Err(refuse("sync か scrub が終わっていません。", "終わってから、もう一度始めてください。"));
    }
    if c.held_for_recovery {
        return Err(refuse(
            "復元中か、復元できないファイルが残っているため、sync を止めています。",
            "先に、画面の「状態」で停止の理由を解決してください。",
        ));
    }
    if !c.missing_data.is_empty() {
        return Err(refuse(
            &format!("データ用の {} が欠けています。", names(&c.missing_data)),
            &reconnect_or_replace(&names(&c.missing_data)),
        ));
    }
    check_parity_present(&c.missing_parity)?;
    if c.parity_unfinished {
        return Err(refuse("パリティの再作成が済んでいません。", "次の sync が成功してから、もう一度始めてください。"));
    }
    if c.trial_running {
        return Err(refuse("動作の試験の実行中です。", "試験が終わってから、もう一度始めてください。"));
    }
    if c.reboot_waiting {
        return Err(refuse("再起動を待っている更新があります。", "Pi を再起動してから、もう一度始めてください。"));
    }
    if !c.open_files.is_empty() {
        return Err(refuse(
            &format!("開いているファイルがあります：{}", c.open_files.join("、")),
            "ファイルを閉じるか、共有の接続を切ってから、もう一度始めてください。",
        ));
    }
    Ok(())
}

/// 追加する割り当て名。データ用は空いている最小の番号、パリティ用は次のレベル。
pub fn new_slot(kind: ChangeKind, registered: &[DiskSlot]) -> Outcome<DiskSlot> {
    match kind {
        ChangeKind::AddData => {
            let used: BTreeSet<u32> = registered.iter().filter(|s| s.is_data()).map(DiskSlot::number).collect();
            Ok(DiskSlot::Data((1..).find(|n| !used.contains(n)).unwrap_or(1)))
        }
        ChangeKind::AddParity => {
            let count = registered.iter().filter(|s| s.is_parity()).count() as u8;
            if count >= MAX_PARITY {
                return Err(refuse(
                    "パリティ用は 6 台が上限です。",
                    "これ以上は追加できません。",
                ));
            }
            Ok(DiskSlot::Parity(count + 1))
        }
        _ => Err(refuse("対象の HDD を選んでください。", "画面から選び直してください。")),
    }
}

/// 取り外しと変更の対象が、今の構成で受け付けられるか。
pub fn check_target(kind: ChangeKind, target: DiskSlot, registered: &[DiskSlot]) -> Outcome<()> {
    let parity = registered.iter().filter(|s| s.is_parity()).count();
    let data = registered.iter().filter(|s| s.is_data()).count();
    if (!kind.initializes() || kind == ChangeKind::SwapParity)
        && !registered.contains(&target) {
            return Err(refuse(&format!("{target} は登録されていません。"), "画面を開き直してください。"));
        }
    match kind {
        ChangeKind::RemoveData if !target.is_data() || data <= 1 => Err(refuse(
            "データ用は 1 台以上必要です。",
            "取り外す前に、ほかのデータ用の HDD か SSD を追加してください。",
        )),
        ChangeKind::RemoveParity if !target.is_parity() || parity <= 1 => Err(refuse(
            "パリティ用は 1 台以上必要です。",
            "パリティ用を減らす代わりに、別の HDD への変更を選んでください。",
        )),
        ChangeKind::SwapParity if !target.is_parity() => Err(refuse("パリティ用を選んでください。", "画面から選び直してください。")),
        _ => Ok(()),
    }
}

/// パリティ用が `target` を外した後の構成で、番号を付け替える HDD（付け替える前の名前、後の名前）。
/// 最後のレベルでないパリティ用を外すときは、最後のレベルの HDD がその番号になる。
pub fn renumber(target: DiskSlot, registered: &[DiskSlot]) -> Option<(DiskSlot, DiskSlot)> {
    let highest = registered.iter().copied().filter(DiskSlot::is_parity).max()?;
    (target.is_parity() && highest != target).then_some((highest, target))
}

/// 新しい構成の sync に付ける SnapRAID のオプション（`-` で始まる引数）。
pub fn force_flags(kind: ChangeKind, renumbered: bool) -> &'static [&'static str] {
    match kind {
        // パリティの内容が無いので、全体を計算する。
        ChangeKind::AddParity | ChangeKind::SwapParity => &["--force-full"],
        ChangeKind::RemoveParity if renumbered => &["--force-full"],
        ChangeKind::RemoveParity => &[],
        // 空になったディスクを、そのまま構成から外す。
        ChangeKind::RemoveData => &["--force-empty"],
        ChangeKind::AddData => &[],
    }
}

/// 中止した後に元の構成で実行する sync のオプション。パリティ用の変更の中止では、全体を計算し直す。
pub fn abort_flags(kind: ChangeKind) -> &'static [&'static str] {
    if kind.changes_parity() { &["--force-full"] } else { &[] }
}

/// 確認の画面に示す警告。
pub fn warnings(kind: ChangeKind, parity_after: usize, signs: &[String]) -> Vec<String> {
    let mut list = vec![];
    for sign in signs {
        list.push(format!("故障の兆候があります：{sign}"));
    }
    if parity_after == 1 && matches!(kind, ChangeKind::AddData | ChangeKind::RemoveData) {
        list.push("パリティ用が 1 台です。計算中に HDD が故障すると、ファイルを戻せないことがあります。".into());
    }
    if kind.changes_parity() {
        list.push(
            "中止した場合はパリティを全体から計算し直し、その間は復元できないことがあります。".into(),
        );
    }
    list
}

/// 取り外すデータ用のファイルを、残りのデータ用に移せるか。`files` は移すファイルと大きさ、`free` は残りの
/// それぞれの HDD の空き。足りないときは、あと要る量を示す。
pub fn check_space(files: &[(String, u64)], free: &[u64]) -> Outcome<()> {
    let needed: u64 = files.iter().map(|(_, size)| *size).sum();
    let total: u64 = free.iter().sum();
    if needed > total {
        return Err(refuse(
            &format!(
                "残りのデータ用の空きが足りません。あと {} バイト必要です（移すのは {} バイト、空きは {} バイト）。",
                grouped(needed - total),
                grouped(needed),
                grouped(total)
            ),
            "ファイルを削除するか、データ用の HDD か SSD を追加してください。",
        ));
    }
    let largest = free.iter().copied().max().unwrap_or_default();
    if let Some((path, size)) = files.iter().find(|(_, size)| *size > largest) {
        return Err(refuse(
            &format!("{path} が入る空きのあるデータ用がありません。あと {} バイトの入る空きが必要です。", grouped(size - largest)),
            "そのファイルが入る空きのあるデータ用の HDD か SSD を追加してください。",
        ));
    }
    Ok(())
}

/// 3 桁ごとに区切る。
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let parts: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|c| std::str::from_utf8(c).ok()).collect();
    parts.join(",")
}

