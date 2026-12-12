//! Gives the Windows executable its icon.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows");
    #[cfg(windows)]
    embed_resource::compile("../../packaging/windows/arumu.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("the icon resource");
}
