use super::{output::Output, State};
use crate::core::Stream;
use std::{
    io::ErrorKind,
    sync::{atomic::Ordering::Relaxed, Arc},
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CODEC_TYPE_NULL, CODEC_TYPE_OPUS},
    errors::Error,
    io::MediaSourceStream,
    probe::Hint,
};
use symphonia::default::{get_codecs, get_probe};

pub(super) fn run(
    source: Stream,
    start: u32,
    state: Arc<State>,
    mut output: Output,
) -> Result<(), ()> {
    let input = source
        .open(state.stop.clone())
        .map_err(|e| tracing::error!(%e,"decode setup or packet failed"))?;
    let stream = MediaSourceStream::new(input, Default::default());
    let mut format = get_probe()
        .format(
            &Hint::new(),
            stream,
            &Default::default(),
            &Default::default(),
        )
        .map_err(|e| tracing::error!(%e,"decode setup or packet failed"))?
        .format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(())?;
    let id = track.id;
    let params = &track.codec_params;
    tracing::debug!(codec=?params.codec,rate=?params.sample_rate,start,"decoder opened");
    let mut opus = None;
    let mut decoder = None;
    if params.codec == CODEC_TYPE_OPUS {
        opus = Some(
            opus::Decoder::new(48000, opus::Channels::Stereo)
                .map_err(|e| tracing::error!(%e,"decode setup or packet failed"))?,
        );
    } else {
        decoder = Some(
            get_codecs()
                .make(params, &Default::default())
                .map_err(|e| tracing::error!(%e,"decode setup or packet failed"))?,
        );
    }
    let mut opus_buf = vec![0f32; 5760 * 2];
    let mut remaining = None;
    loop {
        if state.stop.load(Relaxed) {
            return Err(());
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => {
                tracing::error!(%e,"packet read failed");
                return Err(());
            }
        };
        if packet.track_id() != id {
            continue;
        }
        let samples;
        let (pcm, channels, rate) = if let Some(decode) = opus.as_mut() {
            let n = decode
                .decode_float(&packet.data, &mut opus_buf, false)
                .map_err(|e| tracing::error!(%e,"decode setup or packet failed"))?;
            (&opus_buf[..2 * n], 2, 48000)
        } else {
            let audio = decoder
                .as_mut()
                .ok_or(())?
                .decode(&packet)
                .map_err(|e| tracing::error!(%e,"decode setup or packet failed"))?;
            let spec = *audio.spec();
            samples = {
                let mut s = SampleBuffer::<f32>::new(audio.capacity() as u64, spec);
                s.copy_interleaved_ref(audio);
                s
            };
            (samples.samples(), spec.channels.count(), spec.rate)
        };
        if channels == 0 {
            return Err(());
        }
        // Decode through the target even on non-seekable provider streams.
        let left = remaining.get_or_insert(start as u64 * rate as u64 / 1000);
        let skip = (*left).min((pcm.len() / channels) as u64);
        *left -= skip;
        output.write(&pcm[skip as usize * channels..], channels, rate)?;
    }
    output.finish()
}
