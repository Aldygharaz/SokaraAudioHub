//! Pull-mode resampler for output callbacks (headphone monitor / Listen).
//!
//! The output device asks for `frames_out` samples per callback. A `SincFixedIn`
//! resampler only produces output after it has received a FULL input chunk (480
//! samples), so the callback must feed whole 480-sample chunks in a loop until
//! enough output exists. Never pad with zeros mid-stream: on a real underrun we
//! fade the last sample to zero over the missing span and count it.

use crate::drift::DriftController;
use crate::format::AudioRateConverter;
use rtrb::Consumer;

pub const CHUNK: usize = 480;

pub struct PullResampler {
    conv: AudioRateConverter,
    fifo: Vec<f32>,
    in_chunk: [f32; CHUNK],
    drift: DriftController,
    cb_counter: u64,
    last_sample: f32,
    dev_rate: u32,
    target_set: bool,
    pub underrun_samples: u64,
}

impl PullResampler {
    pub fn new(dev_rate: u32) -> Result<Self, String> {
        Ok(Self {
            conv: AudioRateConverter::from_48k_with_drift(dev_rate)?,
            fifo: Vec::with_capacity(16384),
            in_chunk: [0.0; CHUNK],
            drift: DriftController::new(3 * CHUNK),
            cb_counter: 0,
            last_sample: 0.0,
            dev_rate,
            target_set: false,
            underrun_samples: 0,
        })
    }

    /// Target fill of the 48 kHz ring: one device period (in 48 kHz samples) + 2 chunks of slack.
    pub fn target_fill(&self) -> usize {
        self.drift.target_fill()
    }

    /// Fills `out` (mono, device rate). Zero allocation: `fifo` capacity is reserved up front
    /// and `drain` only moves memory.
    pub fn fill(&mut self, cons: &mut Consumer<f32>, out: &mut [f32]) {
        let frames_out = out.len();
        if !self.target_set {
            let period_48k = (frames_out as u64 * 48_000).div_ceil(self.dev_rate as u64) as usize;
            self.drift = DriftController::new(period_48k + 2 * CHUNK);
            self.target_set = true;
        }

        self.cb_counter = self.cb_counter.wrapping_add(1);
        if self.cb_counter.is_multiple_of(4) {
            let corr = self.drift.update(cons.slots());
            let _ = self.conv.set_resample_ratio_relative(1.0 - corr as f64);
        }

        // Feed whole 480-sample chunks until the FIFO can satisfy this callback.
        while self.fifo.len() < frames_out && cons.slots() >= CHUNK {
            if let Ok(chunk) = cons.read_chunk(CHUNK) {
                let (a, b) = chunk.as_slices();
                self.in_chunk[..a.len()].copy_from_slice(a);
                self.in_chunk[a.len()..a.len() + b.len()].copy_from_slice(b);
                chunk.commit_all();
                self.conv.process(&self.in_chunk, &mut self.fifo);
            } else {
                break;
            }
        }

        let have = self.fifo.len().min(frames_out);
        out[..have].copy_from_slice(&self.fifo[..have]);
        if have > 0 {
            self.last_sample = out[have - 1];
        }
        if have < frames_out {
            // Real underrun: short fade to silence instead of a hard step.
            let missing = frames_out - have;
            self.underrun_samples += missing as u64;
            let fade = missing.clamp(1, 64);
            for (i, s) in out[have..].iter_mut().enumerate() {
                *s = if i < fade {
                    self.last_sample * (1.0 - (i + 1) as f32 / fade as f32)
                } else {
                    0.0
                };
            }
            self.last_sample = 0.0;
        }
        self.fifo.drain(..have);
    }
}

/// Pops only WHOLE interleaved frames (multiples of `channels`) from the capture ring.
/// A partially written callback is left in the ring for the next pass, so channel order
/// never flips and no sample is ever dropped by the downmixer.
pub fn pop_aligned(
    cons: &mut Consumer<f32>,
    channels: usize,
    max_samples: usize,
    out: &mut Vec<f32>,
) -> usize {
    out.clear();
    let ch = channels.max(1);
    let avail = cons.slots().min(max_samples - max_samples % ch);
    let n = avail - avail % ch;
    if n == 0 {
        return 0;
    }
    if let Ok(chunk) = cons.read_chunk(n) {
        let (a, b) = chunk.as_slices();
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        chunk.commit_all();
    }
    n
}

/// Producer side: write a whole callback buffer at once (all-or-nothing). If the ring
/// cannot take the whole buffer, drop the whole buffer (keeps channel alignment) and
/// return false so the caller can count an overrun.
pub fn push_all_or_nothing(prod: &mut rtrb::Producer<f32>, data: &[f32]) -> bool {
    match prod.write_chunk_uninit(data.len()) {
        Ok(chunk) => {
            chunk.fill_from_iter(data.iter().copied());
            true
        }
        Err(_) => false,
    }
}
