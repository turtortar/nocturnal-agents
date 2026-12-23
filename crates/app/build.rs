//! Link the compiled icon resource (assets/app.rc, made with the Windows SDK's rc.exe) into nocturnal-agents.exe. No build dependency needed: MSVC's linker takes .res files.
fn main() {
    let res = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("app.res");
    println!("cargo:rerun-if-changed=assets/app.res");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() && res.is_file() {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
