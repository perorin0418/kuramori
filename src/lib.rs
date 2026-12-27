//! kuramori：容量の違う USB HDD を 1 つのフォルダにまとめ、1 台が故障しても復元できる NAS を運用する。
//! モジュールの宣言は、すべてここに書く。

pub mod foundation {
    pub mod domain {
        pub mod port;
        pub mod problem;
        pub mod timestamp;
    }
    pub mod infrastructure {
        pub mod env;
        pub mod mounts;
        pub mod store;
        pub mod system;
    }
}

pub mod inventory {
    pub mod domain {
        pub mod disk_health;
        pub mod disk_identity;
        pub mod disk_register;
        pub mod disk_survey;
    }
    pub mod application {
        pub mod inventory;
    }
    pub mod infrastructure {
        pub mod probe;
    }
}

pub mod journal {
    pub mod domain {
        pub mod history;
        pub mod notification;
        pub mod operation_record;
    }
    pub mod application {
        pub mod journal;
    }
    pub mod infrastructure {
        pub mod webhook;
    }
}

pub mod confirmation {
    pub mod domain {
        pub mod confirmation_request;
        pub mod confirmed_operation;
        pub mod operation_record;
    }
    pub mod application {
        pub mod confirmation;
    }
    pub mod presentation {
        pub mod terminal;
    }
}

pub mod provisioning {
    pub mod domain {
        pub mod disk_initialization;
        pub mod shared;
        pub mod software_setup;
        pub mod storage_build;
        pub mod storage_layout;
        pub mod storage_pool;
    }
    pub mod application {
        pub mod build;
        pub mod initialize;
        pub mod pool;
        pub mod service;
        pub mod software;
    }
    pub mod infrastructure {
        pub mod disks;
        pub mod fstab;
        pub mod packages;
        pub mod snapraid_conf;
    }
}

pub mod entry {
    pub mod startup;
}
