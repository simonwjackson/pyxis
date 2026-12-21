use super::State;
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, SampleFormat, SizedSample,
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    sync::{atomic::Ordering::Relaxed, Arc},
    thread::sleep,
    time::Duration,
};
type Frame = [f32; 2];
pub(super) struct Output {
    stream: cpal::Stream,
    tx: Producer<Frame>,
    state: Arc<State>,
    rate: u32,
    queued: u64,
    phase: u64,
    last: Option<Frame>,
    started: bool,
}
fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut rx: Consumer<Frame>,
    state: Arc<State>,
) -> Result<cpal::Stream, ()> {
    let error = state.clone();
    let channels = config.channels as usize;
    device
        .build_output_stream(
            config,
            move |samples: &mut [T], _| {
                let gain = f32::from_bits(state.gain.load(Relaxed));
                let muted = state.paused.load(Relaxed) || state.stop.load(Relaxed);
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
            move |e| {tracing::error!(%e,"cpal stream error");error.failed.store(true, Relaxed)},
            None,
        )
        .map_err(|e|tracing::error!(%e,?config,"cpal stream build failed"))
}
impl Output {
    pub fn new(state: Arc<State>) -> Result<Self, ()> {
        let host=cpal::default_host();
        let device=host.default_output_device().ok_or_else(||tracing::error!("no default audio device"))?;
        tracing::info!(host=?host.id(),device=?device.name(),"cpal output");
        let supported = device.default_output_config().map_err(|e|tracing::error!(%e,"cpal default config failed"))?;
        tracing::info!(?supported,"cpal output configuration");
        let config = supported.config();
        let rate = config.sample_rate.0;
        state.rate.store(rate, Relaxed);
        let (tx, rx) = RingBuffer::new(rate as usize);
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &config, rx, state.clone()),
            SampleFormat::I16 => build::<i16>(&device, &config, rx, state.clone()),
            SampleFormat::I32 => build::<i32>(&device, &config, rx, state.clone()),
            SampleFormat::U16 => build::<u16>(&device, &config, rx, state.clone()),
            _ => Err(()),
        }?;
        Ok(Self {
            stream,
            tx,
            state,
            rate,
            queued: 0,
            phase: 0,
            last: None,
            started: false,
        })
    }
    fn check(&self) -> Result<(), ()> {
        if self.state.stop.load(Relaxed) || self.state.failed.load(Relaxed) {
            Err(())
        } else {
            Ok(())
        }
    }
    fn play(&mut self) -> Result<(), ()> {
        if !self.started {
            self.stream.play().map_err(|e|tracing::error!(%e,"cpal stream start failed"))?;
            self.started = true;
        }
        Ok(())
    }
    fn send(&mut self, pair: Frame) -> Result<(), ()> {
        while self.tx.push(pair).is_err() {
            self.check()?;
            sleep(Duration::from_millis(4));
        }
        self.queued += 1;
        if !self.started && self.queued >= u64::from(self.rate) / 8 {
            self.play()?;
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
    pub fn finish(mut self) -> Result<(), ()> {
        if self.queued == 0 {
            return Err(());
        }
        self.play()?;
        while self.state.frames.load(Relaxed) < self.queued {
            self.check()?;
            sleep(Duration::from_millis(5));
        }
        sleep(Duration::from_millis(45));
        Ok(())
    }
}
