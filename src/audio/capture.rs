use super::{Chunk, Chunker};
use crate::event::Events;
use anyhow::{Context, Result, bail};
use cpal::{FromSample, Sample, SizedSample, traits::{DeviceTrait, HostTrait, StreamTrait}};
use std::time::Duration;
use tokio::sync::mpsc;

/// Owns an active capture stream until the session stops. Opening the default
/// output as input uses system loopback; opening the default input uses the mic.
pub struct Loopback {
    _stream: cpal::Stream,
    pub device: String,
}

impl Loopback {
    pub fn start(tx: mpsc::UnboundedSender<Chunk>, events: Events) -> Result<Self> {
        let device = cpal::default_host().default_output_device()
            .context("no default output device")?;
        let supported = device.default_output_config()?;
        Self::open(device, supported, tx, events)
    }

    pub fn microphone(tx: mpsc::UnboundedSender<Chunk>, events: Events) -> Result<Self> {
        let device = cpal::default_host().default_input_device()
            .context("no default microphone")?;
        let supported = device.default_input_config()?;
        Self::open(device, supported, tx, events)
            .context("could not open microphone; check microphone permissions and default input")
    }

    fn open(device: cpal::Device, supported: cpal::SupportedStreamConfig,
            tx: mpsc::UnboundedSender<Chunk>, events: Events) -> Result<Self> {
        let name = device.description().map_or_else(|_| "default audio device".into(), |d| d.to_string());
        let config = supported.config();
        crate::diagnostics::log(format_args!(
            "[xuan] Audio device: {name}; {} Hz, {} channels, {:?}",
            config.sample_rate, config.channels, supported.sample_format()
        ));
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => capture::<f32>(&device, config, tx, events)?,
            cpal::SampleFormat::I16 => capture::<i16>(&device, config, tx, events)?,
            cpal::SampleFormat::U16 => capture::<u16>(&device, config, tx, events)?,
            format => bail!("{name} uses unsupported sample format {format:?}"),
        };
        stream.play()?;
        Ok(Self { _stream: stream, device: name })
    }
}

fn capture<T: SizedSample + Sample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    tx: mpsc::UnboundedSender<Chunk>,
    events: Events,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let mut chunker = Chunker::new(config.sample_rate);
    // Audio callbacks only resample and enqueue fixed-size chunks.
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            for frame in data.chunks_exact(channels) {
                let mono = frame.iter().map(|&sample| sample.to_sample::<f32>()).sum::<f32>() / channels as f32;
                chunker.push(mono, |chunk| {
                    let _ = tx.send(*chunk);
                });
            }
        },
        move |e| events.error(format!("Audio capture error: {e}")),
        Some(Duration::from_secs(5)),
    )?)
}
