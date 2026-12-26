// Embeds the UAC (requireAdministrator) + Common-Controls v6 + PerMonitorV2 manifest
// into T-BAR.exe. Only runs when building ON Windows FOR Windows.
fn main() {
    println!("cargo:rerun-if-changed=tbar.rc");
    println!("cargo:rerun-if-changed=tbar.manifest");
    println!("cargo:rerun-if-changed=tbar.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            embed_resource::compile("tbar.rc", embed_resource::NONE)
                .manifest_required()
                .expect("failed to embed tbar.manifest (is the Windows SDK / MSVC build tools installed?)");
        }
    }
}
