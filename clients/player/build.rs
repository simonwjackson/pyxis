// Compiles the UI. PYXIS_UI_MAIN points at another copy of ui/main.slint (the mirrored
// one on the viewer host); with SLINT_LIVE_PREVIEW=1 at build time and the
// `slint/live-preview` feature, the app watches that file and reloads on save.
fn main() {
    println!("cargo:rerun-if-env-changed=PYXIS_UI_MAIN");
    println!("cargo:rerun-if-env-changed=SLINT_LIVE_PREVIEW");
    let main = std::env::var("PYXIS_UI_MAIN").unwrap_or_else(|_| "ui/main.slint".into());
    slint_build::compile(main).expect("compile ui/main.slint");
}
