//! Deterministic beat generator.
//!
//! The same seed and macro settings always rebuild the same pattern. The seed
//! sets each lane's pitch, decay, tone, and pan. A library groove is a stored
//! phrase, and the macros thin, mirror, or repeat that phrase. Groove zero is
//! the free generator.
//!
//! Lane assignment follows the slice. Low takes the closest kick, High the
//! closest hat, Mid the closest snare, and those three stay on a phrase
//! change. The groove index may move the extra slice, and only among leftovers
//! that already score close to each other.

use crate::features::{self, MAX_SLICES, Role, RoleScores, SliceInfo};
use crate::grooves::{self, Groove};
use crate::score::{
    BARS_MAX, BARS_MIN, Beat, LANES, Lane, MAX_ACTIVE_SLICES, MAX_LANE_SLICES, Pattern, Place,
    SliceSlot,
};

/// A library phrase plays as written at the default macros. Density below that
/// brings the notes back in lane order, kick and backbeat first, and above it
/// adds notes on steps the file left empty. Syncopation below its default drops
/// offbeats; above it, empty offbeats fill in. Symmetry above its default copies
/// the first half forward, and below it a matching hit in the second half drops
/// out. Pattern variation still nudges velocity.
const LIBRARY_DENSITY: f32 = 0.62;
const LIBRARY_SYNC: f32 = 0.1;
const LIBRARY_SYMMETRY: f32 = 0.55;
const LIBRARY_VARIATION: f32 = 0.0;

/// The host knobs run −0.5..=0.5, with 0 at the phrase. The generator still
/// speaks the ranges these pivots sit in, so a centered knob is this default.
pub(crate) fn density_macro(knob: f32) -> f32 {
    pivot(knob, 0.0, LIBRARY_DENSITY, 1.0)
}

pub(crate) fn sync_macro(knob: f32) -> f32 {
    pivot(knob, -1.0, LIBRARY_SYNC, 1.0)
}

pub(crate) fn symmetry_macro(knob: f32) -> f32 {
    pivot(knob, 0.0, LIBRARY_SYMMETRY, 1.0)
}

fn pivot(knob: f32, low: f32, mid: f32, high: f32) -> f32 {
    let knob = if knob.is_finite() {
        knob.clamp(-0.5, 0.5)
    } else {
        0.0
    };
    if knob == 0.0 {
        return mid;
    }
    if knob > 0.0 {
        mid + (knob / 0.5) * (high - mid)
    } else {
        mid + (knob / 0.5) * (mid - low)
    }
}

fn lane_gain(lane: Lane) -> f32 {
    match lane {
        Lane::Low => 1.0,
        Lane::Mid => 0.96,
        Lane::High => 0.64,
        Lane::Extra => 0.78,
    }
}

/// Lane order is the assignment order: earlier lanes keep the slice they claim.
const LANE_ROLES: [(Lane, Role); 3] = [
    (Lane::Low, Role::Kick),
    (Lane::High, Role::Hat),
    (Lane::Mid, Role::Snare),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenParams {
    pub seed: u32,
    pub density: f32,
    pub syncopation: f32,
    pub symmetry: f32,
    pub sound_var: f32,
    pub pattern_var: f32,
    pub decay: f32,
    pub pitch: f32,
    pub tone: f32,
    pub slice_position: f32,
    pub slice_shift: u16,
    pub bars: usize,
    pub beat: Beat,
    /// Zero builds a free pattern from the seed. Any other value is a phrase.
    pub groove: u16,
}

/// Collapse knob noise so the cache misses only when a macro actually moves.
/// Every field is named so a new float cannot skip the quantum.
pub fn cache_key(params: &GenParams) -> GenParams {
    GenParams {
        seed: params.seed,
        density: quantize_unit(params.density),
        syncopation: quantize_unit(params.syncopation),
        symmetry: quantize_unit(params.symmetry),
        sound_var: quantize_unit(params.sound_var),
        pattern_var: quantize_unit(params.pattern_var),
        decay: quantize_unit(params.decay),
        pitch: quantize_unit(params.pitch),
        tone: quantize_unit(params.tone),
        slice_position: quantize_unit(params.slice_position),
        slice_shift: params.slice_shift,
        bars: params.bars,
        beat: params.beat,
        groove: params.groove,
    }
}

fn quantize_unit(value: f32) -> f32 {
    (value * 1000.0).round() / 1000.0
}

impl Default for GenParams {
    fn default() -> Self {
        Self {
            seed: 1,
            density: LIBRARY_DENSITY,
            syncopation: LIBRARY_SYNC,
            symmetry: LIBRARY_SYMMETRY,
            sound_var: 0.0,
            pattern_var: LIBRARY_VARIATION,
            decay: 0.55,
            pitch: 0.0,
            tone: 0.78,
            slice_position: 0.0,
            slice_shift: 0,
            bars: 2,
            beat: Beat::FourFour,
            groove: 0,
        }
    }
}

#[cfg(test)]
pub fn generate(slices: &[SliceInfo], params: &GenParams) -> Pattern {
    generate_excluding(slices, params, 0)
}

/// `excluded` has bit `i` set for each slice the user took out of the pick.
/// Lanes choose among the rest exactly as they would if those slices were
/// never found. When every slice is out, the mask is ignored.
#[cfg(test)]
pub fn generate_excluding(slices: &[SliceInfo], params: &GenParams, excluded: u64) -> Pattern {
    generate_with_locks(slices, params, excluded, &crate::locked::Locked::default())
}

/// Generates a pattern while pinning any locked lanes to their exact frame
/// range and avoiding overlapping slices when picking for unlocked lanes.
pub fn generate_with_locks(
    slices: &[SliceInfo],
    params: &GenParams,
    excluded: u64,
    locked: &crate::locked::Locked,
) -> Pattern {
    let bars = params.bars.clamp(BARS_MIN, BARS_MAX);
    let beat = params.beat;
    let steps_per_bar = beat.steps_per_bar().max(1);
    let steps = bars * steps_per_bar;
    let half = steps_per_bar / 2;
    let density = params.density.clamp(0.0, 1.0);
    let sync = params.syncopation.clamp(-1.0, 1.0);
    let symmetry = params.symmetry.clamp(0.0, 1.0);
    let pattern_var = params.pattern_var.clamp(0.0, 1.0);
    let sound_var = params.sound_var.clamp(0.0, 1.0);

    let mut pattern = Pattern {
        steps,
        beat,
        ..Pattern::default()
    };

    let count = slices.len().min(MAX_SLICES);
    let chosen = pick_allowed(
        slices,
        params.groove,
        params.slice_position,
        params.slice_shift,
        excluded,
        locked,
    );
    for lane in Lane::ALL {
        let index = lane.index();
        let lane_pattern = &mut pattern.lanes[index];
        if let Some(lock) = locked.get(lane) {
            let slice_index = slices
                .iter()
                .position(|s| s.start == lock.start && s.end == lock.end)
                .unwrap_or(0);
            lane_pattern.set_primary(SliceSlot {
                slice: slice_index,
                start: lock.start,
                end: lock.end,
                norm_gain: lock.norm_gain,
                lufs: slices.get(slice_index).map(|s| s.lufs).unwrap_or(-14.0),
            });
            if count > LANES
                && let Some(picked) = slices.get(chosen[index])
                && picked.end > picked.start
                && !lock.overlaps(picked.start, picked.end)
            {
                lane_pattern.push_slot(SliceSlot {
                    slice: chosen[index],
                    start: picked.start,
                    end: picked.end,
                    norm_gain: picked.norm_gain,
                    lufs: picked.lufs,
                });
            }
        } else {
            let slice = slices.get(chosen[index]);
            lane_pattern.set_primary(SliceSlot {
                slice: chosen[index],
                start: slice.map(|slice| slice.start).unwrap_or(0),
                end: slice.map(|slice| slice.end).unwrap_or(0),
                norm_gain: slice.map(|slice| slice.norm_gain).unwrap_or(1.0),
                lufs: slice.map(|slice| slice.lufs).unwrap_or(-14.0),
            });
        }
        lane_pattern.gain = lane_gain(lane);
        lane_pattern.pitch = lane_pitch(params.seed, lane, params.pitch, sound_var);
        lane_pattern.decay = lane_decay(params.seed, lane, params.decay, sound_var);
        lane_pattern.tone = lane_tone(params.seed, lane, params.tone, sound_var);
        lane_pattern.pan = lane_pan(params.seed, lane, sound_var);
    }

    fill_variation_slices(
        &mut pattern,
        slices,
        params.groove,
        params.slice_position,
        params.slice_shift,
        excluded,
    );

    if let Some(groove) = grooves::get(params.groove) {
        paint_groove(
            &mut pattern,
            groove,
            params.groove as u32,
            params.seed,
            density,
            sync,
            symmetry,
            pattern_var,
        );
        return pattern;
    }

    for bar in 0..bars {
        for step in 0..half {
            let index = bar * steps_per_bar + step;
            write_step(
                &mut pattern,
                params.seed,
                beat,
                bar,
                step,
                index,
                steps_per_bar,
                density,
                sync,
                pattern_var,
            );
        }
        for step in half..steps_per_bar {
            let index = bar * steps_per_bar + step;
            let source = bar * steps_per_bar + (step - half);
            for lane in Lane::ALL {
                let lane_index = lane.index();
                let copy = symmetry >= 0.999
                    || hash01(params.seed, 80 + lane_index as u32, index as u32)
                        < symmetry * (1.0 - pattern_var * 0.35);
                if copy {
                    pattern.lanes[lane_index].velocity[index] =
                        pattern.lanes[lane_index].velocity[source];
                    pattern.lanes[lane_index].flam[index] =
                        pattern.lanes[lane_index].flam[source];
                } else {
                    let vel = hit(
                        params.seed,
                        lane,
                        beat,
                        bar,
                        step,
                        steps_per_bar,
                        density,
                        sync,
                        pattern_var,
                        1.0,
                    );
                    pattern.lanes[lane_index].velocity[index] = vel;
                    pattern.lanes[lane_index].flam[index] = free_flam(
                        params.seed,
                        lane,
                        beat.place(step),
                        index,
                        vel,
                        density,
                        pattern_var,
                    );
                }
            }
        }
    }

    // Build a true A/A' 2-bar phrase rather than cloning bar 1 verbatim:
    // the first three-quarters of bar 2 stay anchored to bar 1 (controlled by
    // `pattern_var`), while the final turnaround beat naturally evolves even at
    // `pattern_var == 0` so 2-bar loops have forward motion and fills.
    let turnaround_start = (steps_per_bar * 3) / 4;
    for bar in 1..bars {
        for step in 0..steps_per_bar {
            let in_turnaround = step >= turnaround_start;
            for lane in Lane::ALL {
                let lane_index = lane.index();
                let keep_chance = if in_turnaround {
                    (0.45 * (1.0 - pattern_var)).clamp(0.0, 0.45)
                } else if pattern_var <= 0.001 {
                    1.0
                } else {
                    1.0 - pattern_var
                };
                let keep = keep_chance >= 0.999
                    || hash01(params.seed, 120 + lane_index as u32, step as u32) < keep_chance;
                if keep {
                    pattern.lanes[lane_index].velocity[bar * steps_per_bar + step] =
                        pattern.lanes[lane_index].velocity[step];
                    pattern.lanes[lane_index].flam[bar * steps_per_bar + step] =
                        pattern.lanes[lane_index].flam[step];
                }
            }
        }
    }

    pattern
}

fn paint_groove(
    pattern: &mut Pattern,
    groove: &Groove,
    fill_seed: u32,
    seed: u32,
    density: f32,
    sync: f32,
    symmetry: f32,
    pattern_var: f32,
) {
    let beat = pattern.beat;
    let steps_per_bar = beat.steps_per_bar().max(1);
    let bars = pattern.steps / steps_per_bar;
    let half = steps_per_bar / 2;
    let midi_bars = groove.bars.max(1);
    let per_quarter = beat.steps_per_quarter().max(1) as f32;
    // The free kick and snare weights are not zero at the pivot. Scaling by
    // the distance above it keeps a centered knob from inventing notes.
    let headroom = rise(density, LIBRARY_DENSITY, 1.0);
    let sync_push = rise(sync, LIBRARY_SYNC, 1.0);

    // 1. Read the raw MIDI phrase into `pattern` first, then synthesize a bar-2
    //    A/A' turnaround for the ~half of library phrases whose MIDI bar 2 repeats
    //    bar 1 verbatim. Doing this BEFORE density/sync/symmetry shaping keeps
    //    every macro knob strictly monotonic on the 2-bar phrase.
    for bar in 0..bars {
        let source_bar = bar % midi_bars;
        for step in 0..steps_per_bar {
            let index = bar * steps_per_bar + step;
            let (start, end) = step_window(step, per_quarter);
            for lane in Lane::ALL {
                let (raw, raw_flam) = groove.step_hits(source_bar, lane.index(), start, end);
                pattern.lanes[lane.index()].velocity[index] = raw;
                pattern.lanes[lane.index()].flam[index] = if raw > 0.0 { raw_flam } else { 0 };
            }
        }
    }
    if bars >= 2 {
        ensure_bar_two_turnaround(pattern, fill_seed, steps_per_bar, bars);
    }

    // 2. Apply density, syncopation, and symmetry macros over the 2-bar base phrase.
    for bar in 0..bars {
        for step in 0..steps_per_bar {
            let index = bar * steps_per_bar + step;
            let (start, _end) = step_window(step, per_quarter);
            let place = beat.place(step);
            for lane in Lane::ALL {
                let raw = pattern.lanes[lane.index()].velocity[index];
                let raw_flam = pattern.lanes[lane.index()].flam[index];
                let mut velocity = shape_hit(raw, place, density, sync, lane, start);
                let mut flam = if velocity > 0.0 { raw_flam } else { 0 };
                let offbeat = is_offbeat(place);
                // A low sync has already taken the offbeats out. Density must
                // not put them back.
                if velocity <= 0.0 && headroom > 0.0 && !(offbeat && sync < LIBRARY_SYNC) {
                    velocity = hit(
                        fill_seed,
                        lane,
                        beat,
                        bar,
                        step,
                        steps_per_bar,
                        density,
                        sync,
                        0.0,
                        headroom,
                    );
                    flam = 0;
                }
                if velocity <= 0.0 && sync_push > 0.0 && offbeat {
                    velocity = hit(
                        fill_seed,
                        lane,
                        beat,
                        bar,
                        step,
                        steps_per_bar,
                        LIBRARY_DENSITY,
                        sync,
                        0.0,
                        sync_push,
                    );
                    flam = 0;
                }
                pattern.lanes[lane.index()].velocity[index] = velocity;
                pattern.lanes[lane.index()].flam[index] = if velocity > 0.0 { flam } else { 0 };
            }
        }
        if symmetry > LIBRARY_SYMMETRY {
            let amount = ((symmetry - LIBRARY_SYMMETRY) / (1.0 - LIBRARY_SYMMETRY)).clamp(0.0, 1.0);
            for step in half..steps_per_bar {
                let index = bar * steps_per_bar + step;
                let source = bar * steps_per_bar + (step - half);
                for lane in Lane::ALL {
                    let lane_index = lane.index();
                    let copy = symmetry >= 0.999
                        || hash01(seed, 80 + lane_index as u32, index as u32) < amount;
                    if copy {
                        pattern.lanes[lane_index].velocity[index] =
                            pattern.lanes[lane_index].velocity[source];
                        pattern.lanes[lane_index].flam[index] =
                            pattern.lanes[lane_index].flam[source];
                    }
                }
            }
        } else if symmetry < LIBRARY_SYMMETRY {
            let amount = ((LIBRARY_SYMMETRY - symmetry) / LIBRARY_SYMMETRY).clamp(0.0, 1.0);
            for step in half..steps_per_bar {
                let index = bar * steps_per_bar + step;
                let source = bar * steps_per_bar + (step - half);
                for lane in Lane::ALL {
                    let lane_index = lane.index();
                    let right = pattern.lanes[lane_index].velocity[index];
                    let left = pattern.lanes[lane_index].velocity[source];
                    if right <= 0.0 || (right - left).abs() > 1.0e-4 {
                        continue;
                    }
                    if hash01(fill_seed, 900 + lane_index as u32, index as u32) < amount {
                        pattern.lanes[lane_index].velocity[index] = 0.0;
                        pattern.lanes[lane_index].flam[index] = 0;
                    }
                }
            }
        }
    }

    if pattern_var > 0.001 {
        let depth = pattern_var.clamp(0.0, 1.0);
        let base = pattern.lanes;
        for bar in 0..bars {
            for step in 0..steps_per_bar {
                let index = bar * steps_per_bar + step;
                let place = beat.place(step);
                let in_tail = bar > 0 || step >= half;
                for lane in Lane::ALL {
                    let lane_index = lane.index();
                    let velocity = base[lane_index].velocity[index];
                    let anchor = (lane == Lane::Low && place.downbeat)
                        || (lane == Lane::Mid && place.backbeat);
                    if velocity > 0.0 {
                        // Non-anchor hits can shift by one step or drop out as variation rises.
                        if !anchor
                            && hash01(fill_seed, 740 + lane_index as u32, index as u32)
                                < depth * 0.35
                        {
                            let moved_flam = pattern.lanes[lane_index].flam[index];
                            pattern.lanes[lane_index].velocity[index] = 0.0;
                            pattern.lanes[lane_index].flam[index] = 0;
                            let forward =
                                hash01(fill_seed, 760 + lane_index as u32, index as u32) < 0.5;
                            let shifted = if forward {
                                (step + 1 < steps_per_bar).then(|| index + 1)
                            } else {
                                (step > 0).then(|| index - 1)
                            };
                            if let Some(target) = shifted
                                && pattern.lanes[lane_index].velocity[target] <= 0.0
                            {
                                pattern.lanes[lane_index].velocity[target] =
                                    (velocity * 0.85).clamp(0.25, 1.0);
                                pattern.lanes[lane_index].flam[target] = moved_flam;
                            }
                            continue;
                        }
                        let wobble =
                            (hash01(fill_seed, 640 + lane_index as u32, index as u32) - 0.5)
                                * depth
                                * 0.45;
                        pattern.lanes[lane_index].velocity[index] =
                            (velocity + wobble).clamp(0.2, 1.0);
                    } else {
                        // Add ghost notes and fills on empty steps, stronger in bar 2 and bar tails.
                        let chance = match lane {
                            Lane::Low => if in_tail { 0.12 } else { 0.06 },
                            Lane::Mid => if in_tail { 0.24 } else { 0.14 },
                            Lane::High | Lane::Extra => if in_tail { 0.32 } else { 0.18 },
                        };
                        if hash01(fill_seed, 700 + lane_index as u32, index as u32)
                            < depth * chance
                        {
                            let ghost = 0.35
                                + 0.55
                                    * hash01(fill_seed, 720 + lane_index as u32, index as u32);
                            pattern.lanes[lane_index].velocity[index] = ghost;
                        }
                    }
                }
            }
        }
    }
}

/// When a 2-bar phrase has bar 2 identical to bar 1 (true of ~51 of the 108
/// library MIDI grooves), synthesize a musical A/A' turnaround on the final
/// beat of bar 2 so 2-bar loops always have call-and-response motion.
fn ensure_bar_two_turnaround(
    pattern: &mut Pattern,
    seed: u32,
    steps_per_bar: usize,
    bars: usize,
) {
    if bars < 2 || steps_per_bar < 4 {
        return;
    }
    let identical = (0..LANES).all(|lane| {
        (0..steps_per_bar).all(|step| {
            (pattern.lanes[lane].velocity[step]
                - pattern.lanes[lane].velocity[steps_per_bar + step])
                .abs()
                < 1.0e-4
                && pattern.lanes[lane].flam[step]
                    == pattern.lanes[lane].flam[steps_per_bar + step]
        })
    });
    if !identical {
        return;
    }

    let bar2 = steps_per_bar;
    let turnaround = (steps_per_bar * 3) / 4;

    // 1. Extra lane turnaround answer hit in the last quarter of bar 2
    //    (or drop/accent an existing hit if Extra already plays there).
    let extra = Lane::Extra.index();
    let extra_candidates = [
        steps_per_bar - 1,
        steps_per_bar - 2,
        turnaround + 1,
        turnaround,
    ];
    let pick = (hash01(seed, 811, 0) * extra_candidates.len() as f32) as usize;
    let mut placed_extra = false;
    for offset in 0..extra_candidates.len() {
        let s = extra_candidates[(pick + offset) % extra_candidates.len()];
        if s >= turnaround && s < steps_per_bar && pattern.lanes[extra].velocity[bar2 + s] <= 0.0 {
            pattern.lanes[extra].velocity[bar2 + s] =
                0.58 + 0.28 * hash01(seed, 812, s as u32);
            placed_extra = true;
            break;
        }
    }
    if !placed_extra {
        let s = steps_per_bar - 1;
        pattern.lanes[extra].velocity[bar2 + s] =
            (pattern.lanes[extra].velocity[bar2 + s] * 0.65).max(0.25);
    }

    // 2. Crisp Mid/Snare ghost pickup or flam on the final beat of bar 2.
    let mid = Lane::Mid.index();
    let mid_step = if hash01(seed, 821, 0) < 0.5 {
        steps_per_bar - 1
    } else {
        steps_per_bar.saturating_sub(2)
    };
    if pattern.lanes[mid].velocity[bar2 + mid_step] <= 0.0 {
        pattern.lanes[mid].velocity[bar2 + mid_step] =
            0.42 + 0.25 * hash01(seed, 822, mid_step as u32);
    } else {
        pattern.lanes[mid].flam[bar2 + mid_step] =
            (pattern.lanes[mid].flam[bar2 + mid_step] + 1).min(2);
    }

    // 3. Subtle Low pickup into bar 1 downbeat (50% of grooves) or subtle bar-2 downbeat lift.
    let low = Lane::Low.index();
    let low_pickup = steps_per_bar.saturating_sub(2);
    if hash01(seed, 831, 0) < 0.55 && pattern.lanes[low].velocity[bar2 + low_pickup] <= 0.0 {
        pattern.lanes[low].velocity[bar2 + low_pickup] =
            0.62 + 0.22 * hash01(seed, 832, low_pickup as u32);
    } else if pattern.lanes[low].velocity[bar2] > 0.0 {
        pattern.lanes[low].velocity[bar2] =
            (pattern.lanes[low].velocity[bar2] * 0.84).clamp(0.35, 1.0);
    }
}

/// Where one step sits inside the four-quarter phrase. Past the phrase, the
/// window wraps to the start of the same bar.
fn step_window(step: usize, per_quarter: f32) -> (f32, f32) {
    let mut start = step as f32 / per_quarter;
    let mut end = (step + 1) as f32 / per_quarter;
    if start >= 4.0 {
        let laps = (start / 4.0).floor();
        start -= laps * 4.0;
        end -= laps * 4.0;
    }
    (start, end)
}

fn rise(value: f32, pivot: f32, high: f32) -> f32 {
    if value <= pivot || high <= pivot {
        0.0
    } else {
        ((value - pivot) / (high - pivot)).min(1.0)
    }
}

fn is_offbeat(place: Place) -> bool {
    !(place.downbeat || place.backbeat || place.secondary)
}

fn shape_hit(
    velocity: f32,
    place: Place,
    density: f32,
    sync: f32,
    lane: Lane,
    quarter: f32,
) -> f32 {
    if velocity <= 0.0 || density <= opens_at(lane, quarter, velocity) {
        return 0.0;
    }
    if is_offbeat(place) && sync < LIBRARY_SYNC {
        let amount = ((LIBRARY_SYNC - sync) / (LIBRARY_SYNC + 1.0)).clamp(0.0, 1.0);
        if amount >= sync_drops_at(place, lane, quarter, velocity) {
            return 0.0;
        }
    }
    velocity
}

/// Negative-syncopation amount (`0..=1`, from knob `0%` down to `-50%`) at
/// which an offbeat note drops out of a library phrase.
///
/// Sixteenth-note offbeats drop first (`0.04..0.58`), followed by eighth-note
/// offbeats (`0.42..0.96`). Spreading each band by bar position, lane, and
/// velocity ensures flat-velocity MIDI phrases thin progressively across the
/// full negative range instead of dropping all at once near `-50%`.
fn sync_drops_at(place: Place, lane: Lane, quarter: f32, velocity: f32) -> f32 {
    let (start, end) = if place.sixteenth {
        (0.04, 0.62)
    } else if place.eighth_off {
        (0.45, 1.0)
    } else {
        (0.15, 0.98)
    };
    let fraction = (quarter / 4.0).clamp(0.0, 1.0);
    let lane_bias = match lane {
        Lane::Extra => 0.0,
        Lane::High => 0.33,
        Lane::Mid => 0.67,
        Lane::Low => 1.0,
    };
    let along = ((1.0 - fraction) * 0.50 + lane_bias * 0.30 + velocity.clamp(0.0, 1.0) * 0.20)
        .clamp(0.0, 1.0);
    start + along * (end - start)
}

/// Density at which this note joins the phrase.
///
/// The end of every band sits under the default, so the default still plays
/// the file. A note later in the bar joins later, which spreads a
/// flat-velocity lane across the knob instead of opening it at one value.
fn opens_at(lane: Lane, quarter: f32, velocity: f32) -> f32 {
    let (start, end) = match lane {
        Lane::Low => (0.02, 0.30),
        Lane::Mid => (0.06, 0.36),
        Lane::High => (0.16, 0.58),
        Lane::Extra => (0.22, 0.58),
    };
    let fraction = (quarter / 4.0).clamp(0.0, 1.0);
    let along = (fraction * 0.96 + (1.0 - velocity) * 0.04).clamp(0.0, 1.0);
    start + along * (end - start)
}

fn write_step(
    pattern: &mut Pattern,
    seed: u32,
    beat: Beat,
    bar: usize,
    step: usize,
    index: usize,
    steps_per_bar: usize,
    density: f32,
    sync: f32,
    pattern_var: f32,
) {
    let place = beat.place(step);
    for lane in Lane::ALL {
        let vel = hit(
            seed,
            lane,
            beat,
            bar,
            step,
            steps_per_bar,
            density,
            sync,
            pattern_var,
            1.0,
        );
        pattern.lanes[lane.index()].velocity[index] = vel;
        pattern.lanes[lane.index()].flam[index] =
            free_flam(seed, lane, place, index, vel, density, pattern_var);
    }
}

/// Deterministic sub-step flam placement for free-generated patterns (`groove == 0`).
/// Places occasional rolling doubles on anticipation/sixteenth hits of Mid, High, or Extra.
fn free_flam(
    seed: u32,
    lane: Lane,
    place: Place,
    index: usize,
    velocity: f32,
    density: f32,
    pattern_var: f32,
) -> u8 {
    if velocity <= 0.0 || lane == Lane::Low {
        return 0;
    }
    if !(place.anticipation || place.sixteenth) {
        return 0;
    }
    let chance = match lane {
        Lane::Mid => 0.16,
        Lane::High => 0.14,
        Lane::Extra => 0.18,
        Lane::Low => 0.0,
    } * (0.45 + 0.55 * density)
        * (0.65 + 0.35 * pattern_var);
    if hash01(seed, 510 + lane.index() as u32, index as u32) < chance {
        1
    } else {
        0
    }
}

fn hit(
    seed: u32,
    lane: Lane,
    beat: Beat,
    bar: usize,
    step: usize,
    steps_per_bar: usize,
    density: f32,
    sync: f32,
    pattern_var: f32,
    scale: f32,
) -> f32 {
    let lane_index = lane.index() as u32;
    let place = beat.place(step);
    let weight = step_weight(lane, place, density, sync) * scale;
    let at = (bar * steps_per_bar + step) as u32;
    let jitter = (hash01(seed, 200 + lane_index, at) - 0.5) * pattern_var * 0.45;
    let probability = (weight + jitter).clamp(0.0, 0.98);
    let roll = hash01(
        seed,
        400 + lane_index,
        (bar * (steps_per_bar * 2) + step) as u32,
    );
    if roll >= probability {
        return 0.0;
    }
    let accent = if is_accent(lane, place) { 0.82 } else { 0.48 };
    let variation = hash01(seed, 600 + lane_index, at);
    (accent + variation * 0.18).clamp(0.2, 1.0)
}

fn is_accent(lane: Lane, place: Place) -> bool {
    match lane {
        Lane::Low => place.downbeat,
        Lane::Mid => place.backbeat,
        Lane::High => place.downbeat || place.eighth_off,
        Lane::Extra => place.eighth_off,
    }
}

fn step_weight(lane: Lane, place: Place, density: f32, sync: f32) -> f32 {
    let pos = place.pos;
    let sync_pos = (sync + 1.0) * 0.5;

    match lane {
        Lane::Low => {
            if pos == 0 {
                0.25 + 0.75 * density
            } else if place.secondary {
                density * (0.35 + 0.55 * (1.0 - sync_pos * 0.35))
            } else if place.backbeat {
                density * 0.28 * (1.0 - sync_pos * 0.5)
            } else if place.eighth_off {
                density * (0.08 + 0.42 * sync_pos)
            } else if place.anticipation {
                density * 0.38 * sync_pos
            } else {
                density * 0.05 * sync_pos
            }
        }
        Lane::Mid => {
            if place.backbeat {
                0.35 + 0.6 * density
            } else if place.anticipation {
                density * (0.08 + 0.7 * sync_pos)
            } else if place.sixteenth {
                density * 0.22 * sync_pos
            } else if place.downbeat {
                density * 0.08 * (1.0 - sync_pos)
            } else {
                density * 0.06
            }
        }
        Lane::High => {
            let base = 0.08 + density * 0.88;
            if place.sixteenth {
                base * (0.08 + 0.92 * sync_pos)
            } else if place.eighth_off {
                base * (0.45 + 0.35 * sync_pos)
            } else {
                base * (0.92 - 0.55 * sync_pos)
            }
        }
        Lane::Extra => {
            let base = density * 0.42;
            if place.anticipation {
                base * (0.35 + 0.9 * sync_pos)
            } else if place.eighth_off {
                base * (0.55 + 0.4 * sync_pos)
            } else if place.downbeat {
                base * (0.7 - 0.35 * sync_pos)
            } else {
                base * (0.25 + 0.4 * sync_pos)
            }
        }
    }
}

struct LockConstraints {
    locked_lane: [bool; LANES],
    pinned: [Option<usize>; LANES],
    /// Bit `lane.index()` is set when `slices[i]` overlaps that lane's locked slice.
    overlap_lanes: [u8; MAX_SLICES],
}

impl LockConstraints {
    fn from_locked(slices: &[SliceInfo], locked: &crate::locked::Locked) -> Self {
        let count = slices.len().min(MAX_SLICES);
        let mut locked_lane = [false; LANES];
        let mut pinned = [None; LANES];
        let mut overlap_lanes = [0u8; MAX_SLICES];
        for lane in Lane::ALL {
            if let Some(lock) = locked.get(lane) {
                let index = lane.index();
                locked_lane[index] = true;
                pinned[index] = slices[..count]
                    .iter()
                    .position(|s| s.start == lock.start && s.end == lock.end);
                let bit = 1u8 << index;
                for (i, slice) in slices[..count].iter().enumerate() {
                    if lock.overlaps(slice.start, slice.end) {
                        overlap_lanes[i] |= bit;
                    }
                }
            }
        }
        Self {
            locked_lane,
            pinned,
            overlap_lanes,
        }
    }

    /// Slices unavailable when picking for `lane`: already claimed primaries plus
    /// any slice overlapping a lock on a *different* lane.
    fn used_for_lane(&self, count: usize, claimed: &[bool; MAX_SLICES], lane: Lane) -> [bool; MAX_SLICES] {
        let other_mask = !(1u8 << lane.index());
        let mut used = *claimed;
        for (i, slot) in used.iter_mut().enumerate().take(count) {
            if (self.overlap_lanes[i] & other_mask) != 0 {
                *slot = true;
            }
        }
        used
    }

    fn all_overlaps(&self, count: usize) -> [bool; MAX_SLICES] {
        let mut used = [false; MAX_SLICES];
        for (i, slot) in used.iter_mut().enumerate().take(count) {
            *slot = self.overlap_lanes[i] != 0;
        }
        used
    }
}

/// Pick from the slices left after `excluded`, then map back to the full list.
/// Locked lanes stay pinned in place rather than being stripped from the slice
/// list, so locking an already-selected slice (primary or variation) does not
/// perturb the other lanes.
fn pick_allowed(
    slices: &[SliceInfo],
    groove: u16,
    slice_position: f32,
    slice_shift: u16,
    excluded: u64,
    locked: &crate::locked::Locked,
) -> [usize; LANES] {
    let count = slices.len().min(MAX_SLICES);
    let excluded = excluded & crate::excluded::pickable(count);
    if excluded == 0 || excluded == crate::excluded::pickable(count) {
        let constraints = LockConstraints::from_locked(&slices[..count], locked);
        return pick_slices(slices, groove, slice_position, slice_shift, &constraints);
    }
    let mut kept = [slices[0]; MAX_SLICES];
    let mut origin = [0usize; MAX_SLICES];
    let mut n = 0usize;
    for index in 0..count {
        if excluded & (1 << index) == 0 {
            kept[n] = slices[index];
            origin[n] = index;
            n += 1;
        }
    }
    let constraints = LockConstraints::from_locked(&kept[..n], locked);
    pick_slices(&kept[..n], groove, slice_position, slice_shift, &constraints)
        .map(|index| origin[index])
}

fn pick_slices(
    slices: &[SliceInfo],
    groove: u16,
    slice_position: f32,
    slice_shift: u16,
    constraints: &LockConstraints,
) -> [usize; LANES] {
    let count = slices.len().min(MAX_SLICES);
    if count == 0 {
        return [0; LANES];
    }

    let mut scores = [RoleScores::ZERO; MAX_SLICES];
    for index in 0..count {
        scores[index] = features::role_scores(&slices[index]);
    }

    // A shaker or a tone has no kick/snare/hat split. Order those by how dark
    // they are, and let the phrase choose only the extra lane.
    if !features::distinct_roles(&slices[..count]) {
        return spread_by_tone(
            &slices[..count],
            groove,
            slice_position,
            slice_shift,
            constraints,
        );
    }

    let weights = position_weights(&slices[..count], slice_position);
    let prominence = prominence_weights(&slices[..count]);
    let allow_variations = count > LANES;
    let mut claimed = if allow_variations {
        [false; MAX_SLICES]
    } else {
        constraints.all_overlaps(count)
    };
    let mut chosen = [0usize; LANES];
    if !allow_variations {
        for lane in Lane::ALL {
            if let Some(index) = constraints.pinned[lane.index()] {
                chosen[lane.index()] = index;
                claimed[index] = true;
            }
        }
    }

    let contrast_bonus = |index: usize, chosen: &[usize; LANES]| -> f32 {
        let mut max_sim = 0.0f32;
        for (lane, _) in LANE_ROLES {
            if !allow_variations
                && constraints.locked_lane[lane.index()]
                && constraints.pinned[lane.index()].is_none()
            {
                continue;
            }
            let other = chosen[lane.index()];
            if other < count {
                max_sim = max_sim.max(slice_similarity(&slices[index], &slices[other]));
            }
        }
        0.65 + 0.35 * (1.0 - max_sim)
    };

    if slice_shift == 0 {
        for (lane, role) in LANE_ROLES {
            if !allow_variations && constraints.locked_lane[lane.index()] {
                continue;
            }
            let used = constraints.used_for_lane(count, &claimed, lane);
            let pick = best_unused(count, &used, |index| {
                scores[index].of(role) * weights[index] * prominence[index]
            });
            claimed[pick] = true;
            chosen[lane.index()] = pick;
        }
        let extra = Lane::Extra.index();
        if allow_variations || !constraints.locked_lane[extra] {
            let used = constraints.used_for_lane(count, &claimed, Lane::Extra);
            chosen[extra] = if groove == 0 {
                best_unused(count, &used, |index| {
                    scores[index].best()
                        * weights[index]
                        * prominence[index]
                        * contrast_bonus(index, &chosen)
                })
            } else {
                pick_top(count, &used, u32::from(groove), 903, |index| {
                    scores[index].best()
                        * weights[index]
                        * prominence[index]
                        * contrast_bonus(index, &chosen)
                })
            };
        }
        return chosen;
    }

    let max_pool = count.div_ceil(2).clamp(4, 8);
    for (lane, role) in LANE_ROLES {
        if !allow_variations && constraints.locked_lane[lane.index()] {
            continue;
        }
        let used = constraints.used_for_lane(count, &claimed, lane);
        let pick = pick_shifted(count, &used, slice_shift, lane.index(), max_pool, |index| {
            scores[index].of(role) * weights[index] * prominence[index]
        });
        claimed[pick] = true;
        chosen[lane.index()] = pick;
    }
    let extra = Lane::Extra.index();
    if allow_variations || !constraints.locked_lane[extra] {
        let used = constraints.used_for_lane(count, &claimed, Lane::Extra);
        chosen[extra] = pick_shifted(count, &used, slice_shift, extra, max_pool, |index| {
            scores[index].best()
                * weights[index]
                * prominence[index]
                * contrast_bonus(index, &chosen)
        });
    }
    chosen
}

/// Weight slices by attack-window loudness and percussive transient sharpness
/// (matching XLN Life's `LUFS` + `transVal` / `DrumFactor` preference so real
/// hits beat quiet room bleed). Returns all `1.0`s when RMS is unpopulated.
fn prominence_weights(slices: &[SliceInfo]) -> [f32; MAX_SLICES] {
    let mut out = [1.0f32; MAX_SLICES];
    let count = slices.len().min(MAX_SLICES);
    let mut max_rms = 0.0f32;
    for slice in &slices[..count] {
        max_rms = max_rms.max(slice.rms);
    }
    if max_rms <= 1.0e-5 {
        return out;
    }
    for (index, slice) in slices[..count].iter().enumerate() {
        let energy = (slice.rms / max_rms).clamp(0.0, 1.0).powf(0.35).clamp(0.15, 1.0);
        let drum = 0.55 + 0.45 * slice.transient.clamp(0.0, 1.0);
        out[index] = energy * drum;
    }
    out
}

/// Assign up to `MAX_ACTIVE_SLICES` (8) total slices across the 4 lanes by
/// pairing unused, sonically similar slices with each lane as round-robin
/// variations (matching XLN Life's 4-lane / 8-channel slice pool). Locked
/// lanes keep their pinned primary slice while still accepting unlocked
/// variation slices.
fn fill_variation_slices(
    pattern: &mut Pattern,
    slices: &[SliceInfo],
    groove: u16,
    slice_position: f32,
    slice_shift: u16,
    excluded: u64,
) {
    let count = slices.len().min(MAX_SLICES);
    if count <= LANES {
        return;
    }

    let mut used = [false; MAX_SLICES];
    let mut total = 0usize;
    for lane in Lane::ALL {
        let lp = &pattern.lanes[lane.index()];
        let slots = usize::from(lp.slot_count).min(MAX_LANE_SLICES);
        for slot in &lp.slots[..slots] {
            if slot.end > slot.start {
                total += 1;
                if slot.slice < count
                    && slices[slot.slice].start == slot.start
                    && slices[slot.slice].end == slot.end
                {
                    used[slot.slice] = true;
                }
                for (index, slice) in slices[..count].iter().enumerate() {
                    if slice.start < slot.end && slot.start < slice.end {
                        used[index] = true;
                    }
                }
            }
        }
    }
    let pickable = crate::excluded::pickable(count);
    let excluded = excluded & pickable;
    let excluded = if excluded == pickable { 0 } else { excluded };
    for (index, slot) in used.iter_mut().enumerate().take(count) {
        if (excluded & (1u64 << index)) != 0 {
            *slot = true;
        }
    }

    if total >= MAX_ACTIVE_SLICES {
        return;
    }

    let distinct = features::distinct_roles(&slices[..count]);
    let mut scores = [RoleScores::ZERO; MAX_SLICES];
    if distinct {
        for index in 0..count {
            scores[index] = features::role_scores(&slices[index]);
        }
    }
    let weights = position_weights(&slices[..count], slice_position);
    let prominence = prominence_weights(&slices[..count]);

    // Minimum sonic similarity required for a slice to join a lane's round-robin
    // pool. Prevents unrelated timbres from being forced into a lane just to hit 8.
    const MIN_SIMILARITY: f32 = 0.58;

    while total < MAX_ACTIVE_SLICES {
        let mut best: Option<(usize, usize, f32)> = None;
        for lane in Lane::ALL {
            let lane_index = lane.index();
            let lp = &pattern.lanes[lane_index];
            let slot_count = usize::from(lp.slot_count);
            if slot_count == 0 || slot_count >= MAX_LANE_SLICES {
                continue;
            }
            let primary_index = if lp.slice < count
                && slices[lp.slice].start == lp.start
                && slices[lp.slice].end == lp.end
            {
                Some(lp.slice)
            } else {
                // Resliced after locking: use the slice with the largest overlap
                // as the timbre reference so variations stay sonically similar.
                slices[..count]
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| {
                        let overlap = s.end.min(lp.end).saturating_sub(s.start.max(lp.start));
                        (overlap > 0).then_some((i, overlap))
                    })
                    .max_by_key(|&(_, overlap)| overlap)
                    .map(|(i, _)| i)
            };
            let Some(primary_index) = primary_index else {
                continue;
            };
            let primary = &slices[primary_index];
            let balance = 1.0 / (1.0 + 0.25 * (slot_count - 1) as f32);

            for candidate in 0..count {
                if used[candidate] {
                    continue;
                }
                let slice = &slices[candidate];
                if slice.end <= slice.start {
                    continue;
                }
                let sim = slice_similarity(primary, slice);
                if sim < MIN_SIMILARITY {
                    continue;
                }
                let role_fit = if distinct {
                    match lane_role(lane) {
                        Some(role) => {
                            let target = scores[candidate].of(role);
                            let best_any = scores[candidate].best();
                            if best_any > 1.0e-4 && target < best_any * 0.55 {
                                // Candidate belongs strongly to another drum role.
                                continue;
                            }
                            0.6 + 0.4 * (target / best_any.max(1.0e-4)).clamp(0.0, 1.0)
                        }
                        None => 1.0,
                    }
                } else {
                    1.0
                };
                let shift_bias = if slice_shift == 0 {
                    1.0
                } else {
                    0.85 + 0.30 * hash01(u32::from(slice_shift), 971 + lane_index as u32, candidate as u32)
                };
                let groove_bias = if groove == 0 {
                    1.0
                } else {
                    0.85 + 0.30 * hash01(u32::from(groove), 977 + lane_index as u32, candidate as u32)
                };
                let score = sim
                    * role_fit
                    * weights[candidate]
                    * prominence[candidate]
                    * balance
                    * shift_bias
                    * groove_bias;
                let better = match best {
                    None => true,
                    Some((bl, bc, bs)) => {
                        score > bs
                            || (score == bs && (lane_index < bl || (lane_index == bl && candidate < bc)))
                    }
                };
                if better {
                    best = Some((lane_index, candidate, score));
                }
            }
        }

        let Some((lane_index, candidate, _)) = best else {
            break;
        };
        let slice = slices[candidate];
        if pattern.lanes[lane_index].push_slot(SliceSlot {
            slice: candidate,
            start: slice.start,
            end: slice.end,
            norm_gain: slice.norm_gain,
            lufs: slice.lufs,
        }) {
            used[candidate] = true;
            total += 1;
        } else {
            break;
        }
    }
}

fn lane_role(lane: Lane) -> Option<Role> {
    match lane {
        Lane::Low => Some(Role::Kick),
        Lane::Mid => Some(Role::Snare),
        Lane::High => Some(Role::Hat),
        Lane::Extra => None,
    }
}

fn slice_similarity(a: &SliceInfo, b: &SliceInfo) -> f32 {
    let band = 1.0
        - 0.5
            * ((a.low_ratio - b.low_ratio).abs()
                + (a.mid_ratio - b.mid_ratio).abs()
                + (a.high_ratio - b.high_ratio).abs());
    let bright = 1.0 - (a.brightness - b.brightness).abs();
    let attack = 1.0 - ((a.attack - b.attack).abs() / 0.15).clamp(0.0, 1.0);
    (0.55 * band + 0.25 * bright + 0.20 * attack).clamp(0.0, 1.0)
}

/// Timeline bias for each slice. Neutral (`position == 0`) returns all `1.0`s.
/// Negative favors the start of the sample; positive favors the end.
fn position_weights(slices: &[SliceInfo], position: f32) -> [f32; MAX_SLICES] {
    let mut weights = [1.0f32; MAX_SLICES];
    let position = if position.is_finite() {
        position.clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let count = slices.len().min(MAX_SLICES);
    if position == 0.0 || count <= 1 {
        return weights;
    }

    let mut first = usize::MAX;
    let mut last = 0usize;
    for slice in &slices[..count] {
        first = first.min(slice.start);
        last = last.max(slice.end);
    }
    let span = last.saturating_sub(first);
    let strength = (position.abs() * 2.0).clamp(0.0, 1.0);

    for (index, slice) in slices[..count].iter().enumerate() {
        let t = if span > 0 {
            let mid = slice.start.saturating_add(slice.end) / 2;
            (mid.saturating_sub(first) as f32 / span as f32).clamp(0.0, 1.0)
        } else {
            index as f32 / (count - 1) as f32
        };
        let closeness = if position < 0.0 { 1.0 - t } else { t };
        weights[index] = (1.0 - strength) + strength * (0.05 + 0.95 * closeness * closeness);
    }
    weights
}

/// Deterministic alternate pick from the top unused candidates for a lane.
fn pick_shifted(
    count: usize,
    used: &[bool; MAX_SLICES],
    shift: u16,
    lane_index: usize,
    max_pool: usize,
    score_of: impl Fn(usize) -> f32,
) -> usize {
    let mut ranked = [0usize; MAX_SLICES];
    let mut rem = 0usize;
    for index in 0..count {
        if !used[index] {
            ranked[rem] = index;
            rem += 1;
        }
    }
    if rem == 0 {
        return 0;
    }
    for index in 1..rem {
        let mut cursor = index;
        while cursor > 0 {
            let current = ranked[cursor];
            let previous = ranked[cursor - 1];
            let current_score = score_of(current);
            let previous_score = score_of(previous);
            let higher = current_score > previous_score
                || (current_score == previous_score && current < previous);
            if !higher {
                break;
            }
            ranked.swap(cursor, cursor - 1);
            cursor -= 1;
        }
    }

    let pool = rem.min(max_pool).max(1);
    let rank = if lane_index == 0 {
        (shift as usize) % pool
    } else {
        let h = hash01(u32::from(shift), 911 + lane_index as u32, count as u32);
        ((h * pool as f32) as usize).min(pool - 1)
    };
    ranked[rank]
}

/// Highest unused score. An equal score keeps the earlier slice.
fn best_unused(count: usize, used: &[bool; MAX_SLICES], score_of: impl Fn(usize) -> f32) -> usize {
    let mut best = 0usize;
    let mut best_score = f32::MIN;
    let mut found = false;
    for index in 0..count {
        if used[index] {
            continue;
        }
        let score = score_of(index);
        let higher = !found || score > best_score || (score == best_score && index < best);
        if higher {
            best = index;
            best_score = score;
            found = true;
        }
    }
    best
}

/// Phrase pick among the best unused slices for one score.
///
/// Candidates have to stay close to the winner, so a new phrase can swap two
/// leftovers and leaves the kick, snare, and hat where they are.
fn pick_top(
    count: usize,
    used: &[bool; MAX_SLICES],
    seed: u32,
    salt: u32,
    score_of: impl Fn(usize) -> f32,
) -> usize {
    let mut ranked = [0usize; MAX_SLICES];
    for index in 0..count {
        ranked[index] = index;
    }
    for index in 1..count {
        let mut cursor = index;
        while cursor > 0 {
            let current = ranked[cursor];
            let previous = ranked[cursor - 1];
            let current_score = score_of(current);
            let previous_score = score_of(previous);
            let higher = current_score > previous_score
                || (current_score == previous_score && current < previous);
            if !higher {
                break;
            }
            ranked.swap(cursor, cursor - 1);
            cursor -= 1;
        }
    }

    let best = score_of(ranked[0]);
    let cutoff = best * 0.72;
    let mut candidates = [0usize; 4];
    let mut n = 0usize;
    for slot in 0..count {
        let index = ranked[slot];
        if used[index] {
            continue;
        }
        if n > 0 && score_of(index) < cutoff {
            break;
        }
        candidates[n] = index;
        n += 1;
        if n == candidates.len() {
            break;
        }
    }
    if n == 0 {
        return ranked[0];
    }
    let choice = (hash01(seed, salt, 0) * n as f32) as usize;
    candidates[choice.min(n - 1)]
}

/// Darkest slice on Low, brightest on High, the middle of what remains on Mid.
/// Groove zero keeps the next darkest leftover. Any other groove picks among
/// those leftovers. Non-zero `slice_position` narrows the pool toward the start
/// or end of the file, and non-zero `slice_shift` steps through alternate sets.
fn spread_by_tone(
    slices: &[SliceInfo],
    groove: u16,
    slice_position: f32,
    slice_shift: u16,
    constraints: &LockConstraints,
) -> [usize; LANES] {
    let count = slices.len().min(MAX_SLICES);
    let mut ranked = [0usize; MAX_SLICES];
    let mut active = count;

    let pos = if slice_position.is_finite() {
        slice_position.clamp(-0.5, 0.5)
    } else {
        0.0
    };
    if pos != 0.0 && count > LANES {
        let weights = position_weights(slices, pos);
        for index in 0..count {
            ranked[index] = index;
        }
        for index in 1..count {
            let mut cursor = index;
            while cursor > 0 {
                let current = ranked[cursor];
                let previous = ranked[cursor - 1];
                let higher = weights[current] > weights[previous]
                    || (weights[current] == weights[previous]
                        && if pos < 0.0 {
                            current < previous
                        } else {
                            current > previous
                        });
                if !higher {
                    break;
                }
                ranked.swap(cursor, cursor - 1);
                cursor -= 1;
            }
        }
        let strength = (pos.abs() * 2.0).clamp(0.0, 1.0);
        let drop = ((count - LANES) as f32 * strength * 0.75).round() as usize;
        active = count.saturating_sub(drop).clamp(LANES, count);
    } else {
        for index in 0..count {
            ranked[index] = index;
        }
    }

    for index in 1..active {
        let mut cursor = index;
        while cursor > 0 {
            let current = ranked[cursor];
            let previous = ranked[cursor - 1];
            let current_bass = bassiness(&slices[current]);
            let previous_bass = bassiness(&slices[previous]);
            let darker = current_bass > previous_bass
                || (current_bass == previous_bass && current < previous);
            if !darker {
                break;
            }
            ranked.swap(cursor, cursor - 1);
            cursor -= 1;
        }
    }

    let allow_variations = count > LANES;
    let mut chosen = [ranked[0]; LANES];
    let mut claimed = if allow_variations {
        [false; MAX_SLICES]
    } else {
        constraints.all_overlaps(count)
    };
    if !allow_variations {
        for lane in Lane::ALL {
            if let Some(index) = constraints.pinned[lane.index()] {
                chosen[lane.index()] = index;
                claimed[index] = true;
            }
        }
    }
    if active == 1 {
        return chosen;
    }

    if slice_shift > 0 {
        if allow_variations || !constraints.locked_lane[Lane::Low.index()] {
            let used = constraints.used_for_lane(count, &claimed, Lane::Low);
            let mut low_candidates = [0usize; MAX_SLICES];
            let mut ln = 0usize;
            for &index in &ranked[..active] {
                if !used[index] {
                    low_candidates[ln] = index;
                    ln += 1;
                }
            }
            if ln > 0 {
                let low_pool = ln.min(active.div_ceil(2).max(1)).max(1);
                let low = low_candidates[(slice_shift as usize) % low_pool];
                chosen[Lane::Low.index()] = low;
                claimed[low] = true;
            }
        }

        if allow_variations || !constraints.locked_lane[Lane::High.index()] {
            let used = constraints.used_for_lane(count, &claimed, Lane::High);
            let mut bright_candidates = [0usize; MAX_SLICES];
            let mut bn = 0usize;
            for slot in (0..active).rev() {
                let index = ranked[slot];
                if !used[index] {
                    bright_candidates[bn] = index;
                    bn += 1;
                }
            }
            if bn > 0 {
                let high_pool = bn.min(active.div_ceil(2).max(1)).max(1);
                let h_pick = ((hash01(u32::from(slice_shift), 912, active as u32)
                    * high_pool as f32) as usize)
                    .min(high_pool - 1);
                let bright = bright_candidates[h_pick];
                chosen[Lane::High.index()] = bright;
                claimed[bright] = true;
            }
        }

        if allow_variations || !constraints.locked_lane[Lane::Mid.index()] {
            let used = constraints.used_for_lane(count, &claimed, Lane::Mid);
            let mut rest = [0usize; MAX_SLICES];
            let mut n = 0usize;
            for &index in &ranked[..active] {
                if !used[index] {
                    rest[n] = index;
                    n += 1;
                }
            }
            if n == 0 {
                chosen[Lane::Mid.index()] = chosen[Lane::Low.index()];
            } else {
                let m_pick = ((hash01(u32::from(slice_shift), 913, active as u32) * n as f32)
                    as usize)
                    .min(n - 1);
                let mid = rest[m_pick];
                chosen[Lane::Mid.index()] = mid;
                claimed[mid] = true;
            }
        }

        if allow_variations || !constraints.locked_lane[Lane::Extra.index()] {
            let used = constraints.used_for_lane(count, &claimed, Lane::Extra);
            let mut leftovers = [0usize; MAX_SLICES];
            let mut m = 0usize;
            for &index in &ranked[..active] {
                if !used[index] {
                    leftovers[m] = index;
                    m += 1;
                }
            }
            if m == 0 {
                chosen[Lane::Extra.index()] = chosen[Lane::Mid.index()];
            } else {
                let e_pick = ((hash01(u32::from(slice_shift), 914, active as u32) * m as f32)
                    as usize)
                    .min(m - 1);
                chosen[Lane::Extra.index()] = leftovers[e_pick];
            }
        }
        return chosen;
    }

    if allow_variations || !constraints.locked_lane[Lane::Low.index()] {
        let used = constraints.used_for_lane(count, &claimed, Lane::Low);
        if let Some(&low) = ranked[..active].iter().find(|&&index| !used[index]) {
            chosen[Lane::Low.index()] = low;
            claimed[low] = true;
        }
    }
    if allow_variations || !constraints.locked_lane[Lane::High.index()] {
        let used = constraints.used_for_lane(count, &claimed, Lane::High);
        if let Some(&bright) = ranked[..active].iter().rev().find(|&&index| !used[index]) {
            chosen[Lane::High.index()] = bright;
            claimed[bright] = true;
        }
    }

    if allow_variations || !constraints.locked_lane[Lane::Mid.index()] {
        let used = constraints.used_for_lane(count, &claimed, Lane::Mid);
        let mut rest = [0usize; MAX_SLICES];
        let mut n = 0usize;
        for &index in &ranked[..active] {
            if !used[index] {
                rest[n] = index;
                n += 1;
            }
        }
        if n == 0 {
            chosen[Lane::Mid.index()] = chosen[Lane::Low.index()];
        } else {
            let mid = rest[(n - 1) / 2];
            chosen[Lane::Mid.index()] = mid;
            claimed[mid] = true;
        }
    }

    if allow_variations || !constraints.locked_lane[Lane::Extra.index()] {
        let used = constraints.used_for_lane(count, &claimed, Lane::Extra);
        let mut leftovers = [0usize; MAX_SLICES];
        let mut m = 0usize;
        for &index in &ranked[..active] {
            if !used[index] {
                leftovers[m] = index;
                m += 1;
            }
        }
        if m == 0 {
            chosen[Lane::Extra.index()] = chosen[Lane::Mid.index()];
        } else {
            let extra = if groove == 0 || m == 1 {
                leftovers[0]
            } else {
                let choice = (hash01(u32::from(groove), 903, 0) * m as f32) as usize;
                leftovers[choice.min(m - 1)]
            };
            chosen[Lane::Extra.index()] = extra;
        }
    }
    chosen
}

fn bassiness(slice: &SliceInfo) -> f32 {
    slice.low_ratio - slice.high_ratio
}

fn lane_pitch(seed: u32, lane: Lane, global: f32, sound_var: f32) -> f32 {
    let spread = (hash01(seed, 1000, lane.index() as u32) - 0.5) * 14.0 * sound_var;
    let hat_lift = if lane == Lane::High {
        sound_var * 4.0
    } else {
        0.0
    };
    (global + spread + hat_lift).clamp(-24.0, 24.0)
}

fn lane_decay(seed: u32, lane: Lane, global: f32, sound_var: f32) -> f32 {
    let spread = (hash01(seed, 1100, lane.index() as u32) - 0.5) * sound_var;
    let role = match lane {
        Lane::High => 0.48,
        Lane::Low => 0.95,
        Lane::Mid => 0.80,
        Lane::Extra => 0.68,
    };
    // Progressively open every lane's role multiplier toward 1.0 above 25% Decay
    // so the fader responds evenly across its travel instead of bunching at the top.
    let open = ((global - 0.25) / 0.75).clamp(0.0, 1.0);
    let effective_role = role + (1.0 - role) * open;
    let effective_spread = spread * (1.0 - open);
    (global * effective_role + effective_spread).clamp(0.05, 1.0)
}

fn lane_tone(seed: u32, lane: Lane, global: f32, sound_var: f32) -> f32 {
    let spread = (hash01(seed, 1200, lane.index() as u32) - 0.5) * sound_var * 0.7;
    let role = match lane {
        Lane::Low => -0.12,
        Lane::High => 0.18,
        Lane::Mid | Lane::Extra => 0.0,
    };
    (global + role * sound_var + spread).clamp(0.0, 1.0)
}

fn lane_pan(seed: u32, lane: Lane, sound_var: f32) -> f32 {
    let sign = match lane {
        Lane::High => 1.0,
        Lane::Extra => -1.0,
        Lane::Low | Lane::Mid => 0.0,
    };
    let wobble = (hash01(seed, 1300, lane.index() as u32) - 0.5) * 0.28;
    let width = 0.22 + sound_var * 0.38;
    (sign * (width + wobble * (0.35 + sound_var))).clamp(-0.75, 0.75)
}

fn hash01(seed: u32, a: u32, b: u32) -> f32 {
    let mut value = seed
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(a.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(b.wrapping_mul(0xC2B2_AE35));
    value ^= value >> 16;
    value = value.wrapping_mul(0x7FEB_352D);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846C_A68B);
    value ^= value >> 16;
    (value as f32) / (u32::MAX as f32)
}

#[cfg(test)]
fn active_hits(pattern: &Pattern) -> usize {
    let mut count = 0;
    for lane in &pattern.lanes {
        for step in 0..pattern.steps {
            if lane.velocity[step] > 0.0 {
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::{LANE_EXTRA, LANE_HIGH, LANE_LOW, LANE_MID, STEPS_PER_BAR};

    fn dummy_slices(count: usize) -> Vec<SliceInfo> {
        (0..count)
            .map(|index| {
                let brightness = index as f32 / count.max(1) as f32;
                SliceInfo {
                    start: index * 1000,
                    end: index * 1000 + 800 + index * 10,
                    brightness,
                    punch: 3.0,
                    norm_gain: 1.0,
                    lufs: -14.0,
                    rms: 0.0,
                    transient: 0.5,
                    low_ratio: 1.0 - brightness,
                    mid_ratio: 0.35,
                    high_ratio: brightness,
                    seconds: 0.12,
                    attack: 0.12,
                }
            })
            .collect()
    }

    fn role_slice(
        index: usize,
        low: f32,
        mid: f32,
        high: f32,
        seconds: f32,
        brightness: f32,
    ) -> SliceInfo {
        SliceInfo {
            start: index * 2000,
            end: index * 2000 + 1000,
            brightness,
            punch: 4.0,
            norm_gain: 1.0,
            lufs: -14.0,
            rms: 0.0,
            transient: 0.5,
            low_ratio: low,
            mid_ratio: mid,
            high_ratio: high,
            seconds,
            attack: seconds,
        }
    }

    #[test]
    fn role_lanes_stay_when_the_seed_or_groove_changes() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.80, 0.14, 0.06, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.08, 0.50, 0.42, 0.14, 0.50),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.20, 0.75, 0.05, 0.80),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
        ];
        let mut extras = Vec::new();
        for groove in 0..=108u16 {
            let mut groove_extra = None;
            for seed in [1u32, 7, 40, 200, 999] {
                let pattern = generate(
                    &slices,
                    &GenParams {
                        seed,
                        groove,
                        ..GenParams::default()
                    },
                );
                let low = pattern.lanes[LANE_LOW].slice;
                let mid = pattern.lanes[LANE_MID].slice;
                let high = pattern.lanes[LANE_HIGH].slice;
                let extra = pattern.lanes[LANE_EXTRA].slice;
                assert_eq!(low, 0, "groove {groove} seed {seed} moved Low");
                assert_eq!(mid, 2, "groove {groove} seed {seed} moved Mid");
                assert_eq!(high, 4, "groove {groove} seed {seed} moved High");
                let mut ids = [low, mid, high, extra];
                ids.sort_unstable();
                assert!(
                    ids.windows(2).all(|pair| pair[0] != pair[1]),
                    "groove {groove} reused a slice: {ids:?}"
                );
                match groove_extra {
                    None => groove_extra = Some(extra),
                    Some(previous) => assert_eq!(
                        extra, previous,
                        "seed {seed} moved Extra on groove {groove}"
                    ),
                }
            }
            extras.push(groove_extra.unwrap());
        }
        let mut unique = extras.clone();
        unique.sort_unstable();
        unique.dedup();
        assert!(
            unique.len() > 1,
            "the phrase never moved Extra, saw {extras:?}"
        );
    }

    #[test]
    fn an_excluded_slice_hands_its_lane_to_another_and_comes_back() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.80, 0.14, 0.06, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.08, 0.50, 0.42, 0.14, 0.50),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.20, 0.75, 0.05, 0.80),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
        ];
        let params = GenParams::default();
        let free = generate(&slices, &params);
        assert_eq!(free.lanes[LANE_LOW].slice, 0);

        let without_kick = generate_excluding(&slices, &params, 1 << 0);
        let low = without_kick.lanes[LANE_LOW].slice;
        assert_eq!(low, 1, "the next darkest slice takes Low");
        assert_eq!(without_kick.lanes[LANE_LOW].start, slices[1].start);
        for lane in &without_kick.lanes {
            assert_ne!(lane.slice, 0, "an excluded slice was still picked");
        }

        // Restoring is the same as never excluding.
        assert_eq!(generate_excluding(&slices, &params, 0), free);
        // A mask over every slice is ignored rather than leaving lanes empty.
        assert_eq!(generate_excluding(&slices, &params, u64::MAX), free);
    }

    #[test]
    fn a_locked_slice_survives_position_shift_and_sensitivity_changes() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.80, 0.14, 0.06, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.08, 0.50, 0.42, 0.14, 0.50),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.20, 0.75, 0.05, 0.80),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
        ];
        let base = GenParams::default();
        let initial = generate(&slices, &base);
        let pinned = crate::locked::LockedSlice {
            start: initial.lanes[LANE_LOW].start,
            end: initial.lanes[LANE_LOW].end,
            norm_gain: initial.lanes[LANE_LOW].norm_gain,
        };
        let mut locked = crate::locked::Locked::default();
        locked.lock(Lane::Low, pinned);

        // Altering Position and Shift must not move the locked lane.
        let moved = GenParams {
            slice_position: 1.0,
            slice_shift: 5,
            ..base
        };
        let with_lock = generate_with_locks(&slices, &moved, 0, &locked);
        assert_eq!(with_lock.lanes[LANE_LOW].start, pinned.start);
        assert_eq!(with_lock.lanes[LANE_LOW].end, pinned.end);
        // No unlocked lane should steal the locked slice.
        for lane in [LANE_MID, LANE_HIGH, LANE_EXTRA] {
            assert!(
                !pinned.overlaps(with_lock.lanes[lane].start, with_lock.lanes[lane].end),
                "unlocked lane {lane} overlapped locked Low slice"
            );
        }

        // Altering Sensitivity (a different slice list without slice 0) still keeps Low pinned.
        let resliced = &slices[2..];
        let after_sensitivity = generate_with_locks(resliced, &moved, 0, &locked);
        assert_eq!(after_sensitivity.lanes[LANE_LOW].start, pinned.start);
        assert_eq!(after_sensitivity.lanes[LANE_LOW].end, pinned.end);

        // Unlocking lets the algorithm select another slice as normal.
        locked.unlock(Lane::Low);
        let unlocked = generate_with_locks(resliced, &moved, 0, &locked);
        assert_ne!(unlocked.lanes[LANE_LOW].start, pinned.start);
        assert_eq!(
            unlocked.lanes[LANE_LOW].start,
            generate(resliced, &moved).lanes[LANE_LOW].start
        );
    }

    #[test]
    fn a_tone_keeps_its_order_and_the_phrase_moves_only_extra() {
        // Bassiness spans 0.05, under the kit threshold, so roles stay off.
        let slices: Vec<SliceInfo> = (0..6)
            .map(|index| {
                let bass = 0.10 - index as f32 * 0.01;
                role_slice(index, 0.30 + bass, 0.30, 0.30, 0.20, 0.30)
            })
            .collect();
        let mut extras = Vec::new();
        for groove in 0..=40u16 {
            for seed in [1u32, 50, 900] {
                let pattern = generate(
                    &slices,
                    &GenParams {
                        seed,
                        groove,
                        ..GenParams::default()
                    },
                );
                assert_eq!(pattern.lanes[LANE_LOW].slice, 0, "groove {groove}");
                assert_eq!(pattern.lanes[LANE_MID].slice, 2, "groove {groove}");
                assert_eq!(pattern.lanes[LANE_HIGH].slice, 5, "groove {groove}");
                if seed == 1 {
                    extras.push(pattern.lanes[LANE_EXTRA].slice);
                } else {
                    assert_eq!(
                        pattern.lanes[LANE_EXTRA].slice, extras[groove as usize],
                        "seed {seed} moved Extra on groove {groove}"
                    );
                }
            }
        }
        let mut unique = extras.clone();
        unique.sort_unstable();
        unique.dedup();
        assert!(unique.len() > 1, "the phrase never moved Extra: {extras:?}");
    }

    #[test]
    fn same_seed_rebuilds_the_same_pattern() {
        let slices = dummy_slices(12);
        let params = GenParams::default();
        let a = generate(&slices, &params);
        let b = generate(&slices, &params);
        assert_eq!(a, b);
    }

    #[test]
    fn randomize_changes_the_pattern() {
        let slices = dummy_slices(12);
        let mut params = GenParams {
            density: 0.7,
            pattern_var: 0.4,
            ..GenParams::default()
        };
        let first = generate(&slices, &params);
        params.seed = 99;
        let second = generate(&slices, &params);
        assert_ne!(first, second);
    }

    #[test]
    fn full_symmetry_mirrors_each_bar() {
        let slices = dummy_slices(8);
        let params = GenParams {
            symmetry: 1.0,
            pattern_var: 0.0,
            density: 0.8,
            bars: 1,
            ..GenParams::default()
        };
        let pattern = generate(&slices, &params);
        for lane in 0..LANES {
            for step in 0..8 {
                assert_eq!(
                    pattern.lanes[lane].velocity[step],
                    pattern.lanes[lane].velocity[step + 8],
                    "lane {lane} step {step}"
                );
            }
        }
    }

    #[test]
    fn density_increases_the_number_of_hits() {
        let slices = dummy_slices(10);
        let mut sparse = 0;
        let mut dense = 0;
        for seed in 1..16 {
            let low = generate(
                &slices,
                &GenParams {
                    seed,
                    density: 0.05,
                    syncopation: 0.0,
                    symmetry: 0.0,
                    pattern_var: 0.2,
                    ..GenParams::default()
                },
            );
            let high = generate(
                &slices,
                &GenParams {
                    seed,
                    density: 0.95,
                    syncopation: 0.0,
                    symmetry: 0.0,
                    pattern_var: 0.2,
                    ..GenParams::default()
                },
            );
            sparse += active_hits(&low);
            dense += active_hits(&high);
        }
        assert!(dense > sparse, "dense {dense} sparse {sparse}");
    }

    #[test]
    fn zero_pattern_variation_keeps_bar_two_anchored_with_turnaround() {
        let slices = dummy_slices(6);
        let pattern = generate(
            &slices,
            &GenParams {
                bars: 2,
                pattern_var: 0.0,
                symmetry: 0.35,
                density: 0.7,
                ..GenParams::default()
            },
        );
        assert_eq!(pattern.steps, 32);
        assert_eq!(pattern.beat, Beat::FourFour);
        let anchor_end = (STEPS_PER_BAR * 3) / 4;
        for lane in 0..LANES {
            for step in 0..anchor_end {
                assert_eq!(
                    pattern.lanes[lane].velocity[step],
                    pattern.lanes[lane].velocity[STEPS_PER_BAR + step]
                );
            }
        }
        // Final turnaround quarter evolves across the 2-bar phrase rather than cloning bar 1.
        let turnaround_differs = (0..LANES).any(|lane| {
            (anchor_end..STEPS_PER_BAR).any(|step| {
                pattern.lanes[lane].velocity[step]
                    != pattern.lanes[lane].velocity[STEPS_PER_BAR + step]
            })
        });
        assert!(turnaround_differs, "expected bar 2 turnaround variation");
    }

    #[test]
    fn positive_syncopation_favors_offbeats() {
        let slices = dummy_slices(10);
        let mut straight = 0;
        let mut pushed = 0;
        for seed in 1..24 {
            for (sync, counter) in [(-1.0, &mut straight), (1.0, &mut pushed)] {
                let pattern = generate(
                    &slices,
                    &GenParams {
                        seed,
                        density: 0.75,
                        syncopation: sync,
                        symmetry: 0.0,
                        pattern_var: 0.15,
                        ..GenParams::default()
                    },
                );
                for lane in &pattern.lanes {
                    for step in 0..pattern.steps {
                        if step % 2 == 1 && lane.velocity[step] > 0.0 {
                            *counter += 1;
                        }
                    }
                }
            }
        }
        assert!(pushed > straight, "pushed {pushed} straight {straight}");
    }

    #[test]
    fn other_beats_change_the_length() {
        let slices = dummy_slices(4);
        assert_eq!(GenParams::default().bars, 2);
        let three = generate(
            &slices,
            &GenParams {
                beat: Beat::ThreeFour,
                bars: 1,
                ..GenParams::default()
            },
        );
        assert_eq!(three.steps, 12);
        let compound = generate(
            &slices,
            &GenParams {
                beat: Beat::SixEight,
                bars: 2,
                ..GenParams::default()
            },
        );
        assert_eq!(compound.steps, 12);
        let trips = generate(
            &slices,
            &GenParams {
                beat: Beat::Triplets,
                bars: 1,
                ..GenParams::default()
            },
        );
        assert_eq!(trips.steps, 12);
    }

    #[test]
    fn every_beat_still_hears_the_macros() {
        let slices = dummy_slices(8);
        for beat in Beat::ALL {
            let mut sparse = 0;
            let mut dense = 0;
            let mut sync_changed = false;
            for seed in 1..20 {
                sparse += active_hits(&generate(
                    &slices,
                    &GenParams {
                        seed,
                        beat,
                        density: 0.05,
                        syncopation: 0.0,
                        symmetry: 0.0,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                ));
                dense += active_hits(&generate(
                    &slices,
                    &GenParams {
                        seed,
                        beat,
                        density: 0.95,
                        syncopation: 0.0,
                        symmetry: 0.0,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                ));
                let straight = generate(
                    &slices,
                    &GenParams {
                        seed,
                        beat,
                        syncopation: -1.0,
                        symmetry: 0.0,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                );
                let pushed = generate(
                    &slices,
                    &GenParams {
                        seed,
                        beat,
                        syncopation: 1.0,
                        symmetry: 0.0,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                );
                if straight.lanes != pushed.lanes {
                    sync_changed = true;
                }
            }
            assert!(
                dense > sparse,
                "{} density {dense} vs {sparse}",
                beat.label()
            );
            assert!(sync_changed, "{} ignores syncopation", beat.label());

            let per_bar = beat.steps_per_bar();
            let mirrored = generate(
                &slices,
                &GenParams {
                    beat,
                    symmetry: 1.0,
                    pattern_var: 0.0,
                    density: 0.8,
                    ..GenParams::default()
                },
            );
            let half = per_bar / 2;
            for lane in 0..LANES {
                for step in half..per_bar {
                    assert_eq!(
                        mirrored.lanes[lane].velocity[step],
                        mirrored.lanes[lane].velocity[step - half],
                        "{} symmetry lane {lane} step {step}",
                        beat.label()
                    );
                }
            }

            let repeated = generate(
                &slices,
                &GenParams {
                    beat,
                    bars: 2,
                    pattern_var: 0.0,
                    symmetry: 0.4,
                    density: 0.7,
                    ..GenParams::default()
                },
            );
            let anchor_end = (per_bar * 3) / 4;
            for lane in 0..LANES {
                for step in 0..anchor_end {
                    assert_eq!(
                        repeated.lanes[lane].velocity[step],
                        repeated.lanes[lane].velocity[per_bar + step],
                        "{} pattern variation lane {lane} step {step}",
                        beat.label()
                    );
                }
            }

            let flat = generate(
                &slices,
                &GenParams {
                    beat,
                    pitch: 0.0,
                    decay: 0.4,
                    tone: 0.3,
                    sound_var: 0.0,
                    ..GenParams::default()
                },
            );
            let lifted = generate(
                &slices,
                &GenParams {
                    beat,
                    pitch: 7.0,
                    decay: 0.9,
                    tone: 0.85,
                    sound_var: 0.0,
                    ..GenParams::default()
                },
            );
            let spread = generate(
                &slices,
                &GenParams {
                    beat,
                    pitch: 0.0,
                    sound_var: 1.0,
                    ..GenParams::default()
                },
            );
            for lane in 0..LANES {
                assert!(
                    (flat.lanes[lane].pitch).abs() < 0.001,
                    "{} sound variation still pitches lane {lane}",
                    beat.label()
                );
                assert!(
                    (lifted.lanes[lane].pitch - 7.0).abs() < 0.001,
                    "{} pitch",
                    beat.label()
                );
                assert!(
                    lifted.lanes[lane].decay > flat.lanes[lane].decay,
                    "{} decay",
                    beat.label()
                );
                assert!(
                    lifted.lanes[lane].tone > flat.lanes[lane].tone,
                    "{} tone",
                    beat.label()
                );
            }
            assert_ne!(
                spread.lanes.map(|lane| lane.pitch),
                flat.lanes.map(|lane| lane.pitch),
                "{} sound variation",
                beat.label()
            );
        }
    }

    #[test]
    fn full_symmetry_mirrors_six_eight() {
        let slices = dummy_slices(4);
        let pattern = generate(
            &slices,
            &GenParams {
                beat: Beat::SixEight,
                bars: 1,
                symmetry: 1.0,
                pattern_var: 0.0,
                density: 0.8,
                ..GenParams::default()
            },
        );
        assert_eq!(pattern.steps, 6);
        for lane in 0..LANES {
            for step in 0..3 {
                assert_eq!(
                    pattern.lanes[lane].velocity[step],
                    pattern.lanes[lane].velocity[step + 3],
                    "lane {lane} step {step}"
                );
            }
        }
    }

    fn velocities(pattern: &Pattern) -> [[f32; crate::score::MAX_STEPS]; LANES] {
        std::array::from_fn(|lane| pattern.lanes[lane].velocity)
    }

    fn phrase(groove: u16, beat: Beat, bars: usize) -> Pattern {
        generate(
            &dummy_slices(4),
            &GenParams {
                groove,
                beat,
                bars,
                ..GenParams::default()
            },
        )
    }

    #[test]
    fn library_pivots_are_the_default_macros() {
        let defaults = GenParams::default();
        assert_eq!(defaults.density, LIBRARY_DENSITY);
        assert_eq!(defaults.syncopation, LIBRARY_SYNC);
        assert_eq!(defaults.symmetry, LIBRARY_SYMMETRY);
        assert_eq!(defaults.pattern_var, LIBRARY_VARIATION);
        assert_eq!(defaults.groove, 0);
    }

    #[test]
    fn the_seed_does_not_rewrite_a_library_phrase() {
        let slices = dummy_slices(6);
        let first = generate(
            &slices,
            &GenParams {
                groove: 1,
                sound_var: 0.25,
                ..GenParams::default()
            },
        );
        let second = generate(
            &slices,
            &GenParams {
                groove: 1,
                seed: 99,
                sound_var: 0.25,
                ..GenParams::default()
            },
        );
        assert_eq!(velocities(&first), velocities(&second));
        let grown = GenParams {
            groove: 1,
            density: 1.0,
            syncopation: 1.0,
            symmetry: 0.0,
            ..GenParams::default()
        };
        let grown_seed = generate(&slices, &grown);
        let grown_other = generate(&slices, &GenParams { seed: 99, ..grown });
        assert_eq!(velocities(&grown_seed), velocities(&grown_other));
        for lane in 0..LANES {
            assert_eq!(first.lanes[lane].slice, second.lanes[lane].slice);
        }
        assert_ne!(first.lanes[0].pitch, second.lanes[0].pitch);
    }

    #[test]
    fn a_library_phrase_is_not_the_free_pattern() {
        let slices = dummy_slices(6);
        let free = generate(&slices, &GenParams::default());
        let library = generate(
            &slices,
            &GenParams {
                groove: 1,
                ..GenParams::default()
            },
        );
        assert_ne!(velocities(&free), velocities(&library));
    }

    #[test]
    fn shorter_meters_keep_the_start_of_the_phrase() {
        let four = phrase(1, Beat::FourFour, 1);
        let two = phrase(1, Beat::TwoFour, 1);
        let three = phrase(1, Beat::ThreeFour, 1);
        for lane in 0..LANES {
            for step in 0..8 {
                assert_eq!(
                    two.lanes[lane].velocity[step], four.lanes[lane].velocity[step],
                    "2/4 lane {lane} step {step}"
                );
            }
            for step in 0..12 {
                assert_eq!(
                    three.lanes[lane].velocity[step], four.lanes[lane].velocity[step],
                    "3/4 lane {lane} step {step}"
                );
            }
        }
    }

    #[test]
    fn longer_meters_read_the_phrase_from_the_top() {
        let four = phrase(1, Beat::FourFour, 1);
        let five = phrase(1, Beat::FiveFour, 1);
        let nine = phrase(1, Beat::NineEight, 1);
        let twelve = phrase(1, Beat::TwelveEight, 1);
        for lane in 0..LANES {
            for step in 0..16 {
                assert_eq!(
                    five.lanes[lane].velocity[step], four.lanes[lane].velocity[step],
                    "5/4 lane {lane} step {step}"
                );
            }
            for step in 0..4 {
                assert_eq!(
                    five.lanes[lane].velocity[16 + step],
                    four.lanes[lane].velocity[step],
                    "5/4 wrap lane {lane} step {step}"
                );
            }
            assert_eq!(
                nine.lanes[lane].velocity[8], nine.lanes[lane].velocity[0],
                "9/8 wrap lane {lane}"
            );
            for step in 0..4 {
                assert_eq!(
                    twelve.lanes[lane].velocity[8 + step],
                    twelve.lanes[lane].velocity[step],
                    "12/8 wrap lane {lane} step {step}"
                );
            }
        }
        assert_eq!(five.steps, 20);
        assert_eq!(nine.steps, 9);
        assert_eq!(twelve.steps, 12);
    }

    #[test]
    fn library_density_opens_the_phrase_gradually() {
        let slices = dummy_slices(6);
        for groove in [1u16, 2, 50, 108] {
            let mut counts = Vec::new();
            for step in 0..=20 {
                let density = step as f32 / 20.0;
                let count = active_hits(&generate(
                    &slices,
                    &GenParams {
                        groove,
                        density,
                        symmetry: LIBRARY_SYMMETRY,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                ));
                counts.push(count);
            }
            let full = *counts.last().unwrap();
            let pivot = (LIBRARY_DENSITY * 20.0).round() as usize;
            let at_phrase = counts[pivot];
            assert_eq!(
                counts[0], 0,
                "groove {groove} plays at density 0: {counts:?}"
            );
            assert!(
                at_phrase >= 4,
                "groove {groove} phrase has {at_phrase} notes: {counts:?}"
            );
            assert!(
                full > at_phrase,
                "groove {groove} adds nothing above the phrase: {counts:?}"
            );
            let mut grow = 0usize;
            for window in counts[pivot..].windows(2) {
                grow = grow.max(window[1] - window[0]);
            }
            let added = full - at_phrase;
            assert!(
                grow * 2 <= added,
                "groove {groove} added {grow} of {added} in one step: {counts:?}"
            );
            let mut thin = 0usize;
            for window in counts[..=pivot].windows(2) {
                thin = thin.max(window[1] - window[0]);
            }
            assert!(
                thin * 2 <= at_phrase,
                "groove {groove} jumped by {thin} of {at_phrase}: {counts:?}"
            );
            for window in counts.windows(2) {
                assert!(
                    window[1] >= window[0],
                    "groove {groove} thinned as density rose: {counts:?}"
                );
            }
        }
    }

    #[test]
    fn library_macros_still_move_every_meter() {
        let mut sparse = 0;
        let mut dense = 0;
        for beat in Beat::ALL {
            let mut sync_changed = false;
            for groove in 1..=8u16 {
                sparse += active_hits(&generate(
                    &dummy_slices(4),
                    &GenParams {
                        groove,
                        beat,
                        density: 0.05,
                        syncopation: LIBRARY_SYNC,
                        symmetry: LIBRARY_SYMMETRY,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                ));
                dense += active_hits(&generate(
                    &dummy_slices(4),
                    &GenParams {
                        groove,
                        beat,
                        density: 0.95,
                        syncopation: LIBRARY_SYNC,
                        symmetry: LIBRARY_SYMMETRY,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                ));
                let straight = phrase_with(groove, beat, -1.0, 0.2);
                let pushed = phrase_with(groove, beat, 1.0, 0.2);
                if velocities(&straight) != velocities(&pushed) {
                    sync_changed = true;
                }
                let mirrored = generate(
                    &dummy_slices(4),
                    &GenParams {
                        groove,
                        beat,
                        symmetry: 1.0,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                );
                let per_bar = beat.steps_per_bar();
                let half = per_bar / 2;
                for lane in 0..LANES {
                    for step in half..per_bar {
                        assert_eq!(
                            mirrored.lanes[lane].velocity[step],
                            mirrored.lanes[lane].velocity[step - half],
                            "{} groove {groove} lane {lane} step {step}",
                            beat.label()
                        );
                    }
                }
                let two_bar = generate(
                    &dummy_slices(4),
                    &GenParams {
                        groove,
                        beat,
                        bars: 2,
                        pattern_var: 0.0,
                        symmetry: LIBRARY_SYMMETRY,
                        ..GenParams::default()
                    },
                );
                assert_eq!(two_bar.steps, per_bar * 2);
                // Native bar 2 is preserved from the MIDI phrase rather than overwritten with bar 1.
                let varied = generate(
                    &dummy_slices(4),
                    &GenParams {
                        groove,
                        beat,
                        bars: 2,
                        pattern_var: 0.8,
                        symmetry: LIBRARY_SYMMETRY,
                        ..GenParams::default()
                    },
                );
                assert_ne!(
                    velocities(&two_bar),
                    velocities(&varied),
                    "{} pattern_var groove {groove}",
                    beat.label()
                );
                // Every 2-bar library groove must have bar 2 musically distinct from bar 1.
                let bar2_differs = (0..LANES).any(|lane| {
                    (0..per_bar).any(|step| {
                        (two_bar.lanes[lane].velocity[step]
                            - two_bar.lanes[lane].velocity[per_bar + step])
                            .abs()
                            > 1.0e-4
                            || two_bar.lanes[lane].flam[step]
                                != two_bar.lanes[lane].flam[per_bar + step]
                    })
                });
                assert!(
                    bar2_differs,
                    "{} groove {groove} repeated bar 1 verbatim in bar 2",
                    beat.label()
                );
            }
            assert!(sync_changed, "{} ignores syncopation", beat.label());
        }
        assert!(dense > sparse, "library density {dense} vs {sparse}");
    }

    fn phrase_with(groove: u16, beat: Beat, syncopation: f32, pattern_var: f32) -> Pattern {
        generate(
            &dummy_slices(4),
            &GenParams {
                groove,
                beat,
                syncopation,
                pattern_var,
                ..GenParams::default()
            },
        )
    }

    #[test]
    fn macro_knobs_meet_at_the_phrase() {
        assert_eq!(density_macro(0.0), LIBRARY_DENSITY);
        assert_eq!(density_macro(-0.5), 0.0);
        assert_eq!(density_macro(0.5), 1.0);
        assert_eq!(sync_macro(0.0), LIBRARY_SYNC);
        assert_eq!(sync_macro(-0.5), -1.0);
        assert_eq!(sync_macro(0.5), 1.0);
        assert_eq!(symmetry_macro(0.0), LIBRARY_SYMMETRY);
        assert_eq!(symmetry_macro(-0.5), 0.0);
        assert_eq!(symmetry_macro(0.5), 1.0);
    }

    #[test]
    fn density_above_the_phrase_keeps_every_written_note() {
        let slices = dummy_slices(6);
        for groove in [1u16, 2, 50, 108] {
            let phrase = generate(
                &slices,
                &GenParams {
                    groove,
                    pattern_var: 0.0,
                    ..GenParams::default()
                },
            );
            let dense = generate(
                &slices,
                &GenParams {
                    groove,
                    density: 1.0,
                    pattern_var: 0.0,
                    ..GenParams::default()
                },
            );
            let mut added = 0;
            for lane in 0..LANES {
                for step in 0..phrase.steps {
                    let before = phrase.lanes[lane].velocity[step];
                    let after = dense.lanes[lane].velocity[step];
                    if before > 0.0 {
                        assert_eq!(
                            after, before,
                            "groove {groove} lane {lane} step {step} dropped a phrase note"
                        );
                    } else if after > 0.0 {
                        added += 1;
                    }
                }
            }
            assert!(added > 0, "groove {groove} added nothing above the phrase");
        }
    }

    #[test]
    fn syncopation_above_the_phrase_adds_offbeats() {
        let slices = dummy_slices(4);
        let mut added = 0;
        for groove in 1..=grooves::COUNT as u16 {
            let base = generate(
                &slices,
                &GenParams {
                    groove,
                    pattern_var: 0.0,
                    ..GenParams::default()
                },
            );
            let pushed = generate(
                &slices,
                &GenParams {
                    groove,
                    syncopation: 1.0,
                    pattern_var: 0.0,
                    ..GenParams::default()
                },
            );
            let beat = Beat::FourFour;
            for lane in 0..LANES {
                for step in 0..base.steps {
                    let before = base.lanes[lane].velocity[step];
                    let after = pushed.lanes[lane].velocity[step];
                    if before > 0.0 {
                        assert_eq!(after, before, "groove {groove} lane {lane} step {step}");
                    } else if after > 0.0 {
                        assert!(
                            is_offbeat(beat.place(step)),
                            "groove {groove} lane {lane} step {step} is not an offbeat"
                        );
                        added += 1;
                    }
                }
            }
        }
        assert!(added > 0, "syncopation added no offbeats");
    }

    #[test]
    fn negative_syncopation_thins_offbeats_progressively() {
        let slices = dummy_slices(4);
        let beat = Beat::FourFour;
        let offbeat_hits = |knob: f32| -> usize {
            let sync = sync_macro(knob);
            let mut total = 0;
            for groove in 1..=grooves::COUNT as u16 {
                let pat = generate(
                    &slices,
                    &GenParams {
                        groove,
                        syncopation: sync,
                        pattern_var: 0.0,
                        ..GenParams::default()
                    },
                );
                for lane in 0..LANES {
                    for step in 0..pat.steps {
                        if is_offbeat(beat.place(step)) && pat.lanes[lane].velocity[step] > 0.0 {
                            total += 1;
                        }
                    }
                }
            }
            total
        };
        let at_0 = offbeat_hits(0.0);
        let at_15 = offbeat_hits(-0.15);
        let at_30 = offbeat_hits(-0.30);
        let at_45 = offbeat_hits(-0.45);
        let at_50 = offbeat_hits(-0.50);
        assert!(at_0 > at_15, "expected thinning by -15%: {at_0} vs {at_15}");
        assert!(at_15 > at_30, "expected thinning by -30%: {at_15} vs {at_30}");
        assert!(at_30 > at_45, "expected thinning by -45%: {at_30} vs {at_45}");
        assert!(at_45 > at_50, "expected thinning by -50%: {at_45} vs {at_50}");
        assert_eq!(at_50, 0, "expected all offbeats removed at -50%");
    }

    #[test]
    fn symmetry_below_the_phrase_opens_the_second_half() {
        let slices = dummy_slices(4);
        let mut opened = 0;
        for groove in 1..=grooves::COUNT as u16 {
            let base = generate(
                &slices,
                &GenParams {
                    groove,
                    pattern_var: 0.0,
                    ..GenParams::default()
                },
            );
            let broken = generate(
                &slices,
                &GenParams {
                    groove,
                    symmetry: 0.0,
                    pattern_var: 0.0,
                    ..GenParams::default()
                },
            );
            let half = base.beat.steps_per_bar() / 2;
            for lane in 0..LANES {
                for step in 0..half {
                    assert_eq!(
                        broken.lanes[lane].velocity[step], base.lanes[lane].velocity[step],
                        "groove {groove} lane {lane} step {step} rewrote the first half"
                    );
                }
                for step in half..base.steps {
                    let before = base.lanes[lane].velocity[step];
                    let after = broken.lanes[lane].velocity[step];
                    let left = base.lanes[lane].velocity[step - half];
                    if before > 0.0 && (before - left).abs() <= 1.0e-4 && after == 0.0 {
                        opened += 1;
                    } else if before > 0.0 && (before - left).abs() > 1.0e-4 {
                        assert_eq!(
                            after, before,
                            "groove {groove} lane {lane} step {step} dropped a hit that already differed"
                        );
                    }
                    if before == 0.0 {
                        assert_eq!(after, 0.0, "groove {groove} filled a rest");
                    }
                }
            }
        }
        assert!(
            opened > 0,
            "negative symmetry left every matching hit in place"
        );
    }

    #[test]
    fn variation_mutates_library_grooves() {
        let slices = dummy_slices(6);
        let mut changed_steps = 0;
        for groove in 1..=8u16 {
            let base = generate(
                &slices,
                &GenParams {
                    groove,
                    pattern_var: LIBRARY_VARIATION,
                    ..GenParams::default()
                },
            );
            let varied = generate(
                &slices,
                &GenParams {
                    groove,
                    pattern_var: 1.0,
                    ..GenParams::default()
                },
            );
            for lane in 0..LANES {
                for step in 0..base.steps {
                    let was_hit = base.lanes[lane].velocity[step] > 0.0;
                    let is_hit = varied.lanes[lane].velocity[step] > 0.0;
                    if was_hit != is_hit {
                        changed_steps += 1;
                    }
                }
            }
        }
        assert!(
            changed_steps > 0,
            "high variation left every library groove's hit positions unchanged"
        );
    }

    #[test]
    fn slice_position_pulls_picks_toward_start_or_end() {
        // Two identical kits: indices 0..4 at the start, indices 8..12 at the end.
        let mut slices = Vec::new();
        for i in 0..12 {
            let role = i % 4;
            let (low, mid, high, brightness) = match role {
                0 => (0.85, 0.12, 0.03, 0.10),
                1 => (0.10, 0.72, 0.18, 0.45),
                2 => (0.04, 0.16, 0.80, 0.90),
                _ => (0.30, 0.45, 0.25, 0.40),
            };
            slices.push(SliceInfo {
                start: i * 10_000,
                end: (i + 1) * 10_000,
                brightness,
                punch: 3.5,
                norm_gain: 1.0,
                lufs: -14.0,
                rms: 0.0,
                transient: 0.5,
                low_ratio: low,
                mid_ratio: mid,
                high_ratio: high,
                seconds: 0.22,
                attack: 0.04,
            });
        }

        let early = generate(
            &slices,
            &GenParams {
                slice_position: -0.5,
                ..GenParams::default()
            },
        );
        let late = generate(
            &slices,
            &GenParams {
                slice_position: 0.5,
                ..GenParams::default()
            },
        );
        let early_sum: usize = early.lanes.iter().map(|l| l.slice).sum();
        let late_sum: usize = late.lanes.iter().map(|l| l.slice).sum();
        assert!(
            early_sum < late_sum,
            "early picks {early_sum} should sit earlier than late picks {late_sum}"
        );
    }

    #[test]
    fn slice_shift_picks_distinct_kits_and_zero_matches_default() {
        let slices = dummy_slices(12);
        let base = generate(&slices, &GenParams::default());
        let explicit_default = generate(
            &slices,
            &GenParams {
                slice_position: 0.0,
                slice_shift: 0,
                ..GenParams::default()
            },
        );
        assert_eq!(base, explicit_default);

        let base_picks: [usize; LANES] = std::array::from_fn(|i| base.lanes[i].slice);
        let mut distinct = std::collections::HashSet::new();
        distinct.insert(base_picks);
        for shift in 1..=16u16 {
            let shifted = generate(
                &slices,
                &GenParams {
                    slice_shift: shift,
                    ..GenParams::default()
                },
            );
            let picks: [usize; LANES] = std::array::from_fn(|i| shifted.lanes[i].slice);
            // All 4 lanes should pick distinct slices when 12 slices are available.
            let unique_lanes: std::collections::HashSet<usize> = picks.into_iter().collect();
            assert_eq!(unique_lanes.len(), LANES, "shift {shift} reused a slice: {picks:?}");
            distinct.insert(picks);
        }
        assert!(
            distinct.len() >= 8,
            "expected varied kits across shifts, only got {}",
            distinct.len()
        );
    }

    #[test]
    fn uniform_sound_responds_to_slice_position_and_shift() {
        // Uniform slices (no distinct roles -> spread_by_tone path).
        let slices: Vec<SliceInfo> = (0..12)
            .map(|i| SliceInfo {
                start: i * 10_000,
                end: (i + 1) * 10_000,
                brightness: 0.30 + (i % 4) as f32 * 0.01,
                punch: 1.5,
                norm_gain: 1.0,
                lufs: -14.0,
                rms: 0.0,
                transient: 0.5,
                low_ratio: 0.34 + (i % 4) as f32 * 0.01,
                mid_ratio: 0.33,
                high_ratio: 0.33 - (i % 4) as f32 * 0.01,
                seconds: 0.25,
                attack: 0.08,
            })
            .collect();

        let early = generate(
            &slices,
            &GenParams {
                slice_position: -0.5,
                ..GenParams::default()
            },
        );
        let late = generate(
            &slices,
            &GenParams {
                slice_position: 0.5,
                ..GenParams::default()
            },
        );
        let early_sum: usize = early.lanes.iter().map(|l| l.slice).sum();
        let late_sum: usize = late.lanes.iter().map(|l| l.slice).sum();
        assert!(early_sum < late_sum, "early {early_sum} vs late {late_sum}");

        let base = generate(&slices, &GenParams::default());
        let shifted = generate(
            &slices,
            &GenParams {
                slice_shift: 1,
                ..GenParams::default()
            },
        );
        let base_picks: [usize; LANES] = std::array::from_fn(|i| base.lanes[i].slice);
        let shifted_picks: [usize; LANES] = std::array::from_fn(|i| shifted.lanes[i].slice);
        assert_ne!(base_picks, shifted_picks);
    }

    #[test]
    fn fills_up_to_eight_distinct_slices_across_lanes_respecting_locks_and_excludes() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.82, 0.13, 0.05, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.10, 0.52, 0.38, 0.15, 0.48),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.18, 0.77, 0.05, 0.82),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
            role_slice(7, 0.20, 0.50, 0.30, 0.19, 0.42),
            role_slice(8, 0.84, 0.11, 0.05, 0.29, 0.09),
            role_slice(9, 0.04, 0.17, 0.79, 0.04, 0.84),
        ];
        let pattern = generate(&slices, &GenParams::default());

        let mut seen = std::collections::HashSet::new();
        let mut total = 0usize;
        for lane in &pattern.lanes {
            let count = lane.active_slot_count();
            assert!(count >= 1);
            total += count;
            for hit in 0..count {
                let slot = lane.slot_for_hit(hit);
                assert!(seen.insert(slot.slice), "duplicate slice {}", slot.slice);
            }
        }
        assert_eq!(total, MAX_ACTIVE_SLICES, "expected 8 active slices across 4 lanes");

        // Excluding a slice keeps it out of every lane's primary and variation slots.
        let excluded_idx = 1usize;
        let without = generate_excluding(&slices, &GenParams::default(), 1 << excluded_idx);
        for lane in &without.lanes {
            for hit in 0..lane.active_slot_count() {
                assert_ne!(lane.slot_for_hit(hit).slice, excluded_idx);
            }
        }

        // Locking a lane's primary slice keeps it pinned, leaves every lane's
        // slice assignment unchanged, and still allows unlocked variations.
        let mut locked = crate::locked::Locked::default();
        locked.lock(
            Lane::Low,
            crate::locked::LockedSlice {
                start: pattern.lanes[LANE_LOW].start,
                end: pattern.lanes[LANE_LOW].end,
                norm_gain: pattern.lanes[LANE_LOW].norm_gain,
            },
        );
        let with_lock = generate_with_locks(&slices, &GenParams::default(), 0, &locked);
        assert_eq!(with_lock.lanes[LANE_LOW].start, pattern.lanes[LANE_LOW].start);
        assert!(
            with_lock.lanes[LANE_LOW].active_slot_count() > 1,
            "locked lane should still receive unlocked variation slices"
        );
        for lane in Lane::ALL {
            let before = &pattern.lanes[lane.index()];
            let after = &with_lock.lanes[lane.index()];
            assert_eq!(
                after.active_slot_count(),
                before.active_slot_count(),
                "locking Low's current slice changed slot count on {lane:?}"
            );
            for hit in 0..before.active_slot_count() {
                assert_eq!(
                    after.slot_for_hit(hit).slice,
                    before.slot_for_hit(hit).slice,
                    "locking Low's current slice moved slot {hit} on {lane:?}"
                );
            }
        }
    }

    #[test]
    fn locking_primary_slice_does_not_perturb_other_lanes_with_groove_or_shift() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.82, 0.13, 0.05, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.10, 0.52, 0.38, 0.15, 0.48),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.18, 0.77, 0.05, 0.82),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
            role_slice(7, 0.20, 0.50, 0.30, 0.19, 0.42),
            role_slice(8, 0.84, 0.11, 0.05, 0.29, 0.09),
            role_slice(9, 0.04, 0.17, 0.79, 0.04, 0.84),
        ];

        for params in [
            GenParams {
                groove: 7,
                ..GenParams::default()
            },
            GenParams {
                groove: 12,
                slice_shift: 3,
                ..GenParams::default()
            },
        ] {
            let before = generate(&slices, &params);
            let mut locked = crate::locked::Locked::default();
            locked.lock(
                Lane::Low,
                crate::locked::LockedSlice {
                    start: before.lanes[LANE_LOW].start,
                    end: before.lanes[LANE_LOW].end,
                    norm_gain: before.lanes[LANE_LOW].norm_gain,
                },
            );
            let after = generate_with_locks(&slices, &params, 0, &locked);
            for lane in Lane::ALL {
                let b = &before.lanes[lane.index()];
                let a = &after.lanes[lane.index()];
                assert_eq!(
                    a.active_slot_count(),
                    b.active_slot_count(),
                    "locking Low changed slot count on {lane:?} for {params:?}"
                );
                for hit in 0..b.active_slot_count() {
                    assert_eq!(
                        a.slot_for_hit(hit).slice,
                        b.slot_for_hit(hit).slice,
                        "locking Low moved slot {hit} on {lane:?} for {params:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn locking_a_variation_slice_does_not_move_other_lanes() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.82, 0.13, 0.05, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.10, 0.52, 0.38, 0.15, 0.48),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.18, 0.77, 0.05, 0.82),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
            role_slice(7, 0.20, 0.50, 0.30, 0.19, 0.42),
            role_slice(8, 0.84, 0.11, 0.05, 0.29, 0.09),
            role_slice(9, 0.04, 0.17, 0.79, 0.04, 0.84),
        ];
        let params = GenParams {
            groove: 7,
            ..GenParams::default()
        };
        let before = generate(&slices, &params);
        assert!(before.lanes[LANE_LOW].active_slot_count() >= 2);
        let variation = before.lanes[LANE_LOW].slot_for_hit(1);

        let mut locked = crate::locked::Locked::default();
        locked.lock(
            Lane::Low,
            crate::locked::LockedSlice {
                start: variation.start,
                end: variation.end,
                norm_gain: variation.norm_gain,
            },
        );
        let after = generate_with_locks(&slices, &params, 0, &locked);
        assert_eq!(after.lanes[LANE_LOW].start, variation.start);

        // Every unlocked lane must keep the exact same slices, and Low must
        // keep the same set of slices (with the locked slice promoted to slot 0).
        for lane in Lane::ALL {
            let mut before_set: Vec<usize> = (0..before.lanes[lane.index()].active_slot_count())
                .map(|i| before.lanes[lane.index()].slot_for_hit(i).slice)
                .collect();
            let mut after_set: Vec<usize> = (0..after.lanes[lane.index()].active_slot_count())
                .map(|i| after.lanes[lane.index()].slot_for_hit(i).slice)
                .collect();
            before_set.sort_unstable();
            after_set.sort_unstable();
            assert_eq!(
                after_set, before_set,
                "locking Low's variation slice changed slices on {lane:?}"
            );
        }
    }

    #[test]
    fn locking_extra_still_allows_groove_changes_to_vary_unlocked_slices() {
        let slices = vec![
            role_slice(0, 0.86, 0.10, 0.04, 0.30, 0.08),
            role_slice(1, 0.82, 0.13, 0.05, 0.28, 0.10),
            role_slice(2, 0.12, 0.55, 0.33, 0.16, 0.45),
            role_slice(3, 0.10, 0.52, 0.38, 0.15, 0.48),
            role_slice(4, 0.04, 0.16, 0.80, 0.04, 0.85),
            role_slice(5, 0.05, 0.18, 0.77, 0.05, 0.82),
            role_slice(6, 0.22, 0.48, 0.30, 0.20, 0.40),
            role_slice(7, 0.20, 0.50, 0.30, 0.19, 0.42),
            role_slice(8, 0.84, 0.11, 0.05, 0.29, 0.09),
            role_slice(9, 0.21, 0.49, 0.30, 0.19, 0.41),
            role_slice(10, 0.11, 0.53, 0.36, 0.15, 0.47),
            role_slice(11, 0.04, 0.17, 0.79, 0.04, 0.84),
        ];
        let base = generate(&slices, &GenParams { groove: 1, ..GenParams::default() });
        let pinned = crate::locked::LockedSlice {
            start: base.lanes[LANE_EXTRA].start,
            end: base.lanes[LANE_EXTRA].end,
            norm_gain: base.lanes[LANE_EXTRA].norm_gain,
        };
        let mut locked = crate::locked::Locked::default();
        locked.lock(Lane::Extra, pinned);

        let mut distinct_sets = std::collections::HashSet::new();
        for groove in 1..=24u16 {
            let pattern = generate_with_locks(
                &slices,
                &GenParams { groove, ..GenParams::default() },
                0,
                &locked,
            );
            assert_eq!(pattern.lanes[LANE_EXTRA].start, pinned.start);
            assert_eq!(pattern.lanes[LANE_EXTRA].end, pinned.end);
            let mut active: Vec<(usize, usize)> = Vec::new();
            for lane in Lane::ALL {
                let lp = &pattern.lanes[lane.index()];
                for hit in 0..lp.active_slot_count() {
                    active.push((lane.index(), lp.slot_for_hit(hit).slice));
                }
            }
            active.sort_unstable();
            distinct_sets.insert(active);
        }
        assert!(
            distinct_sets.len() > 1,
            "changing groove with Extra locked should still vary unlocked slices"
        );
    }

    #[test]
    fn prominent_punchy_kick_beats_quiet_low_frequency_rumble() {
        let mut quiet_rumble = role_slice(0, 0.92, 0.06, 0.02, 0.35, 0.05);
        quiet_rumble.rms = 0.01;
        quiet_rumble.transient = 0.25;

        let mut real_kick = role_slice(1, 0.72, 0.22, 0.06, 0.18, 0.14);
        real_kick.rms = 0.45;
        real_kick.transient = 0.85;

        let mut snare = role_slice(2, 0.10, 0.62, 0.28, 0.14, 0.48);
        snare.rms = 0.40;
        snare.transient = 0.80;

        let mut hat = role_slice(3, 0.03, 0.17, 0.80, 0.04, 0.88);
        hat.rms = 0.30;
        hat.transient = 0.90;

        let mut perc = role_slice(4, 0.22, 0.56, 0.22, 0.10, 0.42);
        perc.rms = 0.35;
        perc.transient = 0.78;

        let slices = vec![quiet_rumble, real_kick, snare, hat, perc];
        let pattern = generate(&slices, &GenParams::default());
        assert_eq!(
            pattern.lanes[LANE_LOW].slice, 1,
            "expected prominent punchy kick (1) to beat quiet rumble (0)"
        );
    }
}
