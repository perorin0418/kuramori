//! 上流のコンテキストから、形を変えずに受け取る値。

pub type DiskIdentity = crate::inventory::domain::disk_identity::DiskIdentity;
pub type DiskSlot = crate::inventory::domain::disk_identity::DiskSlot;
pub type DiskCapacity = crate::inventory::domain::disk_identity::DiskCapacity;
pub type DiskRegister = crate::inventory::domain::disk_register::DiskRegister;
pub type ConfirmedOperation = crate::confirmation::domain::confirmed_operation::ConfirmedOperation;
pub type OperationRecord = crate::journal::domain::operation_record::OperationRecord;

/// ごみ箱のフォルダの名前。データ用の取り外しで、中のファイルの移した日時を引き継ぐ。
pub const TRASH_FOLDER: &str = "ごみ箱";

/// データ用の取り外しで移した、ごみ箱の中の 1 つのファイル。元のファイルの日時（UNIX 秒）を引き継ぐ。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CarriedFile {
    /// 元の HDD のマウント先からの相対パス。
    pub path: String,
    /// 元の HDD の割り当て名と、コピー先の HDD の割り当て名。
    pub from: String,
    pub to: String,
    pub inode: u64,
    pub size: u64,
    pub modified: i64,
    /// 元のファイルを最後に移した（開いた）日時。
    pub source_moved: i64,
    /// コピーを置いた日時。
    pub copied: i64,
}
