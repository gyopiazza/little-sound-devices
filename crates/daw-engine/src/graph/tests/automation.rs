use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

#[test]
fn volume_automation_overrides_fader_while_playing_and_ramps_smoothly() {
    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    // Normalized 1/1.5 == unity gain at beat 0, ramping to silence at beat 1.
    let lane = mixer_lane(
        MixerParam::Volume,
        &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME), (1.0, 0.0)],
    );
    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![TrackRuntimeState {
                clips: vec![dc_audio_clip(0.5, sr as usize * 4, sr)],
                volume: 0.1, // manual fader value, overridden by automation
                automation: vec![lane],
                ..simple_track(TrackId(2), TrackKind::Audio)
            }],
            returns: Vec::new(),
            master: simple_master(),
        })))
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    let mut out = vec![0.0f32; 128 * 2];
    graph.process_block(&mut out, 2);
    assert!((out[2] - 0.5).abs() < 1e-3, "unity at start, got {}", out[2]);

    // Half a beat later (120 BPM -> 12000 samples) the gain is ~0.5 of unity.
    cmd_tx.push(EngineCommand::SeekSamples(12_000)).unwrap();
    let mut prev = f32::MAX;
    for _ in 0..4 {
        graph.process_block(&mut out, 2);
        // Gain only falls (smooth ramp, no jumps above the previous block's level).
        let last = out[out.len() - 2];
        assert!(last <= prev + 1e-4);
        prev = last;
    }
    assert!((prev - 0.25).abs() < 0.02, "expected ~0.25 mid-ramp, got {prev}");

    // Stopping releases the override: the manual 0.1 fader applies again.
    cmd_tx.push(EngineCommand::Stop).unwrap();
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(2),
            device_id: DeviceId(77),
            processor: Box::new(GainDevice { gain: 1.0 }),
        })
        .unwrap();
    graph.process_block(&mut out, 2);
    assert!(graph.tracks[0].auto_volume.is_none());
    assert!((graph.tracks[0].eff_volume() - 0.1).abs() < 1e-6);
}

#[test]
fn mute_automation_mutes_and_live_updates_swap_lanes() {
    let sr = 48_000;
    let (mut graph, mut cmd_tx, mut drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![TrackRuntimeState {
                clips: vec![dc_audio_clip(0.5, sr as usize * 4, sr)],
                automation: vec![mixer_lane(MixerParam::Mute, &[(0.0, 1.0)])],
                ..simple_track(TrackId(2), TrackKind::Audio)
            }],
            returns: Vec::new(),
            master: simple_master(),
        })))
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();
    let mut out = vec![0.0f32; 128 * 2];
    for _ in 0..4 {
        graph.process_block(&mut out, 2);
    }
    assert!(out.iter().all(|s| s.abs() < 1e-6), "mute on must silence the track");

    cmd_tx
        .push(EngineCommand::SetTrackAutomation {
            track_id: TrackId(2),
            lanes: vec![mixer_lane(MixerParam::Mute, &[(0.0, 0.0)])],
        })
        .unwrap();
    for _ in 0..4 {
        graph.process_block(&mut out, 2);
    }
    assert!((out[out.len() - 2] - 0.5).abs() < 1e-3);
    assert!(drop_rx.pop().is_ok(), "old lanes are retired to the UI thread");
}

#[test]
fn device_parameter_automation_reaches_processor_only_on_change() {
    use std::sync::atomic::AtomicUsize;

    struct ParamProbe {
        calls: Arc<AtomicUsize>,
        last: Arc<AtomicU32>,
    }
    impl AudioProcessor for ParamProbe {
        fn prepare(&mut self, _sr: f64, _max_block: usize) {}
        fn process(
            &mut self,
            _: &mut [f32],
            _: &mut [f32],
            _: &[MidiEvent],
            _: &mut MidiBuffer,
            _context: &ProcessContext,
        ) {}
        fn set_parameter(&mut self, param_id: u32, normalized: f64) {
            assert_eq!(param_id, 7);
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.last.store((normalized as f32).to_bits(), Ordering::Relaxed);
        }
    }

    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    let mut lane = AutomationLane::new(
        AutomationTarget::Device {
            device_id: DeviceId(40),
            param_id: 7,
        },
        "Cutoff",
        daw_core::AutomationValueKind::Continuous,
        0.0,
    );
    lane.insert_point(0.0, 0.75);
    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![TrackRuntimeState {
                automation: vec![lane],
                ..simple_track(TrackId(2), TrackKind::Audio)
            }],
            returns: Vec::new(),
            master: simple_master(),
        })))
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(AtomicU32::new(0));
    cmd_tx
        .push(EngineCommand::InsertDevice {
            track_id: TrackId(2),
            device_id: DeviceId(40),
            processor: Box::new(ParamProbe {
                calls: Arc::clone(&calls),
                last: Arc::clone(&last),
            }),
        })
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();
    let mut out = vec![0.0f32; 128 * 2];
    for _ in 0..5 {
        graph.process_block(&mut out, 2);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1, "constant value is sent once");
    assert_eq!(f32::from_bits(last.load(Ordering::Relaxed)), 0.75);

    // Dragged by hand.
    cmd_tx
        .push(EngineCommand::SetDeviceParameter {
            track_id: TrackId(2),
            device_id: DeviceId(40),
            param_id: 7,
            normalized: 0.25,
        })
        .unwrap();
    graph.process_block(&mut out, 2);
    assert_eq!(f32::from_bits(last.load(Ordering::Relaxed)), 0.25);
}

#[test]
fn return_and_master_automation_modulate_audio_and_reset_on_stop() {
    let sr = 48_000;
    let (mut graph, mut cmd_tx, _drop_rx, _meter_rx, _transport) = make_graph(sr, 128);
    let ret_id = TrackId(100);
    let user_id = TrackId(2);

    // Route user track solely via sends (`SendsOnly`) so Master output reflects Return A + Master.
    let mut src = simple_track(user_id, TrackKind::Audio);
    src.volume = 1.0;
    src.routing.audio_out = daw_core::AudioOutputDest::SendsOnly;
    src.clips.push(dc_audio_clip(0.5, sr as usize * 4, sr));
    src.sends.push(daw_core::SendLevel {
        return_id: ret_id,
        amount: 1.0,
    });

    // Return A: volume automates from 1.0 down to 0.0 over beats 0..1; mute automates on at beat >= 2.
    let ret = TrackRuntimeState {
        id: ret_id,
        kind: TrackKind::Return,
        volume: 1.0,
        automation: vec![
            mixer_lane(
                MixerParam::Volume,
                &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME), (1.0, 0.0)],
            ),
            mixer_lane(MixerParam::Mute, &[(0.0, 0.0), (2.0, 1.0)]),
        ],
        ..simple_track(ret_id, TrackKind::Return)
    };

    let mut master = simple_master();
    master.automation = vec![
        mixer_lane(
            MixerParam::Volume,
            &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME)],
        ),
        mixer_lane(MixerParam::Pan, &[(0.0, 0.5), (1.5, 1.0)]),
    ];

    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: vec![src],
            returns: vec![ret],
            master,
        })))
        .unwrap();
    cmd_tx.push(EngineCommand::Play).unwrap();

    let mut out = vec![0.0f32; 128 * 2];
    // Beat 0: Return vol ~ 1.0, Master vol = 1.0, Master pan = 0.0 -> L ≈ 0.5, R ≈ 0.5
    graph.process_block(&mut out, 2);
    assert!(
        (out[out.len() - 2] - 0.5).abs() < 0.05 && (out[out.len() - 1] - 0.5).abs() < 0.05,
        "expected Return + Master unity at beat 0, got L={} R={}",
        out[out.len() - 2],
        out[out.len() - 1]
    );

    // Beat 0.5 (12000 samples): Return vol ~ 0.5 -> output drops substantially
    cmd_tx.push(EngineCommand::SeekSamples(12_000)).unwrap();
    for _ in 0..4 {
        graph.process_block(&mut out, 2);
    }
    let mid_r = out[out.len() - 1];
    assert!(mid_r > 0.15 && mid_r < 0.35, "expected Return ramp ~0.25, got {mid_r}");

    // Beat 2.0 (48000 samples): Return Mute triggers (mute = 1.0)
    cmd_tx.push(EngineCommand::SeekSamples(48_000)).unwrap();
    for _ in 0..4 {
        graph.process_block(&mut out, 2);
    }
    assert!(
        out[out.len() - 2].abs() < 1e-4 && out[out.len() - 1].abs() < 1e-4,
        "expected Return mute automation to silence output at beat 2, got L={} R={}",
        out[out.len() - 2],
        out[out.len() - 1]
    );

    // Live-update Master automation to Pan=1.0 (full right) while keeping Return vol at 1.0
    cmd_tx
        .push(EngineCommand::SetTrackAutomation {
            track_id: ret_id,
            lanes: vec![mixer_lane(
                MixerParam::Volume,
                &[(0.0, 1.0 / daw_core::MAX_TRACK_VOLUME)],
            )],
        })
        .unwrap();
    cmd_tx
        .push(EngineCommand::SetTrackAutomation {
            track_id: Project::MASTER_ID,
            lanes: vec![mixer_lane(MixerParam::Pan, &[(0.0, 1.0)])],
        })
        .unwrap();
    cmd_tx.push(EngineCommand::SeekSamples(0)).unwrap();
    for _ in 0..8 {
        graph.process_block(&mut out, 2);
    }
    assert!(
        out[out.len() - 2].abs() < 0.01 && out[out.len() - 1] > 0.45,
        "expected Master Pan automation full right, got L={} R={}",
        out[out.len() - 2],
        out[out.len() - 1]
    );

    // SyncTracks clears active automation override cleanly on Master as well as Return.
    cmd_tx
        .push(EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
            tracks: Vec::new(),
            returns: Vec::new(),
            master: simple_master(),
        })))
        .unwrap();
    graph.process_block(&mut out, 2);
    assert!(graph.master.auto_volume.is_none());
    assert!(graph.master.auto_pan.is_none());
}
