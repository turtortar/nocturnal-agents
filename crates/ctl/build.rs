//! Link the compiled icon and version (assets/ctl.rc, made with the Windows SDK's rc.exe) into nocturnal-agents-ctl.exe. No build dependency needed: MSVC's linker takes .res files.
fn main() {
    let res = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("ctl.res");
    println!("cargo:rerun-if-changed=assets/ctl.res");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() && res.is_file() {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
