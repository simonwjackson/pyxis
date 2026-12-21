use crate::AppWindow;
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc, time::Duration};

pub fn scripted_taps(app: &AppWindow) -> Option<slint::Timer> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let spec = std::env::var("PYXIS_TAPS").ok()?;
    let points: Vec<(f32, f32)> = spec
        .split_whitespace()
        .filter_map(|p| {
            let (x, y) = p.split_once(',')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        })
        .collect();
    let w = app.as_weak();
    let step = Rc::new(RefCell::new(0usize));
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(700),
        move || {
            let Some(app) = w.upgrade() else { return };
            let mut i = step.borrow_mut();
            let Some(&(x, y)) = points.get(*i) else {
                eprintln!("taps: done after {}", *i);
                *i += 1;
                return;
            };
            let position = slint::LogicalPosition::new(x, y);
            let window = app.window();
            window.dispatch_event(WindowEvent::PointerMoved { position });
            window.dispatch_event(WindowEvent::PointerPressed {
                position,
                button: PointerEventButton::Left,
            });
            window.dispatch_event(WindowEvent::PointerReleased {
                position,
                button: PointerEventButton::Left,
            });
            window.dispatch_event(WindowEvent::PointerExited);
            eprintln!("taps: {} at {x},{y}", *i + 1);
            *i += 1;
        },
    );
    Some(timer)
}
