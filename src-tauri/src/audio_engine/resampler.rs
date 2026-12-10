use rubato::{FftFixedInOut, Resampler};

pub struct AudioResampler {
    resampler: FftFixedInOut<f32>,
    channels: usize,
    from_rate: u32,
    to_rate: u32,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    interleaved: Vec<f32>,
    delay_left: usize,
    input_frames: u64,
    emitted_frames: u64,
}

impl AudioResampler {
    pub fn new(from_rate: u32, to_rate: u32, channels: usize) -> Result<Self, String> {
        if from_rate == 0 || to_rate == 0 || channels == 0 || from_rate == to_rate {
            return Err("Invalid or identical resampling configuration".into());
        }
        let resampler = FftFixedInOut::<f32>::new(from_rate as usize, to_rate as usize, 1024, channels)
            .map_err(|err| format!("Failed to create resampler: {err}"))?;
        Ok(Self {
            input: resampler.input_buffer_allocate(true),
            output: resampler.output_buffer_allocate(true),
            interleaved: Vec::with_capacity(resampler.output_frames_max() * channels),
            delay_left: resampler.output_delay(),
            resampler,
            channels,
            from_rate,
            to_rate,
            input_frames: 0,
            emitted_frames: 0,
        })
    }

    pub fn reset(&mut self) {
        self.resampler.reset();
        self.delay_left = self.resampler.output_delay();
        self.input_frames = 0;
        self.emitted_frames = 0;
    }

    pub fn input_samples_needed(&self) -> usize {
        self.resampler.input_frames_next() * self.channels
    }

    fn target_frames(&self) -> u64 {
        (self.input_frames * u64::from(self.to_rate) + u64::from(self.from_rate) / 2)
            / u64::from(self.from_rate)
    }

    pub fn needs_tail(&self) -> bool {
        self.emitted_frames < self.target_frames()
    }

    pub fn process(&mut self, samples: &[f32]) -> Result<&mut [f32], String> {
        if samples.len() > self.input_samples_needed() || samples.len() % self.channels != 0 {
            return Err("Invalid resampler input length".into());
        }
        let frames = samples.len() / self.channels;
        for (channel, input) in self.input.iter_mut().enumerate() {
            for (slot, frame) in input[..frames].iter_mut().zip(samples.chunks_exact(self.channels)) {
                *slot = frame[channel];
            }
            input[frames..].fill(0.0);
        }
        let (_, written) = self.resampler.process_into_buffer(&self.input, &mut self.output, None)
            .map_err(|err| format!("Resample error: {err}"))?;
        self.input_frames += frames as u64;
        let skip = self.delay_left.min(written);
        self.delay_left -= skip;
        let count = (written - skip).min(self.target_frames().saturating_sub(self.emitted_frames) as usize);
        self.interleaved.clear();
        for frame in skip..skip + count {
            self.interleaved.extend(self.output.iter().map(|channel| channel[frame]));
        }
        self.emitted_frames += count as u64;
        Ok(&mut self.interleaved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drains_final_block_without_padding_or_truncation() {
        for (from_rate, to_rate, remainder) in [
            (44100, 48000, 137), (48000, 44100, 137), (44100, 48000, 0),
        ] {
            let mut resampler = AudioResampler::new(from_rate, to_rate, 2).unwrap();
            let input_frames = resampler.input_samples_needed() / 2 + remainder;
            let mut samples = Vec::new();
            for _ in 0..input_frames {
                samples.extend_from_slice(&[0.5, -0.5]);
            }
            let block = resampler.input_samples_needed();
            let mut output = Vec::new();
            for chunk in samples.chunks(block) {
                output.extend_from_slice(resampler.process(chunk).unwrap());
            }
            for _ in 0..2 {
                if resampler.needs_tail() {
                    output.extend_from_slice(resampler.process(&[]).unwrap());
                }
            }
            let frames = (input_frames as f64 * to_rate as f64 / from_rate as f64).round() as usize;
            assert!(!resampler.needs_tail());
            assert_eq!(output.len(), frames * 2);

            let mut reference = FftFixedInOut::<f32>::new(from_rate as usize, to_rate as usize, 1024, 2).unwrap();
            let delay = reference.output_delay();
            let block_frames = reference.input_frames_next();
            let padded_frames = (input_frames.div_ceil(block_frames) + 1) * block_frames;
            let mut planar = vec![vec![0.0; padded_frames]; 2];
            planar[0][..input_frames].fill(0.5);
            planar[1][..input_frames].fill(-0.5);
            let mut expected = Vec::new();
            for (left, right) in planar[0].chunks_exact(block_frames).zip(planar[1].chunks_exact(block_frames)) {
                let channels = reference.process(&[left, right], None).unwrap();
                expected.extend(channels[0].iter().zip(&channels[1]).flat_map(|(&left, &right)| [left, right]));
            }
            assert_eq!(output, expected[delay * 2..(delay + frames) * 2]);
        }
    }

    #[test]
    fn reset_cannot_leak_pre_seek_audio() {
        let mut resampler = AudioResampler::new(44100, 48000, 1).unwrap();
        let samples = resampler.input_samples_needed();
        resampler.process(&vec![1.0; samples]).unwrap();
        resampler.reset();
        assert!(resampler.process(&vec![0.0; samples]).unwrap().iter().all(|sample| *sample == 0.0));
    }
}
