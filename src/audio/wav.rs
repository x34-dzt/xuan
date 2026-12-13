use super::{CHUNK_SAMPLES, Chunk, Chunker, SAMPLE_RATE};
use anyhow::{Result, bail};
use std::{path::Path, time::Duration};
use tokio::{
    fs::File,
    io::{AsyncReadExt, BufReader},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

/// Test source: streams a 16-bit PCM WAV at real-time speed, as if it were playing.
/// Reads 50 ms at a time, so memory use doesn't depend on the file's length.
pub async fn play(path: &Path, tx: mpsc::UnboundedSender<Chunk>, cancel: CancellationToken) -> Result<()> {
    let mut file = BufReader::new(File::open(path).await?);
    let (channels, rate) = read_header(&mut file).await?;
    let mut chunker = Chunker::new(rate);
    let frame_bytes = 2 * channels;
    let frames_per_tick = (rate / 20) as usize;
    let mut buf = vec![0u8; frame_bytes * frames_per_tick];
    let mut ticker = tokio::time::interval(Duration::from_millis(50));

    loop {
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            _ = ticker.tick() => {}
        }
        let n = read_up_to(&mut file, &mut buf).await?;
        if n == 0 {
            break;
        }
        for frame in buf[..n - n % frame_bytes].chunks_exact(frame_bytes) {
            let mono = frame
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&b| f32::from(i16::from_le_bytes(b)))
                .sum::<f32>()
                / (channels as f32 * f32::from(i16::MAX));
            chunker.push(mono, |c| {
                let _ = tx.send(*c);
            });
        }
    }
    // Trailing silence gives the server's voice detection a pause to commit the last sentence.
    for _ in 0..(SAMPLE_RATE as usize / CHUNK_SAMPLES) {
        ticker.tick().await;
        let _ = tx.send([0; CHUNK_SAMPLES]);
    }
    Ok(())
}

async fn read_header(file: &mut BufReader<File>) -> Result<(usize, u32)> {
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff).await?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        bail!("not a WAV file");
    }
    let mut format = None;
    loop {
        let mut head = [0u8; 8];
        file.read_exact(&mut head).await?;
        let size = u32::from_le_bytes(head[4..].try_into()?) as usize;
        match &head[..4] {
            b"fmt " => {
                let mut fmt = vec![0u8; size + (size & 1)];
                file.read_exact(&mut fmt).await?;
                let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                if bits != 16 {
                    bail!("only 16-bit PCM WAV is supported (got {bits}-bit)");
                }
                let channels = usize::from(u16::from_le_bytes([fmt[2], fmt[3]]));
                format = Some((channels, u32::from_le_bytes(fmt[4..8].try_into()?)));
            }
            b"data" => return format.ok_or_else(|| anyhow::anyhow!("WAV has no fmt chunk")),
            _ => {
                tokio::io::copy(&mut (&mut *file).take((size + (size & 1)) as u64), &mut tokio::io::sink()).await?;
            }
        }
    }
}

async fn read_up_to(file: &mut BufReader<File>, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]).await? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + 12 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVE");
        // An unknown chunk with an odd size, to check padding is skipped.
        b.extend_from_slice(b"LIST");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 0]);
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        b.extend_from_slice(&(channels * 2).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        b
    }

    #[tokio::test(start_paused = true)]
    async fn plays_stereo_44k_as_16k_mono_chunks() {
        let dir = std::env::temp_dir().join(format!("xuan-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stereo.wav");
        // 1 s of stereo where left + right average to 8000.
        let samples: Vec<i16> = (0..44_100).flat_map(|_| [6000, 10_000]).collect();
        std::fs::write(&path, wav(2, 44_100, &samples)).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        play(&path, tx, CancellationToken::new()).await.unwrap();
        let mut chunks = Vec::new();
        while let Ok(c) = rx.try_recv() {
            chunks.push(c);
        }
        let speech = &chunks[..20];
        assert!(speech.iter().flatten().all(|&s| (s - 8000).abs() <= 2));
        assert_eq!(chunks.len(), 20 + 20, "1 s of audio plus 1 s of trailing silence");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn rejects_non_wav() {
        let path = std::env::temp_dir().join(format!("xuan-bad-{}.wav", std::process::id()));
        std::fs::write(&path, b"definitely not a wav file").unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        assert!(play(&path, tx, CancellationToken::new()).await.is_err());
        std::fs::remove_file(path).unwrap();
    }
}
