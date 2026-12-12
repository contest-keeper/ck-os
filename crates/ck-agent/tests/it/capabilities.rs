use std::fs;

/// The marker `tools/build-image` greps for in the agent binary to give the stick the 576 MiB CKCONFIG layout
/// (offline docs). Changing it means changing the agent's `long_about` and the script together; these tests
/// fail if they drift.
const DOCS_MARKER: &str = "Unpacks signed archives (offline docs 1).";

#[test]
fn agent_binary_holds_the_docs_marker() {
    // The script runs `grep -aF` on the raw binary, so look for the contiguous bytes, not the wrapped --help text.
    let binary = fs::read(env!("CARGO_BIN_EXE_ck-agent")).expect("read ck-agent binary");
    let marker = DOCS_MARKER.as_bytes();
    assert!(
        binary.windows(marker.len()).any(|w| w == marker),
        "ck-agent no longer contains the docs marker tools/build-image looks for"
    );
}

#[test]
fn build_image_looks_for_the_same_marker() {
    let script = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tools/build-image"
    ))
    .expect("read tools/build-image");
    assert!(
        script.contains(&format!("grep -aFq '{DOCS_MARKER}'")),
        "tools/build-image no longer greps for the docs marker (also update the agent's long_about)"
    );
}
