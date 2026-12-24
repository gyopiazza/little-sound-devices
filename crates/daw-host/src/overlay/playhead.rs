//! Where the playhead is, and where it goes until the next tick.

use daw_core::{TransportSnapshot, samples_to_beats};

/// A stretch the playhead covers at a steady speed. It jumps between one step and the next.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct GlideStep {
    pub(super) secs: f64,
    pub(super) from: f64,
    pub(super) to: f64,
}

/// Result of computing the playhead glide target for a single overlay tick.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlayheadTarget {
    /// Clamped current musical beat (never exceeding `stop_at_sample` while playing toward it).
    pub(super) current_beat: f64,
    /// Clamped current time in seconds (for the digital transport readout).
    pub(super) current_secs: f64,
    /// The way there from `current_beat`, in beats. Never empty; has a jump at the loop's end.
    pub(super) steps: Vec<GlideStep>,
    /// Core Animation glide duration in seconds (`0.0` means snap immediately).
    pub(super) glide_duration_secs: f64,
    /// True when the lookahead target was clamped to `stop_at_sample`.
    pub(super) clamped_to_stop: bool,
}

/// Compute the playhead target beat and glide duration for an overlay tick.
///
/// While `moving`, the playhead leads by one tick (`tick_secs`) so Core Animation's linear
/// glide tracks the live audio clock with zero lag. Two things bend that glide:
/// - `stop_at_sample` (e.g. `Option+Space` Play Selection) ends it early, so that the playhead
///   arrives at the exact stop point at 1x speed without overshooting and snapping back.
/// - At the end of `loop_samples` it jumps to the loop's start at the exact time, and goes on.
pub(super) fn compute_playhead_target(
    current_sample: f64,
    sample_rate: f64,
    bpm: f64,
    tick_secs: f64,
    moving: bool,
    stop_at_sample: Option<u64>,
    loop_samples: Option<(u64, u64)>,
) -> PlayheadTarget {
    let sr = sample_rate.max(1.0);
    let bpm = bpm.max(1.0);
    let to_beat = |sample: f64| (sample / sr) * (bpm / 60.0);

    let mut sample = current_sample.max(0.0);
    let mut left = if moving { sr * tick_secs } else { 0.0 };
    let mut clamped_to_stop = false;
    let mut loop_ahead = None;
    if let Some(stop) = stop_at_sample.filter(|_| moving) {
        sample = sample.min(stop as f64);
        let remaining = stop as f64 - sample;
        if remaining <= left {
            clamped_to_stop = true;
            left = remaining;
        }
    } else if moving {
        // Playback that starts past the loop never enters it.
        loop_ahead = loop_samples
            .map(|(start, end)| (start as f64, end as f64))
            .filter(|&(start, end)| start < end && sample <= end);
        if let Some((start, _)) = loop_ahead.filter(|&(_, end)| sample == end) {
            sample = start;
        }
    }

    let current_beat = to_beat(sample);
    let current_secs = sample / sr;
    let glide_duration_secs = if left <= sr * 0.002 { 0.0 } else { left / sr };
    let mut steps = Vec::with_capacity(2);
    if glide_duration_secs == 0.0 {
        let beat = match stop_at_sample.filter(|_| clamped_to_stop) {
            Some(stop) => samples_to_beats(stop, sr, bpm),
            None => current_beat,
        };
        steps.push(GlideStep { secs: 0.0, from: beat, to: beat });
    }
    while glide_duration_secs > 0.0 {
        let run = loop_ahead.map_or(left, |(_, end)| left.min(end - sample));
        steps.push(GlideStep {
            secs: run / sr,
            from: to_beat(sample),
            to: to_beat(sample + run),
        });
        left -= run;
        match loop_ahead {
            Some((start, _)) if left > 0.0 => sample = start,
            _ => break,
        }
    }
    PlayheadTarget {
        current_beat,
        current_secs,
        steps,
        glide_duration_secs,
        clamped_to_stop,
    }
}

/// How far playback is ahead of the engine's last report, given a position predicted by the
/// clock, which does not know about the loop.
pub(super) fn samples_ahead(predicted: f64, snap: &TransportSnapshot) -> f64 {
    let ahead = predicted - snap.sample_position as f64;
    match snap.loop_samples {
        Some((start, end)) if (start..=end).contains(&snap.sample_position) => {
            let len = (end - start) as f64;
            ahead - len * (ahead / len).round()
        }
        _ => ahead,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::OVERLAY_TICK_SECS;
    use super::*;

    fn target_beat(ph: &PlayheadTarget) -> f64 {
        ph.steps.last().unwrap().to
    }

    #[test]
    fn playhead_target_leads_by_full_tick_without_stop_target() {
        let sr = 48_000.0;
        let bpm = 120.0; // 2 beats/sec -> 0.25 beats per 0.125s tick
        let ph = compute_playhead_target(sr * 1.0, sr, bpm, OVERLAY_TICK_SECS, true, None, None);
        assert!(!ph.clamped_to_stop);
        assert!((ph.current_beat - 2.0).abs() < 1e-9);
        assert!((target_beat(&ph) - 2.25).abs() < 1e-9);
        assert!((ph.glide_duration_secs - OVERLAY_TICK_SECS).abs() < 1e-9);
    }

    #[test]
    fn playhead_target_clamps_lookahead_and_scales_duration_approaching_stop() {
        let sr = 48_000.0;
        let bpm = 120.0; // 2 beats/sec
        // Stop at beat 4.0 (2.0s = 96_000 samples); currently at 1.95s (50ms before stop).
        let stop_sample = 96_000u64;
        let current_sample = sr * 1.95;
        let ph = compute_playhead_target(
            current_sample,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(ph.clamped_to_stop);
        assert!((ph.current_beat - 3.9).abs() < 1e-9);
        assert!(
            (target_beat(&ph) - 4.0).abs() < 1e-9,
            "target must never overshoot stop beat 4.0, got {}",
            target_beat(&ph)
        );
        assert!(
            (ph.glide_duration_secs - 0.05).abs() < 1e-6,
            "duration must match exact remaining 50ms so playhead arrives at 1x speed, got {}",
            ph.glide_duration_secs
        );
    }

    #[test]
    fn playhead_target_clamps_very_short_selection_initial_glide() {
        let sr = 48_000.0;
        let bpm = 120.0;
        // 40ms selection (< 125ms tick)
        let start_sample = 48_000u64;
        let stop_sample = start_sample + (sr * 0.04) as u64;
        let ph = compute_playhead_target(
            start_sample as f64,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(ph.clamped_to_stop);
        assert!((target_beat(&ph) - samples_to_beats(stop_sample, sr, bpm)).abs() < 1e-9);
        assert!((ph.glide_duration_secs - 0.04).abs() < 1e-6);
    }

    #[test]
    fn playhead_target_snaps_when_within_two_ms_or_extrapolated_past_stop() {
        let sr = 48_000.0;
        let bpm = 120.0;
        let stop_sample = 96_000u64;

        // 1ms before stop -> snap immediately (duration 0.0)
        let near = compute_playhead_target(
            stop_sample as f64 - sr * 0.001,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(near.clamped_to_stop);
        assert_eq!(near.glide_duration_secs, 0.0);
        assert!((target_beat(&near) - 4.0).abs() < 1e-9);

        // Extrapolated 30ms past stop while audio thread is about to publish stop
        let past = compute_playhead_target(
            stop_sample as f64 + sr * 0.03,
            sr,
            bpm,
            OVERLAY_TICK_SECS,
            true,
            Some(stop_sample),
            None,
        );
        assert!(past.clamped_to_stop);
        assert_eq!(past.glide_duration_secs, 0.0);
        assert!((past.current_beat - 4.0).abs() < 1e-9);
        assert!((past.current_secs - 2.0).abs() < 1e-9);
        assert!((target_beat(&past) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn playhead_target_has_no_lookahead_when_stopped() {
        let sr = 48_000.0;
        let bpm = 120.0;
        let ph = compute_playhead_target(sr * 1.37, sr, bpm, OVERLAY_TICK_SECS, false, None, None);
        assert!(!ph.clamped_to_stop);
        assert_eq!(ph.glide_duration_secs, 0.0);
        assert!((target_beat(&ph) - ph.current_beat).abs() < 1e-9);
    }

    pub fn step(secs: f64, from: f64, to: f64) -> GlideStep {
        GlideStep { secs, from, to }
    }

    #[track_caller]
    pub fn assert_steps(steps: &[GlideStep], expected: &[GlideStep]) {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let same = steps.len() == expected.len()
            && steps.iter().zip(expected).all(|(a, b)| {
                close(a.secs, b.secs) && close(a.from, b.from) && close(a.to, b.to)
            });
        assert!(same, "{steps:?} != {expected:?}");
    }

    /// Steps from `beat` in a loop between two beats, at 2 beats a second.
    fn steps_in_loop(beat: f64, (start, end): (f64, f64)) -> Vec<GlideStep> {
        let sample = |beat: f64| beat * 24_000.0;
        let region = Some((sample(start).round() as u64, sample(end).round() as u64));
        let at = sample(beat);
        compute_playhead_target(at, 48_000.0, 120.0, OVERLAY_TICK_SECS, true, None, region).steps
    }

    #[test]
    fn playhead_jumps_at_the_exact_end_of_the_loop() {
        let region = (4.0, 8.0);
        assert_steps(&steps_in_loop(7.5, region), &[step(0.125, 7.5, 7.75)]);
        assert_steps(&steps_in_loop(7.75, region), &[step(0.125, 7.75, 8.0)]);
        assert_steps(
            &steps_in_loop(7.9, region),
            &[step(0.05, 7.9, 8.0), step(0.075, 4.0, 4.15)],
        );
        assert_steps(&steps_in_loop(8.0, region), &[step(0.125, 4.0, 4.25)]);
        // It plays into the loop from before it, but never gets into it from after it.
        assert_steps(&steps_in_loop(3.9, region), &[step(0.125, 3.9, 4.15)]);
        assert_steps(&steps_in_loop(8.1, region), &[step(0.125, 8.1, 8.35)]);
        // A loop shorter than a tick.
        assert_steps(
            &steps_in_loop(4.05, (4.0, 4.1)),
            &[step(0.025, 4.05, 4.1), step(0.05, 4.0, 4.1), step(0.05, 4.0, 4.1)],
        );
    }

    #[test]
    fn clock_prediction_goes_round_the_loop() {
        let snap = |sample_position| TransportSnapshot {
            sample_position,
            loop_samples: Some((1_000, 2_000)),
            ..Default::default()
        };
        assert_eq!(samples_ahead(1_510.0, &snap(1_500)), 10.0);
        // Three rounds later, and on either side of the jump.
        assert_eq!(samples_ahead(4_510.0, &snap(1_500)), 10.0);
        assert_eq!(samples_ahead(2_005.0, &snap(1_990)), 15.0);
        assert_eq!(samples_ahead(1_995.0, &snap(1_005)), -10.0);
        assert_eq!(samples_ahead(2_510.0, &snap(2_500)), 10.0);
    }
}
