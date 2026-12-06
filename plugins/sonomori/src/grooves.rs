//! Built-in phrases, compiled into the plugin.
//!
//! Each file is one phrase of four quarters. Notes that share a kick, or a
//! backbeat, fold onto that lane, so a beat split across two notes still
//! plays. Low stays a sparse downbeat part. Mid keeps the backbeat. High
//! keeps the busiest offbeat voice. Extra keeps the one leftover voice that
//! lands in the rests. A meter longer than four quarters reads the phrase
//! again from the top. A shorter meter stops when the bar ends.

use std::sync::OnceLock;

use crate::score::LANES;

pub(crate) const COUNT: usize = 108;
const QUARTERS: f32 = 4.0;
/// How far a hit may sit from a quarter and still count as that beat.
/// Life's nudges land inside this. A sixteenth does not.
const ANCHOR: f32 = 0.12;

macro_rules! embedded {
    ($($n:literal),+ $(,)?) => {
        [$(include_bytes!(concat!("grooves/groove-", stringify!($n), ".mid"))),+]
    };
}

const FILES: [&[u8]; COUNT] = embedded!(
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50,
    51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74,
    75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98,
    99, 100, 101, 102, 103, 104, 105, 106, 107, 108,
);

#[derive(Clone, Copy)]
pub(crate) struct Hit {
    pub bar: u8,
    pub quarter: f32,
    pub velocity: f32,
}

pub(crate) struct Groove {
    pub bars: usize,
    pub lanes: [Vec<Hit>; LANES],
}

impl Groove {
    /// Returns `(loudest_velocity, extra_sub_hits)` for hits landing in `[start, end)`.
    /// Hits separated by at least 0.03 quarters inside the same step are preserved as
    /// flams / rolls (`1..=3` extra sub-hits), matching XLN Life's rolling grooves.
    pub(crate) fn step_hits(&self, bar: usize, lane: usize, start: f32, end: f32) -> (f32, u8) {
        let mut best = 0.0f32;
        let mut times = [0.0f32; 8];
        let mut count = 0usize;
        for hit in &self.lanes[lane] {
            if hit.bar as usize != bar || !inside(hit.quarter, start, end) {
                continue;
            }
            best = best.max(hit.velocity);
            if count < times.len() {
                times[count] = hit.quarter;
                count += 1;
            }
        }
        if count <= 1 {
            return (best, 0);
        }
        times[..count].sort_by(|a, b| a.total_cmp(b));
        let mut distinct = 1usize;
        let mut prev = times[0];
        for &t in &times[1..count] {
            if t - prev >= 0.03 {
                distinct += 1;
                prev = t;
            }
        }
        (best, distinct.saturating_sub(1).min(3) as u8)
    }
}

/// `index` is the control value. Zero is the free generator.
pub(crate) fn get(index: u16) -> Option<&'static Groove> {
    let library = library();
    let slot = index as usize;
    if slot == 0 {
        return None;
    }
    library.get(slot - 1)
}

pub(crate) fn warm() {
    let _ = library();
}

fn library() -> &'static [Groove] {
    LIBRARY.get_or_init(parse_library)
}

static LIBRARY: OnceLock<Vec<Groove>> = OnceLock::new();

fn parse_library() -> Vec<Groove> {
    FILES
        .iter()
        .enumerate()
        .map(|(index, bytes)| {
            parse_groove(bytes)
                .unwrap_or_else(|error| panic!("groove {} is not a phrase ({error})", index + 1))
        })
        .collect()
}

struct RawHit {
    tick: u32,
    note: u8,
    velocity: u8,
}

fn parse_groove(bytes: &[u8]) -> Result<Groove, String> {
    let (division, notes) = read_notes(bytes)?;
    if notes.is_empty() {
        return Err("no notes".into());
    }
    let bar_ticks = division.saturating_mul(4);
    if bar_ticks == 0 {
        return Err("no bar".into());
    }
    let mut voices: Vec<Voice> = Vec::new();
    for hit in notes {
        let voice = match voices.iter_mut().find(|voice| voice.note == hit.note) {
            Some(voice) => voice,
            None => {
                voices.push(Voice {
                    note: hit.note,
                    hits: Vec::new(),
                    down: 0,
                    back: 0,
                    off: 0,
                });
                voices.last_mut().unwrap()
            }
        };
        let bar = hit.tick / bar_ticks;
        let quarter = (hit.tick % bar_ticks) as f32 / division as f32;
        if near(quarter, 0.0) || near(quarter, 2.0) {
            voice.down += 1;
        } else if near(quarter, 1.0) || near(quarter, 3.0) {
            voice.back += 1;
        } else {
            voice.off += 1;
        }
        voice.hits.push(Hit {
            bar: bar as u8,
            quarter,
            velocity: f32::from(hit.velocity) / 127.0,
        });
    }
    let bars = voices
        .iter()
        .flat_map(|voice| voice.hits.iter().map(|hit| hit.bar as usize))
        .max()
        .unwrap_or(0)
        + 1;
    Ok(Groove {
        bars,
        lanes: fold_voices(voices),
    })
}

struct Voice {
    note: u8,
    hits: Vec<Hit>,
    down: u32,
    back: u32,
    off: u32,
}

fn fold_voices(voices: Vec<Voice>) -> [Vec<Hit>; LANES] {
    let mut lanes: [Vec<Hit>; LANES] = std::array::from_fn(|_| Vec::new());
    let mut rest = Vec::new();
    for voice in voices {
        if is_back(&voice) {
            lanes[1].extend(voice.hits);
        } else if is_kick(&voice) {
            lanes[0].extend(voice.hits);
        } else {
            rest.push(voice);
        }
    }

    // No sparse kick: one syncopated part, still short of a hat roll.
    if lanes[0].is_empty()
        && let Some(index) = best_syncopated(&rest)
    {
        lanes[0] = rest.swap_remove(index).hits;
    }
    if !rest.is_empty() {
        let index = busiest(&rest);
        lanes[2] = rest.swap_remove(index).hits;
    }
    if lanes[0].is_empty() {
        let mut high = std::mem::take(&mut lanes[2]);
        lift_anchor(&mut lanes[0], &mut high, &mut rest, true);
        lanes[2] = high;
    }
    if lanes[1].is_empty() {
        let mut high = std::mem::take(&mut lanes[2]);
        lift_anchor(&mut lanes[1], &mut high, &mut rest, false);
        lanes[2] = high;
    }
    if !rest.is_empty() {
        let covered = covered_steps(&lanes);
        let index = best_complement(&rest, &covered);
        lanes[3] = rest.swap_remove(index).hits;
    }
    lanes
}

/// Half or more of its hits sit on beats 1 and 3, and it stays under three
/// hits a bar. Several of these merge, so a kick split across two notes holds
/// together. A sixteenth roll fails the ratio.
fn is_kick(voice: &Voice) -> bool {
    let hits = voice.hits.len() as u32;
    hits > 0 && voice.down > voice.back && voice.down * 2 >= hits && per_bar(voice) <= 2.5
}

/// Backbeats are the body of the part, ghosts included when they do not
/// outnumber the backbeat. Every such note joins Mid.
fn is_back(voice: &Voice) -> bool {
    voice.back > 0 && voice.back >= voice.down && voice.back >= voice.off
}

fn per_bar(voice: &Voice) -> f32 {
    let mut seen = [false; 8];
    let mut bars = 0usize;
    for hit in &voice.hits {
        let bar = hit.bar as usize;
        if bar < seen.len() && !seen[bar] {
            seen[bar] = true;
            bars += 1;
        }
    }
    voice.hits.len() as f32 / bars.max(1) as f32
}

fn pulses(voice: &Voice) -> usize {
    let mut one = false;
    let mut three = false;
    for hit in &voice.hits {
        if near(hit.quarter, 0.0) {
            one = true;
        }
        if near(hit.quarter, 2.0) {
            three = true;
        }
    }
    usize::from(one) + usize::from(three)
}

fn best_syncopated(voices: &[Voice]) -> Option<usize> {
    let mut best = None;
    let mut best_key = (0usize, 0u32, i64::MIN, i32::MIN);
    for (index, voice) in voices.iter().enumerate() {
        let hits = voice.hits.len() as u32;
        if hits == 0 || voice.down == 0 || voice.down <= voice.back {
            continue;
        }
        if per_bar(voice) > 4.0 || voice.down * 4 < hits {
            continue;
        }
        let key = (
            pulses(voice),
            voice.down,
            -(hits as i64),
            -(i32::from(voice.note)),
        );
        if best.is_none() || key > best_key {
            best = Some(index);
            best_key = key;
        }
    }
    best
}

fn busiest(voices: &[Voice]) -> usize {
    let mut best = 0;
    let mut best_score = i64::MIN;
    for (index, voice) in voices.iter().enumerate() {
        let score = voice.off as i64 * 10 + voice.hits.len() as i64;
        let higher = score > best_score || (score == best_score && voice.note < voices[best].note);
        if higher {
            best = index;
            best_score = score;
        }
    }
    best
}

/// Move on-grid hits onto an empty anchor lane. The donor keeps everything
/// else, so a hat roll does not become the kick.
fn lift_anchor(dest: &mut Vec<Hit>, high: &mut Vec<Hit>, rest: &mut Vec<Voice>, downbeat: bool) {
    let lifted = split_anchor(high, downbeat);
    if !lifted.is_empty() {
        *dest = lifted;
        return;
    }
    let mut donor = None;
    let mut donor_hits = 0usize;
    for (index, voice) in rest.iter().enumerate() {
        let count = voice
            .hits
            .iter()
            .filter(|hit| on_anchor(hit.quarter, downbeat))
            .count();
        if count > donor_hits {
            donor = Some(index);
            donor_hits = count;
        }
    }
    let Some(index) = donor else {
        return;
    };
    let mut voice = rest.swap_remove(index);
    let lifted = split_anchor(&mut voice.hits, downbeat);
    if lifted.is_empty() {
        rest.push(voice);
        return;
    }
    if !voice.hits.is_empty() {
        rest.push(voice);
    }
    *dest = lifted;
}

fn split_anchor(hits: &mut Vec<Hit>, downbeat: bool) -> Vec<Hit> {
    let mut kept = Vec::new();
    let mut lifted = Vec::new();
    for hit in hits.drain(..) {
        if on_anchor(hit.quarter, downbeat) {
            lifted.push(hit);
        } else {
            kept.push(hit);
        }
    }
    if lifted.is_empty() || kept.is_empty() {
        hits.extend(lifted);
        hits.extend(kept);
        Vec::new()
    } else {
        *hits = kept;
        lifted
    }
}

fn on_anchor(quarter: f32, downbeat: bool) -> bool {
    if downbeat {
        near(quarter, 0.0) || near(quarter, 2.0)
    } else {
        near(quarter, 1.0) || near(quarter, 3.0)
    }
}

fn covered_steps(lanes: &[Vec<Hit>; LANES]) -> Vec<(u8, u8)> {
    let mut steps = Vec::new();
    for lane in lanes {
        for hit in lane {
            let step = slot(hit);
            if !steps.contains(&step) {
                steps.push(step);
            }
        }
    }
    steps
}

fn best_complement(voices: &[Voice], covered: &[(u8, u8)]) -> usize {
    let mut best = 0;
    let mut best_score = i64::MIN;
    for (index, voice) in voices.iter().enumerate() {
        let open = voice
            .hits
            .iter()
            .filter(|hit| !covered.contains(&slot(hit)))
            .count() as i64;
        let score = open * 1000 - voice.hits.len() as i64;
        let higher = score > best_score || (score == best_score && voice.note < voices[best].note);
        if higher {
            best = index;
            best_score = score;
        }
    }
    best
}

fn slot(hit: &Hit) -> (u8, u8) {
    let step = (hit.quarter * 4.0).round().clamp(0.0, 16.0) as u8 % 16;
    (hit.bar, step)
}

fn near(quarter: f32, beat: f32) -> bool {
    let mut distance = (quarter - beat).abs();
    if beat == 0.0 {
        distance = distance.min((QUARTERS - quarter).abs());
    }
    distance <= ANCHOR
}

fn inside(quarter: f32, start: f32, end: f32) -> bool {
    if end <= QUARTERS {
        quarter >= start && quarter < end
    } else {
        (quarter >= start && quarter < QUARTERS) || quarter < end - QUARTERS
    }
}

fn read_notes(bytes: &[u8]) -> Result<(u32, Vec<RawHit>), String> {
    if bytes.len() < 14 || &bytes[0..4] != b"MThd" {
        return Err("header".into());
    }
    let header = u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if bytes.len() < 8 + header || header < 6 {
        return Err("header length".into());
    }
    let tracks = u16::from_be_bytes(bytes[10..12].try_into().unwrap());
    let division = u16::from_be_bytes(bytes[12..14].try_into().unwrap());
    if division & 0x8000 != 0 {
        return Err("smpte division".into());
    }
    let mut cursor = 8 + header;
    let mut notes = Vec::new();
    for _ in 0..tracks {
        if bytes.len() < cursor + 8 || &bytes[cursor..cursor + 4] != b"MTrk" {
            return Err("track".into());
        }
        let length = u32::from_be_bytes(bytes[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
        cursor += 8;
        let end = cursor + length;
        if bytes.len() < end {
            return Err("track length".into());
        }
        read_track(&bytes[cursor..end], &mut notes)?;
        cursor = end;
    }
    Ok((u32::from(division), notes))
}

fn read_track(body: &[u8], notes: &mut Vec<RawHit>) -> Result<(), String> {
    let mut cursor = 0;
    let mut tick = 0u32;
    let mut running = None;
    while cursor < body.len() {
        let (delta, next) = read_varlen(body, cursor)?;
        cursor = next;
        tick = tick.saturating_add(delta);
        if cursor >= body.len() {
            return Err("event".into());
        }
        let status = if body[cursor] & 0x80 != 0 {
            let status = body[cursor];
            cursor += 1;
            running = Some(status);
            status
        } else {
            running.ok_or("running status")?
        };
        let kind = status & 0xf0;
        if matches!(kind, 0x80 | 0x90 | 0xa0 | 0xb0 | 0xe0) {
            if cursor + 1 >= body.len() {
                return Err("data".into());
            }
            let data0 = body[cursor];
            let data1 = body[cursor + 1];
            cursor += 2;
            if kind == 0x90 && data1 > 0 {
                notes.push(RawHit {
                    tick,
                    note: data0,
                    velocity: data1,
                });
            }
        } else if matches!(kind, 0xc0 | 0xd0) {
            cursor += 1;
        } else if status == 0xff {
            if cursor >= body.len() {
                return Err("meta".into());
            }
            cursor += 1;
            let (length, next) = read_varlen(body, cursor)?;
            cursor = next + length as usize;
        } else if status == 0xf0 || status == 0xf7 {
            let (length, next) = read_varlen(body, cursor)?;
            cursor = next + length as usize;
        } else {
            return Err("status".into());
        }
    }
    Ok(())
}

fn read_varlen(bytes: &[u8], mut cursor: usize) -> Result<(u32, usize), String> {
    let mut value = 0u32;
    for _ in 0..4 {
        if cursor >= bytes.len() {
            return Err("varlen".into());
        }
        let byte = bytes[cursor];
        cursor += 1;
        value = (value << 7) | u32::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok((value, cursor));
        }
    }
    Err("varlen".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_carry_no_session_name() {
        for (index, bytes) in FILES.iter().enumerate() {
            let text = String::from_utf8_lossy(bytes);
            let lower = text.to_ascii_lowercase();
            assert!(
                !lower.contains("mixkit") && !lower.contains("unsaved"),
                "groove {}",
                index + 1
            );
        }
    }

    #[test]
    fn every_phrase_is_two_or_four_bars() {
        warm();
        for index in 1..=COUNT as u16 {
            let groove = get(index).unwrap();
            assert!(
                groove.bars == 2 || groove.bars == 4,
                "groove {index} has {} bars",
                groove.bars
            );
            let notes: usize = groove.lanes.iter().map(|lane| lane.len()).sum();
            assert!(notes > 0, "groove {index} is empty");
        }
    }

    #[test]
    fn low_stays_sparser_than_the_offbeat_lane() {
        warm();
        let mut low = 0usize;
        let mut high = 0usize;
        let mut extra = 0usize;
        for index in 1..=COUNT as u16 {
            let groove = get(index).unwrap();
            low += groove.lanes[0].len();
            high += groove.lanes[2].len();
            extra += groove.lanes[3].len();
        }
        assert!(
            low < high,
            "low {low} should be the anchor, high {high} the subdivision"
        );
        assert!(
            extra < high,
            "extra {extra} collected more than one voice (high {high})"
        );
    }

    #[test]
    fn the_kick_lane_does_not_play_a_roll() {
        warm();
        for index in 1..=COUNT as u16 {
            let low = &get(index).unwrap().lanes[0];
            if low.is_empty() {
                continue;
            }
            let mut seen = [false; 8];
            let mut bars = 0usize;
            for hit in low {
                let bar = hit.bar as usize;
                if bar < seen.len() && !seen[bar] {
                    seen[bar] = true;
                    bars += 1;
                }
            }
            assert!(
                low.len() <= bars * 4,
                "groove {index} plays {} kick hits across {bars} bars",
                low.len()
            );
        }
    }
}
