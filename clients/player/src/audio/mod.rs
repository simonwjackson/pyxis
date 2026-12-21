mod decode;
mod output;
use crate::core::Stream;
pub use output::Device;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    Arc,
};

#[derive(Default)]
struct State {
    stop: Arc<AtomicBool>,
    paused: AtomicBool,
    ready: AtomicBool,
    failed: AtomicBool,
    finished: AtomicBool,
    frames: AtomicU64,
    rate: AtomicU32,
    gain: AtomicU32,
}
pub struct Audio {
    state: Arc<State>,
    start: u32,
}
#[derive(PartialEq, Debug)]
pub enum Status {
    Running,
    Finished,
    Failed,
}
impl Audio {
    pub fn start(
        device: &mut Device,
        source: Stream,
        start: u32,
        volume: f32,
        paused: bool,
    ) -> Result<Self, ()> {
        let audio = Self {
            state: Arc::default(),
            start,
        };
        audio.pause(paused);
        audio.volume(volume);
        let state = audio.state.clone();
        let output = device.attach(state.clone())?;
        std::thread::spawn(move || {
            let result = decode::run(source, start, state.clone(), output);
            if result.is_err() {
                state.failed.store(true, Relaxed);
            } else {
                state.finished.store(true, Relaxed);
            }
        });
        Ok(audio)
    }
    pub fn pause(&self, value: bool) {
        self.state.paused.store(value, Relaxed);
    }
    pub fn volume(&self, value: f32) {
        self.state
            .gain
            .store(value.clamp(0., 1.).to_bits(), Relaxed);
    }
    pub fn elapsed(&self) -> u32 {
        millis(
            self.state.frames.load(Relaxed),
            self.state.rate.load(Relaxed),
        )
    }
    pub fn position(&self) -> u32 {
        self.start.saturating_add(self.elapsed())
    }
    pub fn status(&self) -> Status {
        if self.state.failed.load(Relaxed) {
            Status::Failed
        } else if self.state.finished.load(Relaxed) {
            Status::Finished
        } else {
            Status::Running
        }
    }
}
fn millis(frames: u64, rate: u32) -> u32 {
    (frames * 1000)
        .checked_div(u64::from(rate))
        .unwrap_or_default() as u32
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.state.stop.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_counts_device_frames_not_decoded_samples() {
        assert_eq!(millis(0, 0), 0);
        assert_eq!(millis(44100, 44100), 1000);
        assert_eq!(millis(6000, 48000), 125);
        let audio = Audio {
            state: Arc::default(),
            start: 3500,
        };
        audio.state.rate.store(48000, Relaxed);
        audio.state.frames.store(48000, Relaxed);
        audio.pause(true);
        assert_eq!(audio.position(), 4500);
        assert_eq!(audio.elapsed(), 1000);
    }
}
