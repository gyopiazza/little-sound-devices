//! Sample preview: plays one audio buffer beside the project, for auditioning files.

use std::sync::Arc;

use daw_core::AudioBuffer;

use crate::graph::RetiredResource;

const FADE_SECS: f32 = 0.004;

struct Voice {
    buffer: Arc<AudioBuffer>,
    /// Next frame to play, in frames of `buffer`.
    position: f64,
}

/// Buffers are never dropped here: once done with, they go back over `drop_tx`.
pub(crate) struct PreviewPlayer {
    pub gain: f32,
    voice: Option<Voice>,
    /// Starts once `voice` has faded out.
    next: Option<Voice>,
    stopping: bool,
    /// Click-free fade of `voice`, `0.0..=1.0`.
    level: f32,
}

impl PreviewPlayer {
    pub const fn new() -> Self {
        Self {
            gain: 1.0,
            voice: None,
            next: None,
            stopping: false,
            level: 0.0,
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.voice.is_some()
    }

    pub fn play(
        &mut self,
        buffer: Arc<AudioBuffer>,
        start_frame: u64,
        drop_tx: &mut rtrb::Producer<RetiredResource>,
    ) {
        let voice = Voice {
            buffer,
            position: start_frame as f64,
        };
        if self.voice.is_some() {
            retire(self.next.replace(voice), drop_tx);
            self.stopping = true;
        } else {
            self.start(voice);
        }
    }

    pub fn stop(&mut self, drop_tx: &mut rtrb::Producer<RetiredResource>) {
        retire(self.next.take(), drop_tx);
        self.stopping = true;
    }

    fn start(&mut self, voice: Voice) {
        // Nothing to fade in at the very start of a file: keep its attack.
        self.level = if voice.position == 0.0 { 1.0 } else { 0.0 };
        self.stopping = false;
        self.voice = Some(voice);
    }

    /// Overwrite `left` and `right` with the preview.
    pub fn render(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        sample_rate: u32,
        drop_tx: &mut rtrb::Producer<RetiredResource>,
    ) {
        left.fill(0.0);
        right.fill(0.0);
        let step = 1.0 / (FADE_SECS * sample_rate as f32).max(1.0);
        let mut done = 0;
        // At most the voice playing now and the one waiting for it.
        for _ in 0..2 {
            let Some(voice) = self.voice.as_mut() else {
                return;
            };
            let (src_l, src_r) = (&voice.buffer.left, &voice.buffer.right);
            let last = voice.buffer.frame_count().saturating_sub(1);
            let ratio = voice.buffer.sample_rate as f64 / sample_rate as f64;
            let target = if self.stopping { 0.0 } else { 1.0 };
            let mut ended = false;
            while done < left.len() {
                let index = voice.position as usize;
                if index >= last || (self.stopping && self.level <= 0.0) {
                    ended = true;
                    break;
                }
                let frac = (voice.position - index as f64) as f32;
                let gain = self.gain * self.level;
                left[done] = (src_l[index] + (src_l[index + 1] - src_l[index]) * frac) * gain;
                right[done] = (src_r[index] + (src_r[index + 1] - src_r[index]) * frac) * gain;
                self.level += (target - self.level).clamp(-step, step);
                voice.position += ratio;
                done += 1;
            }
            if !ended {
                return;
            }
            retire(self.voice.take(), drop_tx);
            if let Some(next) = self.next.take() {
                self.start(next);
            }
        }
    }
}

fn retire(voice: Option<Voice>, drop_tx: &mut rtrb::Producer<RetiredResource>) {
    if let Some(voice) = voice {
        let _ = drop_tx.push(RetiredResource::Preview(voice.buffer));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use daw_core::{AudioBuffer, EngineCommand};

    use crate::AudioEngine;

    fn tone(level: f32, frames: usize, sample_rate: u32) -> Arc<AudioBuffer> {
        let samples = vec![level; frames];
        Arc::new(AudioBuffer::from_stereo(
            sample_rate,
            samples.clone(),
            samples,
        ))
    }

    fn play(buffer: &Arc<AudioBuffer>, start_frame: u64) -> EngineCommand {
        EngineCommand::PlayPreview {
            buffer: Arc::clone(buffer),
            start_frame,
        }
    }

    #[test]
    fn plays_while_stopped_resampled_and_returns_the_buffer() {
        let mut engine = AudioEngine::start_offline(48_000, 512);
        let buffer = tone(0.5, 2_400, 24_000);
        engine.send(EngineCommand::SetPreviewGain(0.5));
        engine.send(play(&buffer, 0));

        // 2400 frames at half the rate last 4800 frames.
        let mut out = vec![0.0f32; 512 * 2];
        let mut heard = 0;
        for _ in 0..12 {
            engine.process_offline(&mut out, 2);
            heard += out.chunks(2).filter(|f| f[0] != 0.0).count();
            assert!(out.iter().all(|s| *s == 0.0 || (s - 0.25).abs() < 1e-4));
        }
        assert!((4_790..=4_800).contains(&heard), "{heard}");
        assert!(!engine.transport().is_playing);
        engine.drain_retired();
        assert_eq!(Arc::strong_count(&buffer), 1);
    }

    #[test]
    fn replacing_and_stopping_fade_without_clicks() {
        let mut engine = AudioEngine::start_offline(48_000, 512);
        let (a, b) = (tone(0.8, 48_000, 48_000), tone(-0.8, 48_000, 48_000));
        let mut out = vec![0.0f32; 512 * 2];
        engine.send(EngineCommand::SetPreviewGain(1.0));
        engine.send(play(&a, 0));
        engine.process_offline(&mut out, 2);
        assert!(out[1022] > 0.79);

        // Starts away from the file's beginning, so it fades in as well.
        let mut last = out[1022];
        engine.send(play(&b, 1_000));
        let mut assert_smooth = |out: &[f32]| {
            for frame in out.chunks(2) {
                assert!((frame[0] - last).abs() < 0.01, "{last} -> {}", frame[0]);
                last = frame[0];
            }
        };
        engine.process_offline(&mut out, 2);
        assert_smooth(&out);
        assert!(out[1022] < -0.79);

        engine.send(EngineCommand::StopPreview);
        engine.process_offline(&mut out, 2);
        assert_smooth(&out);
        assert_eq!(out[1022], 0.0);
        engine.drain_retired();
        assert_eq!((Arc::strong_count(&a), Arc::strong_count(&b)), (1, 1));
    }
}
