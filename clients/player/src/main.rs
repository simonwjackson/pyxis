//! Pyxis player.
mod adapters;
mod audio;
mod bridge;
mod core;
mod fixtures;
mod playback;
mod taps;

slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = AppWindow::new()?;
    let preview = std::env::args().any(|arg| arg == "--fixtures");
    let runtime = tokio::runtime::Runtime::new()?;
    bridge::install(&app, &runtime, preview);
    let _clock = preview.then(|| fixtures::install(&app));
    let _taps = taps::scripted_taps(&app);
    app.run()?;
    Ok(())
}
