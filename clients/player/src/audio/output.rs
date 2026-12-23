use super::State;
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, SampleFormat, SizedSample,
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc, Arc,
    },
    thread::sleep,
    time::Duration,
};
const PREBUFFER_SECONDS: u32 = 2;
type Frame = [f32; 2];
struct Source {
    rx: Consumer<Frame>,
    state: Arc<State>,
}

// Keep the non-Send cpal stream on its own thread for the session. Only the
// decoder changes on a seek or track transition. No locks on the render path.
pub struct Device {
    input: Producer<Source>,
    rate: u32,
    failed: Arc<AtomicBool>,
    _keep_alive: mpsc::Sender<()>,
}
impl Device {
    pub async fn open() -> Result<Self, ()> {
        let (ready, opened) = tokio::sync::oneshot::channel();
        let (keep, close) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((stream, device)) = connect(keep) else {
                return;
            };
            if ready.send(device).is_ok() {
                let _ = close.recv();
            }
            drop(stream);
        });
        tokio::time::timeout(Duration::from_secs(8), opened)
            .await
            .map_err(|_| tracing::error!("audio output open timed out"))?
            .map_err(|_| ())
    }
    pub fn mark_failed(&self) {
        self.failed.store(true, Relaxed);
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Relaxed)
    }
    pub(super) fn attach(&mut self, state: Arc<State>) -> Result<Output, ()> {
        let rate = self.rate;
        let (tx, rx) = RingBuffer::new((rate * (PREBUFFER_SECONDS + 1)) as usize);
        state.rate.store(rate, Relaxed);
        self.input
            .push(Source {
                rx,
                state: state.clone(),
            })
            .map_err(|_| tracing::error!("output callback not consuming sources"))?;
        Ok(Output {
            tx,
            state,
            rate,
            queued: 0,
            phase: 0,
            last: None,
        })
    }
}
fn connect(keep: mpsc::Sender<()>) -> Result<(cpal::Stream, Device), ()> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| tracing::error!("no default audio device"))?;
    tracing::info!(host=?host.id(),device=?device.name(),"cpal output");
    let supported = device
        .default_output_config()
        .map_err(|e| tracing::error!(%e,"cpal default config failed"))?;
    tracing::info!(?supported, "cpal output configuration");
    let config = supported.config();
    let (input, rx) = RingBuffer::new(16);
    let failed = Arc::new(AtomicBool::new(false));
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, rx, failed.clone()),
        SampleFormat::I16 => build::<i16>(&device, &config, rx, failed.clone()),
        SampleFormat::U16 => build::<u16>(&device, &config, rx, failed.clone()),
        SampleFormat::I32 => build::<i32>(&device, &config, rx, failed.clone()),
        other => {
            tracing::error!(?other, "unsupported device sample format");
            Err(())
        }
    }?;
    stream
        .play()
        .map_err(|e| tracing::error!(%e,"cpal stream start failed"))?;
    tracing::info!("output started");
    Ok((
        stream,
        Device {
            input,
            rate: config.sample_rate.0,
            failed,
            _keep_alive: keep,
        },
    ))
}
fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut input: Consumer<Source>,
    error: Arc<AtomicBool>,
) -> Result<cpal::Stream, ()> {
    let channels = config.channels as usize;
    let mut active = None;
    device
        .build_output_stream(
            config,
            move |samples: &mut [T], _| {
                while let Ok(source) = input.pop() {
                    active = Some(source);
                }
                let Some(Source { rx, state }) = active.as_mut() else {
                    samples.fill(T::from_sample(0.));
                    return;
                };
                let gain = f32::from_bits(state.gain.load(Relaxed));
                let muted = state.paused.load(Relaxed)
                    || state.stop.load(Relaxed)
                    || !state.ready.load(Relaxed);
                let mut played = 0;
                for frame in samples.chunks_mut(channels) {
                    let pair = if muted { None } else { rx.pop().ok() };
                    if pair.is_some() {
                        played += 1;
                    }
                    let [l, r] = pair.unwrap_or_default();
                    for (index, sample) in frame.iter_mut().enumerate() {
                        let value = match index {
                            0 if channels == 1 => (l + r) * 0.5,
                            0 => l,
                            1 => r,
                            _ => 0.,
                        };
                        *sample = T::from_sample(value * gain);
                    }
                }
                state.frames.fetch_add(played, Relaxed);
            },
            move |e| {
                tracing::error!(%e,"cpal stream error");
                error.store(true, Relaxed)
            },
            None,
        )
        .map_err(|e| tracing::error!(%e,?config,"cpal stream build failed"))
}

pub(super) struct Output {
    tx: Producer<Frame>,
    state: Arc<State>,
    rate: u32,
    queued: u64,
    phase: u64,
    last: Option<Frame>,
}
impl Output {
    fn check(&self) -> Result<(), ()> {
        if self.state.stop.load(Relaxed) || self.state.failed.load(Relaxed) {
            Err(())
        } else {
            Ok(())
        }
    }
    fn send(&mut self, pair: Frame) -> Result<(), ()> {
        while self.tx.push(pair).is_err() {
            self.check()?;
            sleep(Duration::from_millis(4));
        }
        self.queued += 1;
        if self.queued == u64::from(self.rate) * u64::from(PREBUFFER_SECONDS) {
            tracing::debug!(frames = self.queued, "prebuffer ready");
            self.state.ready.store(true, Relaxed);
        }
        Ok(())
    }
    pub fn write(&mut self, pcm: &[f32], channels: usize, rate: u32) -> Result<(), ()> {
        self.check()?;
        if rate == 0 || channels == 0 {
            return Err(());
        }
        for frame in pcm.chunks_exact(channels) {
            let next = [frame[0], frame.get(1).copied().unwrap_or(frame[0])];
            if rate == self.rate {
                self.send(next)?;
                continue;
            }
            let Some(last) = self.last.replace(next) else {
                continue;
            };
            while self.phase < u64::from(self.rate) {
                let t = self.phase as f32 / self.rate as f32;
                self.send([
                    last[0] + t * (next[0] - last[0]),
                    last[1] + t * (next[1] - last[1]),
                ])?;
                self.phase += u64::from(rate);
            }
            self.phase -= u64::from(self.rate);
        }
        Ok(())
    }
    pub fn finish(self) -> Result<(), ()> {
        if self.queued == 0 {
            return Err(());
        }
        self.state.ready.store(true, Relaxed);
        while self.state.frames.load(Relaxed) < self.queued {
            self.check()?;
            sleep(Duration::from_millis(5));
        }
        sleep(Duration::from_millis(45));
        Ok(())
    }
}
