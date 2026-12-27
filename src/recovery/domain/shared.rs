//! 上流のコンテキストから、形を変えずに受け取る値。

pub type DiskIdentity = crate::inventory::domain::disk_identity::DiskIdentity;
pub type DiskSlot = crate::inventory::domain::disk_identity::DiskSlot;
pub type DiskCapacity = crate::inventory::domain::disk_identity::DiskCapacity;
pub type StorageLayout = crate::provisioning::domain::storage_layout::StorageLayout;
pub type SyncHold = crate::protection::domain::sync_hold::SyncHold;
pub type ConfirmedOperation = crate::confirmation::domain::confirmed_operation::ConfirmedOperation;
pub type OperationRecord = crate::journal::domain::operation_record::OperationRecord;
