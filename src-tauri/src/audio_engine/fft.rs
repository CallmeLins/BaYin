use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::sync::Arc;

const FFT_SIZE: usize = 2048;
const FREQ_BINS: usize = 64;
const WAVEFORM_POINTS: usize = 128;

/// FFT processor that maintains a mono sample ring buffer,
/// computes frequency spectrum and waveform data.
pub struct FftProcessor {
    buffer: Vec<f32>,     // mono sample ring buffer
    write_pos: usize,
    fft: Arc<dyn Fft<f32>>,
    input: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    bands: [(usize, usize); FREQ_BINS],
    frequency: [u8; FREQ_BINS],
    waveform: [u8; WAVEFORM_POINTS],
    window: Vec<f32>,     // Hann window
    enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_tone_and_clears_old_samples_on_reset() {
        let mut fft = FftProcessor::new();
        assert!(fft.compute().is_none());
        fft.set_enabled(true);
        let tone: Vec<_> = (0..FFT_SIZE)
            .map(|index| (std::f32::consts::TAU * 128.0 * index as f32 / FFT_SIZE as f32).sin())
            .collect();
        fft.push_samples(&tone, 1);
        let (spectrum, waveform) = fft.compute().unwrap();
        let peak = spectrum.iter().enumerate().max_by_key(|(_, value)| **value).unwrap().0;
        assert_eq!(waveform.len(), WAVEFORM_POINTS);
        let (start, end) = fft.bands[peak];
        assert!((start..end).contains(&128));
        fft.reset();
        let (spectrum, waveform) = fft.compute().unwrap();
        assert_eq!(spectrum, [0; FREQ_BINS]);
        assert_eq!(waveform, [128; WAVEFORM_POINTS]);
    }
}

impl FftProcessor {
    pub fn new() -> Self {
        // Precompute Hann window
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| {
                0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (FFT_SIZE - 1) as f32).cos())
            })
            .collect();

        let fft = FftPlanner::new().plan_fft_forward(FFT_SIZE);
        Self {
            buffer: vec![0.0; FFT_SIZE],
            write_pos: 0,
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
            input: vec![Complex::default(); FFT_SIZE],
            bands: std::array::from_fn(|index| {
                let half = FFT_SIZE / 2;
                let edge = |bin| ((bin as f64 / FREQ_BINS as f64).powi(2) * half as f64) as usize;
                let start = edge(index).min(half - 1);
                (start, edge(index + 1).max(start + 1).min(half))
            }),
            frequency: [0; FREQ_BINS],
            waveform: [128; WAVEFORM_POINTS],
            window,
            enabled: false,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.write_pos = 0;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Feed interleaved multi-channel samples; internally mixes to mono.
    pub fn push_samples(&mut self, samples: &[f32], channels: usize) {
        if !self.enabled || channels == 0 {
            return;
        }

        let frames = samples.len() / channels;
        for frame in 0..frames {
            let mut mono = 0.0f32;
            for ch in 0..channels {
                mono += samples[frame * channels + ch];
            }
            mono /= channels as f32;

            self.buffer[self.write_pos] = mono;
            self.write_pos = (self.write_pos + 1) % FFT_SIZE;
        }
    }

    /// Compute FFT and return (frequency_bins[64], waveform_points[128]) as u8 arrays.
    pub fn compute(&mut self) -> Option<(&[u8], &[u8])> {
        if !self.enabled {
            return None;
        }

        // Build windowed complex input (read from ring buffer in order)
        for (index, value) in self.input.iter_mut().enumerate() {
            let offset = (self.write_pos + index) % FFT_SIZE;
            *value = Complex::new(self.buffer[offset] * self.window[index], 0.0);
        }
        self.fft.process_with_scratch(&mut self.input, &mut self.scratch);
        for (bin, (start, end)) in self.frequency.iter_mut().zip(self.bands) {
            let peak_squared = self.input[start..end].iter().map(Complex::norm_sqr).fold(0.0, f32::max);
            let peak = peak_squared.sqrt() / FFT_SIZE as f32;
            let db = 20.0 * peak.max(1e-10).log10();
            *bin = (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 255.0) as u8;
        }
        for (index, point) in self.waveform.iter_mut().enumerate() {
            let offset = (self.write_pos + index * FFT_SIZE / WAVEFORM_POINTS) % FFT_SIZE;
            *point = (self.buffer[offset] * 127.0 + 128.0).clamp(0.0, 255.0) as u8;
        }
        Some((&self.frequency, &self.waveform))
    }
}
