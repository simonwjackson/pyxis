//! How much of the window the shell's own bars cover, as the compositor reports it.
//!
//! A phone shell keeps an ordinary window below its status bar: the size it configures is
//! already smaller than the screen, so the top needs no inset. The window does reach the
//! bottom of the screen, under the home pill. Denial reports that strip through
//! `denial_system_insets_v1` (protocol/denial-insets-v1.xml, version 3), in the window's own
//! logical pixels, for this window as it stands: 0 on a monitor, full screen, or with the
//! keyboard under it. A compositor without the protocol has no bars over windows: 0.
use crate::AppWindow;
use slint::{
    winit_030::{
        winit::raw_window_handle::{
            HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
        },
        EventResult, WinitWindowAccessor,
    },
    ComponentHandle,
};
use std::mem::ManuallyDrop;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::{
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_registry::WlRegistry, wl_surface::WlSurface},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};

#[cfg(test)]
#[path = "insets_tests.rs"]
mod tests;

mod protocol {
    #![allow(
        non_camel_case_types,
        non_upper_case_globals,
        unused_imports,
        clippy::all
    )]
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocol/denial-insets-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocol/denial-insets-v1.xml");
}
use protocol::{
    denial_insets_manager_v1::DenialInsetsManagerV1,
    denial_system_insets_v1::{self, DenialSystemInsetsV1},
};

type Error = Box<dyn std::error::Error>;

/// The last height the compositor reported for one surface's bottom edge.
#[derive(Default)]
struct Reported {
    bottom: u32,
}

/// One surface's insets, on an event queue of its own.
struct Insets {
    queue: EventQueue<Reported>,
    reported: Reported,
}

impl Insets {
    /// Ask about `surface` and wait for the first answer, so the first frame has it.
    fn ask(connection: &Connection, surface: &WlSurface) -> Result<Self, Error> {
        let (globals, mut queue) = registry_queue_init::<Reported>(connection)?;
        let handle = queue.handle();
        // Version 3 is the first that reports these heights.
        let manager: DenialInsetsManagerV1 = globals.bind(&handle, 3..=3, ())?;
        manager.get_system_insets(surface, &handle, ());
        let mut reported = Reported::default();
        queue.roundtrip(&mut reported)?;
        Ok(Self { queue, reported })
    }

    /// Take in what the window's own event loop has read from the connection since.
    fn bottom(&mut self) -> u32 {
        if let Err(error) = self.queue.dispatch_pending(&mut self.reported) {
            tracing::debug!(%error, "window insets");
        }
        self.reported.bottom
    }
}

impl Dispatch<DenialSystemInsetsV1, ()> for Reported {
    fn event(
        state: &mut Self,
        _: &DenialSystemInsetsV1,
        event: denial_system_insets_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // `top` is the status bar over a window that asked to lie under it. This one did not.
        let denial_system_insets_v1::Event::Insets { top: _, bottom } = event;
        state.bottom = bottom;
    }
}
impl Dispatch<DenialInsetsManagerV1, ()> for Reported {
    fn event(
        _: &mut Self,
        _: &DenialInsetsManagerV1,
        event: <DenialInsetsManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {}
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for Reported {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The window's surface on the connection winit opened; `None` on X11.
///
/// # Safety
/// The connection must stay open for as long as the returned handles are used.
unsafe fn surface(
    window: &(impl HasDisplayHandle + HasWindowHandle),
) -> Result<Option<(Connection, WlSurface)>, Error> {
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) = (
        window.display_handle()?.as_raw(),
        window.window_handle()?.as_raw(),
    ) else {
        return Ok(None);
    };
    let backend = Backend::from_foreign_display(display.display.as_ptr().cast());
    let connection = Connection::from_backend(backend);
    let id = ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast())?;
    let surface = WlSurface::from_id(&connection, id)?;
    Ok(Some((connection, surface)))
}

/// Keep the window's bottom inset at what the compositor reports, from its first frame on.
pub fn follow(app: &AppWindow) -> Result<(), slint::EventLoopError> {
    let weak = app.as_weak();
    slint::spawn_local(async move {
        let Some(app) = weak.upgrade() else { return };
        // Held only while asking: a window still referenced would stay on screen once closed.
        let window = match app.window().winit_window().await {
            Ok(window) => window,
            Err(error) => return tracing::debug!(%error, "no window to ask insets for"),
        };
        // SAFETY: the window is alive here, and its event loop, which owns the connection,
        // runs for as long as the window events below arrive.
        let asked = match unsafe { surface(&*window) } {
            Ok(Some((connection, surface))) => Insets::ask(&connection, &surface),
            Ok(None) => return,
            Err(error) => Err(error),
        };
        drop(window);
        // Never dropped: winit closes the connection in its own time, and freeing a queue
        // after that would touch freed memory. There is one window, so one queue, per run.
        let mut insets = match asked {
            Ok(insets) => ManuallyDrop::new(insets),
            Err(error) => return tracing::info!(%error, "the compositor reports no insets"),
        };
        let mut shown = insets.bottom();
        tracing::info!(bottom = shown, "window insets");
        app.set_bottom_inset(shown as f32);
        // The event loop reads the connection for every queue, and a change of insets comes
        // with a new size or focus, so the window's own events are the time to look.
        let weak = app.as_weak();
        app.window().on_winit_window_event(move |_, _| {
            let bottom = insets.bottom();
            if bottom != shown {
                shown = bottom;
                tracing::info!(bottom, "window insets");
                if let Some(app) = weak.upgrade() {
                    app.set_bottom_inset(bottom as f32);
                }
            }
            EventResult::Propagate
        });
    })
    .map(drop)
}
