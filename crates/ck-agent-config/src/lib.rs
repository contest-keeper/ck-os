//! Turns the admin's settings file into a configured contest machine at boot.
//!
//! Every path is resolved below a [`Root`]: `/` on the stick, a temporary folder in tests.

mod apply;
mod branding;
mod contest_window;
mod docs;
mod enrolment;
mod error;
mod files;
mod load;
mod root;
mod sites;
mod trust;
mod usb_storage;

pub use apply::write as write_atomic;
pub use apply::{
    BLOCK_BLUETOOTH, WIFI_CONNECTION, apply_basics, block_bluetooth_wanted,
    bluetooth_unblock_needed, bluetooth_unblock_pending, finish_bluetooth_unblock,
};
pub use branding::{
    apply_branding, computer_name, rename_machine, set_fallback_https, set_running_hostname,
};
pub use contest_window::{effective_contest_window, keep_contest_window, publish_countdown};
pub use docs::{apply_docs, clear_docs_cache, clear_docs_ready};
pub use enrolment::{PendingEnrolment, boot_secret_path, read_applied_config, read_boot_secret};
pub use error::Error;
pub use files::apply_files;
pub use load::{Loaded, blocking_problems, load, sha256_hex_reader};
pub use root::{Root, read_trimmed};
pub use sites::{
    applied_sites_sha256, apply_allowed_sites, apply_replacement, apply_saved_replacement, firewall,
};
pub use trust::{
    Booted, TRUST_MARKER, Trust, load_for_boot, load_last_good, mark_missing_if_recorded,
    write_refusal, write_trust,
};
pub use usb_storage::{BLOCK_USB_STORAGE, boot_usb_devices, usb_storage_blocked};
