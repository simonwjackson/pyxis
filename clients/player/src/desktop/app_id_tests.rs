//! The window's app_id must be the id the player is installed under, set before the window is
//! shown. Without it Denial cannot match a launch to the window: it shows the window only when
//! its 15 s launch request times out.
use super::APP_ID;

#[test]
fn app_id_is_the_installed_desktop_id() {
    let manifest = include_str!("../../packaging/io.github.simonwjackson.Pyxis.yml");
    let declared = manifest
        .lines()
        .find_map(|line| line.strip_prefix("app-id:"))
        .map(str::trim);
    assert_eq!(declared, Some(APP_ID), "Flatpak app-id");
    let nix = include_str!("../../default.nix");
    assert!(
        nix.contains(&format!("appId = \"{APP_ID}\";")),
        "Nix desktop file id"
    );
}

#[test]
fn main_sets_the_app_id_before_the_window_is_shown() {
    let main = include_str!("../main.rs");
    let new = main
        .find("AppWindow::new()")
        .expect("main creates the window");
    let set = main
        .find("slint::set_xdg_app_id(desktop::APP_ID)")
        .expect("main sets the window app_id");
    let run = main.find("app.run()").expect("main runs the window");
    assert!(
        new < set && set < run,
        "the app_id is set once the platform exists and before the window is shown"
    );
}
