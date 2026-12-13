//! Audio in: anything we capture is turned into 16 kHz mono PCM in fixed 50 ms chunks.

mod capture;
mod wav;

pub use capture::Loopback;
pub use wav::play as play_wav;

pub const SAMPLE_RATE: u32 = 16_000;
pub const CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 20;

/// A fixed-size chunk travels through channels by value: no heap allocation per chunk.
pub type Chunk = [i16; CHUNK_SAMPLES];

/// Downmixed samples in, 16 kHz chunks out. Downsamples with a box filter
/// (the mean of each input window), which also takes the edge off aliasing.
pub struct Chunker {
    input_rate: u32,
    /// Integer phase (output rate added per input sample): exact over any length, no drift.
    phase: u32,
    sum: f32,
    count: u32,
    chunk: Chunk,
    len: usize,
}

impl Chunker {
    pub fn new(input_rate: u32) -> Self {
        Self {
            input_rate,
            phase: 0,
            sum: 0.0,
            count: 0,
            chunk: [0; CHUNK_SAMPLES],
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, sample: f32, mut emit: impl FnMut(&Chunk)) {
        self.sum += sample;
        self.count += 1;
        self.phase += SAMPLE_RATE;
        if self.phase < self.input_rate {
            return;
        }
        self.phase -= self.input_rate;
        let mean = (self.sum / self.count as f32).clamp(-1.0, 1.0);
        self.sum = 0.0;
        self.count = 0;
        self.chunk[self.len] = (mean * f32::from(i16::MAX)) as i16;
        self.len += 1;
        if self.len == CHUNK_SAMPLES {
            self.len = 0;
            emit(&self.chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input_rate: u32, seconds: usize, sample: impl Fn(usize) -> f32) -> Vec<Chunk> {
        let mut chunker = Chunker::new(input_rate);
        let mut out = Vec::new();
        for i in 0..input_rate as usize * seconds {
            chunker.push(sample(i), |c| out.push(*c));
        }
        out
    }

    #[test]
    fn one_second_at_any_rate_is_twenty_chunks() {
        for rate in [16_000, 44_100, 48_000] {
            assert_eq!(run(rate, 1, |_| 0.0).len(), 20, "{rate} Hz");
        }
    }

    #[test]
    fn downsampling_keeps_level_and_clamps() {
        let chunks = run(48_000, 1, |_| 0.5);
        assert!(chunks.iter().flatten().all(|&s| (s - i16::MAX / 2).abs() <= 1));
        let clipped = run(48_000, 1, |_| 3.0);
        assert!(clipped.iter().flatten().all(|&s| s == i16::MAX));
    }

    #[test]
    fn box_filter_cancels_a_tone_above_nyquist() {
        // 16 kHz at a 48 kHz input sits exactly on the averaging window: it must vanish, not alias.
        let chunks = run(48_000, 1, |i| [1.0, -0.5, -0.5][i % 3]);
        assert!(chunks.iter().flatten().all(|&s| s.abs() <= 1));
    }
}
