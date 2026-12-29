//! A plain synth for trying out MPE. Each part of it changes something else:
//!
//! - Pitch Bend: the pitch
//! - Slide: how bright the sound is
//! - Pressure: how loud it is, with vibrato towards the end
//! - Release Velocity: how long it rings, from seconds if let go slowly to nothing
//!
//! It has no settings and no window.

mod voice;

use std::num::NonZeroU32;
use std::sync::Arc;

use nice_plug::prelude::*;

use voice::Synth;

#[derive(Params, Default)]
struct NoParams {}

#[derive(Default)]
pub struct MpeSynth {
    params: Arc<NoParams>,
    synth: Synth,
}

impl MpeSynth {
    fn handle(&mut self, event: NoteEvent<()>) {
        let synth = &mut self.synth;
        match event {
            NoteEvent::NoteOn { channel, key, velocity, .. } => {
                if let (Some(channel), Some(key)) = (channel.number(), key.number()) {
                    synth.note_on(channel, key, velocity);
                }
            }
            NoteEvent::NoteOff { channel, key, velocity, .. } => {
                synth.note_off(channel.number(), key.number(), velocity);
            }
            NoteEvent::Choke { channel, key, .. } => {
                synth.note_off(channel.number(), key.number(), 1.0);
            }
            NoteEvent::MidiPitchBend { channel, value, .. } => synth.bend(channel, value),
            NoteEvent::MidiChannelPressure { channel, pressure, .. } => {
                synth.channel(channel).pressure = pressure;
            }
            NoteEvent::MidiCC { channel, cc, value, .. } => synth.control(channel, cc, value),
            _ => {}
        }
    }
}

impl Plugin for MpeSynth {
    const NAME: &'static str = "MPE Test Synth";
    const VENDOR: &'static str = "Little Sound Devices";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];
    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;

    type Editor = ();
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn activate(
        &mut self,
        _layout: &AudioIOLayout,
        config: &BufferConfig,
        _context: &mut impl ActivateContext<Self>,
    ) -> bool {
        self.synth.set_sample_rate(config.sample_rate);
        true
    }

    fn reset(&mut self) {
        self.synth.silence();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let mut next = context.next_event();
        for (at, frame) in buffer.iter_samples().enumerate() {
            while let Some(event) = next.take_if(|event| event.timing() as usize <= at) {
                self.handle(event);
                next = context.next_event();
            }
            let sample = self.synth.next_sample();
            for output in frame {
                *output = sample;
            }
        }
        if self.synth.is_silent() { ProcessStatus::Normal } else { ProcessStatus::KeepAlive }
    }
}

impl ClapPlugin for MpeSynth {
    const CLAP_ID: &'static str = "com.littlesounddevices.mpe-test-synth";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Makes every part of MPE easy to hear");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] =
        &[ClapFeature::Instrument, ClapFeature::Synthesizer, ClapFeature::Stereo];
}

nice_export_clap!(MpeSynth);
