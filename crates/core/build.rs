//! Rebuild the core when Agent Archy's skills change: `brain_export` builds them into the binary
//! with `include_dir!`, which cargo does not track by itself.

fn main() {
    println!("cargo:rerun-if-changed=../../services/thinker-claude/archy-plugin/skills");
    println!("cargo:rerun-if-changed=build.rs");
}
