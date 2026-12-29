//! 上流のコンテキストから、形を変えずに受け取る値。

pub type DiskIdentity = crate::inventory::domain::disk_identity::DiskIdentity;
pub type DiskSlot = crate::inventory::domain::disk_identity::DiskSlot;
pub type DiskHealth = crate::inventory::domain::disk_health::DiskHealth;
pub type Sign = crate::inventory::domain::disk_health::Sign;
pub type SignKind = crate::inventory::domain::disk_health::SignKind;
pub type StorageLayout = crate::provisioning::domain::storage_layout::StorageLayout;
pub type ConfirmedOperation = crate::confirmation::domain::confirmed_operation::ConfirmedOperation;
pub type OperationRecord = crate::journal::domain::operation_record::OperationRecord;
pub type TrashBin = crate::sharing::domain::trash_bin::TrashBin;
