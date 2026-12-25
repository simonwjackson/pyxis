//! The insets against a real Wayland server that speaks Denial's protocol, and the window's
//! layout around them.
use super::Insets;
use crate::AppWindow;
use shell::Shell;
use slint::{
    platform::{
        set_platform,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        update_timers_and_animations, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    },
    ComponentHandle, LogicalPosition, PhysicalSize, PlatformError,
};
use std::{cell::Cell, rc::Rc, time::Duration};

#[test]
fn the_home_pill_is_the_bottom_inset_and_the_status_bar_is_not_ours() {
    // What asama's Denial 0.7.10 answers for a window it already placed under the status bar.
    let shell = Shell::start(Some(3), (48, 24));
    let mut insets = Insets::ask(&shell.connection, &shell.surface()).unwrap();
    assert_eq!(insets.bottom(), 24);
}

#[test]
fn a_change_is_seen_once_the_window_reads_the_connection() {
    let shell = Shell::start(Some(3), (48, 24));
    let mut insets = Insets::ask(&shell.connection, &shell.surface()).unwrap();
    // Full screen, or the keyboard under the window, then back.
    for bottom in [0, 24, 27] {
        shell.report((48, bottom));
        shell.connection.roundtrip().unwrap();
        assert_eq!(insets.bottom(), bottom);
    }
}

#[test]
fn a_compositor_that_reports_no_insets_is_refused() {
    // A desktop without the protocol, and a Denial from before it reported these heights.
    for version in [None, Some(2)] {
        let shell = Shell::start(version, (48, 24));
        assert!(Insets::ask(&shell.connection, &shell.surface()).is_err());
    }
}

/// The software renderer with no screen, on a clock the test moves.
struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

/// Whether a tap `up` above the window's bottom edge, at `x`, leaves Home.
fn leaves_home(app: &AppWindow, clock: &Cell<Duration>, x: f32, up: u32) -> bool {
    app.set_screen("home".into());
    // Let a page that is sliding away finish.
    for _ in 0..2 {
        clock.set(clock.get() + Duration::from_secs(1));
        update_timers_and_animations();
    }
    let height = app.window().size().height as f32;
    let position = LogicalPosition::new(x, height - up as f32 + 0.5);
    let button = PointerEventButton::Left;
    app.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    app.get_screen() != "home"
}

#[test]
fn controls_stay_above_the_reported_strip_and_no_window_shape_invents_one() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::ZERO));
    set_platform(Box::new(Headless {
        window: window.clone(),
        clock: clock.clone(),
    }))
    .unwrap();
    let app = AppWindow::new().unwrap();
    app.set_fixtures(true);
    app.show().unwrap();
    // asama upright (tabs), asama on its side (one bar), and a narrow desktop window. The
    // taps go down through the second tab, or through the track in the bar.
    for (w, h, x) in [(486, 1027, 146.), (1075, 438, 100.), (420, 860, 126.)] {
        window.set_size(PhysicalSize::new(w, h));
        for inset in [0, 24, 27] {
            app.set_bottom_inset(inset as f32);
            for up in 1..=inset + 60 {
                assert_eq!(
                    leaves_home(&app, &clock, x, up),
                    up > inset,
                    "{w}x{h}, inset {inset}: a tap {up} above the edge"
                );
            }
        }
    }
}

/// A small compositor: surfaces and `denial_insets_manager_v1`, over a socket pair.
mod shell {
    use std::{os::unix::net::UnixStream, sync::mpsc, sync::Arc, thread, time::Duration};
    use wayland_client::{
        delegate_noop,
        globals::{registry_queue_init, GlobalListContents},
        protocol::{wl_compositor, wl_registry, wl_surface},
        Connection, QueueHandle,
    };
    use wayland_server::{
        protocol::{wl_compositor as compositor, wl_surface as server_surface},
        Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New,
    };

    mod protocol {
        #![allow(
            non_camel_case_types,
            non_upper_case_globals,
            unused_imports,
            dead_code,
            clippy::all
        )]
        use wayland_server;
        use wayland_server::protocol::*;
        pub mod __interfaces {
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocol/denial-insets-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocol/denial-insets-v1.xml");
    }
    use protocol::{
        denial_insets_manager_v1::{self as manager, DenialInsetsManagerV1},
        denial_keyboard_inset_v1::{self as keyboard, DenialKeyboardInsetV1},
        denial_system_insets_v1::{self as system, DenialSystemInsetsV1},
    };

    type Heights = (u32, u32);

    pub struct Shell {
        pub connection: Connection,
        report: mpsc::Sender<(Heights, mpsc::Sender<()>)>,
    }

    impl Shell {
        /// A compositor that offers `version` of the protocol, or none, and reports `heights`.
        pub fn start(version: Option<u32>, heights: Heights) -> Self {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let (report, reports) = mpsc::channel();
            thread::spawn(move || serve(theirs, version, heights, reports));
            let connection = Connection::from_socket(ours).unwrap();
            Self { connection, report }
        }

        pub fn surface(&self) -> wl_surface::WlSurface {
            let (globals, queue) = registry_queue_init::<Window>(&self.connection).unwrap();
            let handle = queue.handle();
            let compositor: wl_compositor::WlCompositor = globals.bind(&handle, 1..=1, ()).unwrap();
            compositor.create_surface(&handle, ())
        }

        /// Report new heights; returns once they are on the wire.
        pub fn report(&self, heights: Heights) {
            let (done, sent) = mpsc::channel();
            self.report.send((heights, done)).unwrap();
            sent.recv().unwrap();
        }
    }

    struct Window;
    delegate_noop!(Window: ignore wl_compositor::WlCompositor);
    delegate_noop!(Window: ignore wl_surface::WlSurface);
    impl wayland_client::Dispatch<wl_registry::WlRegistry, GlobalListContents> for Window {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    struct Server {
        heights: Heights,
        objects: Vec<DenialSystemInsetsV1>,
    }

    /// Runs until the test drops its `Shell`.
    fn serve(
        client: UnixStream,
        version: Option<u32>,
        heights: Heights,
        reports: mpsc::Receiver<(Heights, mpsc::Sender<()>)>,
    ) {
        let mut display = Display::<Server>::new().unwrap();
        let mut handle = display.handle();
        handle.create_global::<Server, compositor::WlCompositor, _>(1, ());
        if let Some(version) = version {
            handle.create_global::<Server, DenialInsetsManagerV1, _>(version, ());
        }
        handle.insert_client(client, Arc::new(())).unwrap();
        let mut server = Server {
            heights,
            objects: Vec::new(),
        };
        loop {
            display.dispatch_clients(&mut server).unwrap();
            let done = match reports.recv_timeout(Duration::from_millis(1)) {
                Ok((heights, done)) => {
                    server.heights = heights;
                    for object in &server.objects {
                        object.insets(heights.0, heights.1);
                    }
                    Some(done)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            display.flush_clients().unwrap();
            if let Some(done) = done {
                done.send(()).unwrap();
            }
        }
    }

    impl GlobalDispatch<compositor::WlCompositor, ()> for Server {
        fn bind(
            _: &mut Self,
            _: &DisplayHandle,
            _: &Client,
            new: New<compositor::WlCompositor>,
            _: &(),
            init: &mut DataInit<'_, Self>,
        ) {
            init.init(new, ());
        }
    }
    impl GlobalDispatch<DenialInsetsManagerV1, ()> for Server {
        fn bind(
            _: &mut Self,
            _: &DisplayHandle,
            _: &Client,
            new: New<DenialInsetsManagerV1>,
            _: &(),
            init: &mut DataInit<'_, Self>,
        ) {
            init.init(new, ());
        }
    }
    impl Dispatch<compositor::WlCompositor, ()> for Server {
        fn request(
            _: &mut Self,
            _: &Client,
            _: &compositor::WlCompositor,
            request: compositor::Request,
            _: &(),
            _: &DisplayHandle,
            init: &mut DataInit<'_, Self>,
        ) {
            if let compositor::Request::CreateSurface { id } = request {
                init.init(id, ());
            }
        }
    }
    impl Dispatch<DenialInsetsManagerV1, ()> for Server {
        fn request(
            server: &mut Self,
            _: &Client,
            _: &DenialInsetsManagerV1,
            request: manager::Request,
            _: &(),
            _: &DisplayHandle,
            init: &mut DataInit<'_, Self>,
        ) {
            if let manager::Request::GetSystemInsets { id, surface: _ } = request {
                let object = init.init(id, ());
                object.insets(server.heights.0, server.heights.1);
                server.objects.push(object);
            }
        }
    }
    macro_rules! no_requests {
        ($($object:ty, $request:ty);+) => {$(
            impl Dispatch<$object, ()> for Server {
                fn request(
                    _: &mut Self,
                    _: &Client,
                    _: &$object,
                    _: $request,
                    _: &(),
                    _: &DisplayHandle,
                    _: &mut DataInit<'_, Self>,
                ) {
                }
            }
        )+};
    }
    no_requests!(
        server_surface::WlSurface, server_surface::Request;
        DenialKeyboardInsetV1, keyboard::Request;
        DenialSystemInsetsV1, system::Request
    );
}
