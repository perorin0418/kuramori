//! 上流のコンテキストから、形を変えずに受け取る値。

pub type ConfirmedOperation = crate::confirmation::domain::confirmed_operation::ConfirmedOperation;
pub type PoolAccess = crate::provisioning::domain::storage_pool::PoolAccess;
pub type StorageLayout = crate::provisioning::domain::storage_layout::StorageLayout;
