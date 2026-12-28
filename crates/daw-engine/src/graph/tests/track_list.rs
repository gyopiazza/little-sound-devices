//! Tracks that come and go while others play.

use super::*;

const RETURN: TrackId = TrackId(30);

fn send(return_id: TrackId, amount: f32) -> SendLevel {
    SendLevel { return_id, amount }
}

/// A track with a clip, a send and automation of it. Its note is held for 60 beats.
fn full_track(id: u64) -> TrackRuntimeState {
    let clip = Clip {
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote::new(40 + (id % 40) as u8, 100, 0.0, 60.0)])),
        ..dc_audio_clip(0.0, 1, 48_000)
    };
    TrackRuntimeState {
        clips: vec![clip],
        sends: vec![send(RETURN, 0.5)],
        automation: vec![mixer_lane(MixerParam::Send(RETURN), &[(0.0, 0.0), (4.0, 1.0)])],
        ..simple_track(TrackId(id), TrackKind::Midi)
    }
}

fn sync(tracks: &[TrackRuntimeState], returns: &[TrackRuntimeState]) -> EngineCommand {
    EngineCommand::SyncTracks(Box::new(SyncTracksPayload {
        tracks: tracks.to_vec(),
        returns: returns.to_vec(),
        master: simple_master(),
    }))
}

#[test]
fn a_replaced_project_is_retired_as_one() {
    let (mut graph, mut cmd_tx, mut drop_rx, _, _) = make_graph(48_000, 64);
    let mut out = [0.0; 128];
    for first in [1000, 5000, 1] {
        let tracks: Vec<_> = (first..).take(MAX_TRACKS).map(full_track).collect();
        assert!(cmd_tx.push(sync(&tracks, &[])).is_ok());
        graph.process_block(&mut out, 2);
        assert!(matches!(drop_rx.pop(), Ok(RetiredResource::SyncPayload(_))));
        assert!(drop_rx.pop().is_err(), "the old tracks take more places in the queue");
        assert!(graph.tracks.iter().map(|t| t.state.id).eq(tracks.iter().map(|t| t.id)));
    }
}

/// Undo brings back a track with a lower ID than others, and new returns are at the end.
#[test]
fn tracks_that_stay_do_not_notice_others_that_come_and_go() {
    let staying = [10, 12, 14].map(full_track);
    let silent = |id| simple_track(TrackId(id), TrackKind::Midi);
    let returns = |ids: &[u64]| {
        ids.iter().map(|&id| simple_track(TrackId(id), TrackKind::Return)).collect::<Vec<_>>()
    };
    // As in the app, a new return adds a send to every track, all the way down.
    let all = |others: &[u64], return_ids: &[u64]| {
        let mut tracks = staying.to_vec();
        for track in &mut tracks {
            track.sends.extend(return_ids[1..].iter().map(|&id| send(TrackId(id), 0.0)));
        }
        tracks.extend(others.iter().map(|&id| silent(id)));
        sync(&tracks, &returns(return_ids))
    };
    let play = |steps: &[(&[u64], &[u64])]| {
        let (mut graph, mut cmd_tx, mut drop_rx, mut meters, _) = make_graph(48_000, 256);
        assert!(cmd_tx.push(all(&[5, 11], &[RETURN.0])).is_ok());
        for track in &staying {
            let processor = Box::new(TestToneSynth::new());
            let insert =
                EngineCommand::InsertDevice { track_id: track.id, device_id: DeviceId(track.id.0), processor };
            assert!(cmd_tx.push(insert).is_ok());
        }
        assert!(cmd_tx.push(EngineCommand::Play).is_ok());
        let (mut heard, mut levels) = (Vec::new(), Vec::new());
        for &(others, return_ids) in steps {
            for _ in 0..20 {
                let mut out = [0.0; 512];
                graph.process_block(&mut out, 2);
                heard.extend(out.map(f32::to_bits));
                while drop_rx.pop().is_ok() {}
                let meters = meters.read();
                let of_staying = meters.track_meters.iter().chain(&meters.return_meters);
                let of_staying =
                    of_staying.filter(|(id, _)| *id == RETURN || staying.iter().any(|t| t.id == *id));
                let mut of_staying: Vec<_> =
                    of_staying.map(|(id, level)| (id.0, format!("{level:?}"))).collect();
                of_staying.sort();
                levels.push(of_staying);
            }
            assert!(cmd_tx.push(all(others, return_ids)).is_ok());
        }
        (heard, levels)
    };

    let same: (&[u64], &[u64]) = (&[5, 11], &[RETURN.0]);
    let (alone, alone_levels) = play(&[same; 7]);
    let (changed, levels) = play(&[
        (&[11], &[30]),
        (&[5, 11], &[30]),
        (&[], &[30]),
        (&[5, 11], &[30, 31]),
        (&[5, 11], &[30, 31, 32]),
        (&[5, 11], &[30]),
        same,
    ]);
    assert!(alone.iter().any(|&s| f32::from_bits(s).abs() > 0.1));
    assert_eq!(alone_levels[0].len(), staying.len() + 1);
    assert!(alone == changed);
    assert_eq!(alone_levels, levels);
}
