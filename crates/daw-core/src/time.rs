//! Time conversion and Ableton-style time formatting utilities.

/// Tempo of a new project, and of the engine until it knows the project's.
pub const DEFAULT_BPM: f64 = 120.0;
pub const DEFAULT_BEATS_PER_BAR: u32 = 4;

/// Sample rate to assume when no audio device says otherwise.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// Shortest clip, loop, note and grid step: 1/64.
pub const MIN_LENGTH_BEATS: f64 = 0.0625;

/// Convert sample frames to musical beats at a given tempo and sample rate.
#[inline]
pub fn samples_to_beats(samples: u64, sample_rate: f64, bpm: f64) -> f64 {
    if sample_rate <= 0.0 || bpm <= 0.0 {
        return 0.0;
    }
    (samples as f64 / sample_rate) * (bpm / 60.0)
}

/// Convert musical beats to sample frames at a given tempo and sample rate.
#[inline]
pub fn beats_to_samples(beats: f64, sample_rate: f64, bpm: f64) -> u64 {
    if sample_rate <= 0.0 || bpm <= 0.0 || beats <= 0.0 {
        return 0;
    }
    ((beats * 60.0 / bpm) * sample_rate).round() as u64
}

/// Format seconds as `MM:SS.mmm` (minutes:seconds.milliseconds), matching
/// Ableton Live's Arrangement time ruler.
#[inline]
pub fn format_mm_ss_mmm(seconds: f64) -> String {
    let clamped = seconds.max(0.0);
    let total_ms = (clamped * 1000.0).floor() as u64;
    let ms = total_ms % 1000;
    let total_secs = total_ms / 1000;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}.{ms:03}")
}

/// Nudge a beat position by one `grid` step in `direction` (`> 0` right, `< 0` left)
/// while snapping to the grid.
///
/// - When `beat` is already on a grid line (within floating-point tolerance), moves
///   by exactly one `grid` step in `direction`.
/// - When `beat` is off-grid, snaps first to the nearest grid line in `direction`
///   (clamped at `0.0`).
#[inline]
pub fn nudge_beat_snapped(beat: f64, grid: f64, direction: i32) -> f64 {
    let g = grid.max(MIN_LENGTH_BEATS);
    let b = beat.max(0.0);
    const EPS: f64 = 1e-6;
    if direction > 0 {
        let next_idx = ((b / g) + EPS).floor() + 1.0;
        (next_idx * g).max(0.0)
    } else if direction < 0 {
        let prev_idx = ((b / g) - EPS).ceil() - 1.0;
        (prev_idx * g).max(0.0)
    } else {
        b
    }
}

/// Format musical beats as `Bar.Beat.Sixteenth` (1-indexed, 4/4 default).
#[inline]
pub fn format_bars_beats(beats: f64, beats_per_bar: u32) -> String {
    let bpb = beats_per_bar.max(1) as f64;
    let clamped = beats.max(0.0);
    let bar = (clamped / bpb).floor() as u64 + 1;
    let beat_in_bar = (clamped % bpb).floor() as u64 + 1;
    let sixteenth = ((clamped.fract()) * 4.0).floor() as u64 + 1;
    format!("{bar}.{beat_in_bar}.{sixteenth}")
}

/// Parse a time string formatted as `MM:SS.mmm`, `MM:SS`, `HH:MM:SS.mmm`, or raw seconds
/// (`SS.mmm` / `SS`) into non-negative seconds.
pub fn parse_mm_ss_mmm(input: &str) -> Option<f64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let total_secs = match parts.as_slice() {
        [secs_str] => secs_str.trim().parse::<f64>().ok()?,
        [mins_str, secs_str] => {
            let mins = mins_str.trim().parse::<u64>().ok()? as f64;
            let secs = secs_str.trim().parse::<f64>().ok()?;
            if !secs.is_finite() || secs < 0.0 {
                return None;
            }
            mins * 60.0 + secs
        }
        [hours_str, mins_str, secs_str] => {
            let hours = hours_str.trim().parse::<u64>().ok()? as f64;
            let mins = mins_str.trim().parse::<u64>().ok()? as f64;
            let secs = secs_str.trim().parse::<f64>().ok()?;
            if !secs.is_finite() || secs < 0.0 {
                return None;
            }
            hours * 3600.0 + mins * 60.0 + secs
        }
        _ => return None,
    };
    if total_secs.is_finite() && total_secs >= 0.0 {
        Some(total_secs)
    } else {
        None
    }
}

/// Parse a musical position string (`Bar`, `Bar.Beat`, or `Bar.Beat.Sixteenth`, 1-indexed;
/// also accepts `:` separators) into 0-based beats.
pub fn parse_bars_beats(input: &str, beats_per_bar: u32) -> Option<f64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bpb = beats_per_bar.max(1) as f64;
    let parts: Vec<&str> = trimmed.split(['.', ':']).collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let bar = parts[0].trim().parse::<u64>().ok()?;
    let beat = if parts.len() >= 2 {
        parts[1].trim().parse::<u64>().ok()?
    } else {
        1
    };
    let sixteenth = if parts.len() == 3 {
        parts[2].trim().parse::<u64>().ok()?
    } else {
        1
    };
    if bar == 0 || beat == 0 || sixteenth == 0 {
        return None;
    }
    let total_beats =
        ((bar - 1) as f64) * bpb + ((beat - 1) as f64) + ((sixteenth - 1) as f64) * 0.25;
    Some(total_beats.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_samples_beats() {
        let sr = 48_000.0;
        let bpm = 120.0;
        // At 120 BPM, 2 beats = 1 second = 48,000 samples.
        assert_eq!(beats_to_samples(2.0, sr, bpm), 48_000);
        assert!((samples_to_beats(48_000, sr, bpm) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn formats_time_correctly() {
        assert_eq!(format_mm_ss_mmm(0.0), "00:00.000");
        assert_eq!(format_mm_ss_mmm(65.432), "01:05.432");
        assert_eq!(format_bars_beats(0.0, 4), "1.1.1");
        assert_eq!(format_bars_beats(4.5, 4), "2.1.3");
    }

    #[test]
    fn nudge_beat_snapped_snaps_off_grid_first_then_steps_by_grid() {
        // On-grid steps cleanly by grid
        assert!((nudge_beat_snapped(1.0, 0.5, 1) - 1.5).abs() < 1e-9);
        assert!((nudge_beat_snapped(1.0, 0.5, -1) - 0.5).abs() < 1e-9);
        assert!((nudge_beat_snapped(0.0, 0.25, 1) - 0.25).abs() < 1e-9);
        assert!((nudge_beat_snapped(0.0, 0.25, -1) - 0.0).abs() < 1e-9);

        // Off-grid snaps to the next/previous grid line in the nudge direction first
        assert!((nudge_beat_snapped(1.1, 1.0, -1) - 1.0).abs() < 1e-9);
        assert!((nudge_beat_snapped(1.1, 1.0, 1) - 2.0).abs() < 1e-9);
        assert!((nudge_beat_snapped(0.9, 1.0, 1) - 1.0).abs() < 1e-9);
        assert!((nudge_beat_snapped(0.9, 1.0, -1) - 0.0).abs() < 1e-9);

        // Off-grid on 1/16th grid (0.25 beats)
        assert!((nudge_beat_snapped(0.3, 0.25, -1) - 0.25).abs() < 1e-9);
        assert!((nudge_beat_snapped(0.3, 0.25, 1) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn parses_mm_ss_mmm_and_bars_beats() {
        assert!((parse_mm_ss_mmm("00:00.000").unwrap() - 0.0).abs() < 1e-9);
        assert!((parse_mm_ss_mmm("01:05.432").unwrap() - 65.432).abs() < 1e-6);
        assert!((parse_mm_ss_mmm("2:30").unwrap() - 150.0).abs() < 1e-9);
        assert!((parse_mm_ss_mmm("12.5").unwrap() - 12.5).abs() < 1e-9);
        assert!(parse_mm_ss_mmm("-1.0").is_none());
        assert!(parse_mm_ss_mmm("abc").is_none());

        assert!((parse_bars_beats("1.1.1", 4).unwrap() - 0.0).abs() < 1e-9);
        assert!((parse_bars_beats("2.1.3", 4).unwrap() - 4.5).abs() < 1e-9);
        assert!((parse_bars_beats("3", 4).unwrap() - 8.0).abs() < 1e-9);
        assert!((parse_bars_beats("2.3", 4).unwrap() - 6.0).abs() < 1e-9);
        assert!((parse_bars_beats("2:1:3", 4).unwrap() - 4.5).abs() < 1e-9);
        assert!(parse_bars_beats("0.1.1", 4).is_none());
        assert!(parse_bars_beats("1.2.3.4", 4).is_none());
    }
}
