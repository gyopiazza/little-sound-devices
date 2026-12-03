//! Built-in phrases, compiled into the plugin.
//!
//! Each file is one phrase of four quarters. Eight notes are folded into the
//! four lanes: the most downbeat-weighted voice goes to Low, the most
//! backbeat-weighted to Mid, the busiest remaining voice to High, and the
//! rest to Extra. A meter longer than four quarters reads the phrase again
//! from the top. A shorter meter stops when the bar ends.

use std::sync::OnceLock;

use crate::score::LANES;

pub(crate) const COUNT: usize = 108;
const QUARTERS: f32 = 4.0;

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
    pub(crate) fn loudest(&self, bar: usize, lane: usize, start: f32, end: f32) -> f32 {
        let mut best = 0.0f32;
        for hit in &self.lanes[lane] {
            if hit.bar as usize != bar || !inside(hit.quarter, start, end) {
                continue;
            }
            best = best.max(hit.velocity);
        }
        best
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
                });
                voices.last_mut().unwrap()
            }
        };
        let bar = hit.tick / bar_ticks;
        let quarter = (hit.tick % bar_ticks) as f32 / division as f32;
        if near(quarter, 0.0) || near(quarter, 2.0) {
            voice.down += 1;
        }
        if near(quarter, 1.0) || near(quarter, 3.0) {
            voice.back += 1;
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
}

fn fold_voices(mut voices: Vec<Voice>) -> [Vec<Hit>; LANES] {
    let mut lanes: [Vec<Hit>; LANES] = std::array::from_fn(|_| Vec::new());
    if voices.is_empty() {
        return lanes;
    }
    lanes[0] = take(&mut voices, |voice| {
        lean(voice.down, voice.back, voice.hits.len())
    });
    if voices.is_empty() {
        return lanes;
    }
    lanes[1] = take(&mut voices, |voice| {
        lean(voice.back, voice.down, voice.hits.len())
    });
    if voices.is_empty() {
        return lanes;
    }
    lanes[2] = take(&mut voices, |voice| voice.hits.len() as i64);
    for voice in voices {
        lanes[3].extend(voice.hits);
    }
    lanes
}

fn lean(toward: u32, away: u32, total: usize) -> i64 {
    let total = (total as i64).max(1);
    toward as i64 * 1000 / total - away as i64 * 250 / total + toward as i64
}

fn take(voices: &mut Vec<Voice>, score: impl Fn(&Voice) -> i64) -> Vec<Hit> {
    let mut best = 0;
    let mut best_score = i64::MIN;
    for (index, voice) in voices.iter().enumerate() {
        let value = score(voice);
        let better = value > best_score || (value == best_score && voice.note < voices[best].note);
        if better {
            best = index;
            best_score = value;
        }
    }
    voices.swap_remove(best).hits
}

fn near(quarter: f32, beat: f32) -> bool {
    let mut distance = (quarter - beat).abs();
    if beat == 0.0 {
        distance = distance.min((QUARTERS - quarter).abs());
    }
    distance <= 0.08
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
}
