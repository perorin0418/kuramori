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
        pub mod memo;
        pub mod mounts;
        pub mod store;
        pub mod system;
    }
    pub mod presentation {
        pub mod guard;
        pub mod html;
        pub mod jobs;
        pub mod screen;
        pub mod web;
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
        pub mod device_names;
        pub mod probe;
    }
    pub mod presentation {
        pub mod survey;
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
    pub mod presentation {
        pub mod history;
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
        pub mod panel;
        pub mod terminal;
    }
}

pub mod provisioning {
    pub mod domain {
        pub mod disk_initialization;
        pub mod layout_change;
        pub mod shared;
        pub mod software_setup;
        pub mod storage_build;
        pub mod storage_layout;
        pub mod storage_pool;
    }
    pub mod application {
        pub mod build;
        pub mod change;
        pub mod initialize;
        pub mod pool;
        pub mod service;
        pub mod software;
    }
    pub mod infrastructure {
        pub mod disks;
        pub mod evacuation;
        pub mod fstab;
        pub mod packages;
        pub mod snapraid_conf;
    }
    pub mod presentation {
        pub mod build;
        pub mod initialization;
        pub mod status;
    }
}

pub mod protection {
    pub mod domain {
        pub mod acknowledged_sign;
        pub mod change_limit;
        pub mod change_set;
        pub mod parity;
        pub mod protection_setup;
        pub mod scrub_run;
        pub mod shared;
        pub mod sync_hold;
        pub mod sync_run;
    }
    pub mod application {
        pub mod change_guard;
        pub mod health;
        pub mod hold;
        pub mod limits;
        pub mod parity_state;
        pub mod pass;
        pub mod purge;
        pub mod runner;
        pub mod service;
        pub mod trial;
    }
    pub mod infrastructure {
        pub mod settings;
        pub mod snapraid;
        pub mod system;
    }
    pub mod presentation {
        pub mod control;
        pub mod layout;
        pub mod status;
    }
}

pub mod recovery {
    pub mod domain {
        pub mod disk_replacement;
        pub mod recovery_run;
        pub mod shared;
        pub mod tolerance;
    }
    pub mod application {
        pub mod restore;
        pub mod replacement;
        pub mod tolerance;
        pub mod service;
    }
    pub mod infrastructure {
        pub mod rescue;
    }
    pub mod presentation {
        pub mod replacement;
        pub mod restore;
    }
}

pub mod sharing {
    pub mod domain {
        pub mod share_account;
        pub mod shared;
        pub mod shared_folder;
        pub mod trash_bin;
    }
    pub mod application {
        pub mod sharing;
        pub mod trash;
    }
    pub mod infrastructure {
        pub mod samba;
    }
    pub mod presentation {
        pub mod share;
    }
}

pub mod entry {
    pub mod command;
    pub mod server;
    pub mod startup;
    pub mod web;
}
