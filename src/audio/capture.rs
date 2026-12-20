use super::{Chunk, Chunker};
use crate::event::Events;
use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::time::Duration;
use tokio::sync::mpsc;

/// Records what the Mac is playing on its default output (headphones or speakers).
/// On macOS 14.6+, opening an input stream on an output-only device makes cpal
/// set up a Core Audio process tap. Capture stops when this is dropped.
pub struct Loopback {
    _stream: cpal::Stream,
    pub device: String,
}

impl Loopback {
    pub fn start(tx: mpsc::UnboundedSender<Chunk>, events: Events) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("no default output device")?;
        let name = device.description().map_or_else(|_| "default output".into(), |d| d.to_string());
        let supported = device.default_output_config()?;
        if supported.sample_format() != cpal::SampleFormat::F32 {
            bail!("{name} uses {:?} samples; only f32 is supported", supported.sample_format());
        }
        let config = supported.config();
        crate::diagnostics::log(format_args!(
            "[xuan] Audio device: {name}; {} Hz, {} channels, {:?}",
            config.sample_rate, config.channels, supported.sample_format()
        ));
        let channels = usize::from(config.channels);
        let mut chunker = Chunker::new(config.sample_rate);

        // Runs on Core Audio's real-time thread: chunks are fixed arrays and the send never blocks.
        let on_data = move |data: &[f32], _: &cpal::InputCallbackInfo| {
            for frame in data.chunks_exact(channels) {
                let mono = frame.iter().sum::<f32>() / channels as f32;
                chunker.push(mono, |chunk| {
                    let _ = tx.send(*chunk);
                });
            }
        };
        let stream = device.build_input_stream(
            config,
            on_data,
            move |e| events.error(format!("Audio capture error: {e}")),
            Some(Duration::from_secs(5)),
        )?;
        stream.play()?;
        Ok(Self { _stream: stream, device: name })
    }
}
