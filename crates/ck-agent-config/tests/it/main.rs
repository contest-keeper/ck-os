mod apply;
mod branding;
mod config_partition;
// Uses Unix permissions and links: without the gate the whole test target fails to build on Windows.
#[cfg(unix)]
mod files;
mod hostile_input;
mod signed;
#[cfg(unix)]
mod usb_storage;
