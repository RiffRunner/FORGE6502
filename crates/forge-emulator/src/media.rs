//! On-demand display and PCM observations. No work is done by the
//! instruction or frame loops unless a caller explicitly requests a digest.
use crate::{Machine, SAMPLE_RATE};
use serde::{Serialize, Serializer};

fn hex<S: Serializer>(crc: &u32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&format_args!("{crc:08x}"))
}

/// Mono F32 samples in the previous completed frame, before host gain,
/// resampling, output clipping or muting.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AudioStats {
    pub sample_rate: u32,
    pub samples: u32,
    pub peak: f32,
    pub rms: f32,
    /// Samples outside the nominal -1 through 1 output range.
    pub clipped_samples: u32,
    /// CRC-32 of the exact F32 bit patterns in little-endian byte order.
    #[serde(serialize_with = "hex")]
    pub pcm_crc32: u32,
}

/// Timing, held inputs, active framebuffer and last completed PCM block.
/// For whole-frame comparisons call immediately after crossing a boundary.
/// This is a compact observation, not a complete machine checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FrameDigest {
    pub frame: u64,
    pub cycles: u64,
    pub instructions: u64,
    pub scanline: u16,
    pub dot: u16,
    pub pads: [u8; 2],
    pub samples: u32,
    /// Top-to-bottom, left-to-right RGBA8 in display order.
    #[serde(serialize_with = "hex")]
    pub frame_crc32: u32,
    #[serde(serialize_with = "hex")]
    pub pcm_crc32: u32,
}

fn pcm_crc32(samples: &[f32]) -> u32 {
    // Explicit conversion makes the stored digest independent of host
    // byte order. Feed blocks to CRC32 rather than a call per sample.
    let mut hasher = crc32fast::Hasher::new();
    let mut scratch = [0; 1024];
    for block in samples.chunks(scratch.len() / 4) {
        for (dst, sample) in scratch.as_chunks_mut::<4>().0.iter_mut().zip(block) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }
        hasher.update(&scratch[..block.len() * 4]);
    }
    hasher.finalize()
}

fn summarize(samples: &[f32]) -> AudioStats {
    let mut peak = 0.0f32;
    let mut clipped_samples = 0;
    let mut squares = 0.0;
    for &value in samples {
        peak = peak.max(value.abs());
        clipped_samples += u32::from(value.abs() > 1.0);
        squares += f64::from(value) * f64::from(value);
    }
    AudioStats {
        sample_rate: SAMPLE_RATE,
        samples: samples.len() as u32,
        peak,
        rms: (squares / samples.len().max(1) as f64).sqrt() as f32,
        clipped_samples,
        pcm_crc32: pcm_crc32(samples),
    }
}

impl Machine {
    /// Peak, RMS, overloaded sample count and checksum of [Self::audio].
    pub fn audio_stats(&self) -> AudioStats {
        summarize(self.audio())
    }

    /// Collect one observation without advancing the CPU, PPU or I/O.
    /// Rendering the cached RGBA view requires a mutable reference.
    pub fn frame_digest(&mut self) -> FrameDigest {
        let cpu = self.cpu();
        FrameDigest {
            frame: cpu.frame,
            cycles: cpu.cycles,
            instructions: self.instructions(),
            scanline: cpu.scanline,
            dot: cpu.dot,
            pads: self.pads(),
            samples: self.audio().len() as u32,
            frame_crc32: crc32fast::hash(self.rgba()),
            pcm_crc32: pcm_crc32(self.audio()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_pcm_bytes_amplitude_and_empty_blocks() {
        let empty = summarize(&[]);
        assert_eq!(empty.samples, 0);
        assert_eq!((empty.peak, empty.rms, empty.pcm_crc32), (0.0, 0.0, 0));
        let stats = summarize(&[0.0, 0.5, -1.0, 1.25]);
        assert_eq!(stats.samples, 4);
        assert_eq!(stats.peak, 1.25);
        assert_eq!(stats.rms, (2.8125f32 / 4.0).sqrt());
        assert_eq!(stats.clipped_samples, 1);
        // Independent zlib.crc32(struct.pack("<4f", 0, .5, -1, 1.25)).
        assert_eq!(stats.pcm_crc32, 0x89755e9f);
        assert_eq!(
            serde_json::to_value(stats).unwrap()["pcm_crc32"],
            "89755e9f"
        );
        let values: Vec<_> = (0..519).map(|i| i as f32 / 519.0).collect();
        let bytes: Vec<_> = values.iter().flat_map(|f| f.to_le_bytes()).collect();
        assert_eq!(pcm_crc32(&values), crc32fast::hash(&bytes));
    }
}
