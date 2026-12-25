//! Pyxis player.
mod adapters;
mod audio;
mod bridge;
mod catalog;
mod core;
mod desktop;
mod fixtures;
mod logging;
mod playback;
mod taps;

slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Err(e) = logging::init() {
        eprintln!("Cannot open player.log: {e}");
    }
    let app = AppWindow::new()?;
    // Before the window is shown: the shell matches its launch to this window by app_id.
    slint::set_xdg_app_id(desktop::APP_ID)?;
    desktop::insets::follow(&app)?;
    let preview = std::env::args().any(|arg| arg == "--fixtures");
    let runtime = tokio::runtime::Runtime::new()?;
    bridge::install(&app, &runtime, preview);
    let _clock = preview.then(|| fixtures::install(&app));
    let _taps = taps::scripted_taps(&app);
    if let Err(error) = app.run() {
        tracing::error!(%error,"window event loop exited");
        return Err(error.into());
    }
    tracing::info!("window closed");
    Ok(())
}
