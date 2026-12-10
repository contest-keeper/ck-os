use std::fs;
use std::process::Command;

/// The marker `tools/build-image` greps for to give the stick the 576 MiB CKCONFIG layout (offline docs).
/// Changing it means changing the agent's `long_about` and the script together; this test fails if they drift.
const DOCS_MARKER: &str = "Unpacks signed archives (offline docs 1).";

#[test]
fn agent_help_advertises_the_docs_marker() {
    let out = Command::new(env!("CARGO_BIN_EXE_ck-agent"))
        .arg("--help")
        .output()
        .expect("run ck-agent --help");
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(
        help.contains(DOCS_MARKER),
        "ck-agent --help lost the build-image marker:\n{help}"
    );
}

#[test]
fn build_image_greps_for_the_same_marker() {
    let script = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tools/build-image"
    ))
    .expect("read tools/build-image");
    let grep = format!("grep -aFq '{DOCS_MARKER}'");
    assert!(
        script.contains(&grep),
        "tools/build-image no longer greps for the docs marker"
    );
}
