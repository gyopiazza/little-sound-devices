//! A pattern file: the sounding grid, and the knobs that go with it.
//!
//! Version 1 is the grid alone. Version 2 adds a params object. The lane
//! arrays are the pattern. Beat and bars live with the other parameters, and
//! the lanes have to match them. Loading a version 1 file leaves the knobs
//! where they are, apart from beat and bars. `groove` is optional: a file
//! written before the phrase library loads as Free.

use crate::json::{self, Cursor};
use crate::params::{ParamValues, ReadError};
use crate::score::{BARS_MAX, BARS_MIN, Beat, LANES, Lane, MAX_STEPS, Pattern};

const FILE_VERSION: i64 = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct PatternDocument {
    pub pattern: Pattern,
    pub params: Option<ParamValues>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentError {
    NotPattern,
    Newer,
    Shape,
}

impl DocumentError {
    pub fn message(self) -> &'static str {
        match self {
            DocumentError::NotPattern => "That file is not a Sonomori pattern.",
            DocumentError::Newer => "This pattern file is from a newer Sonomori.",
            DocumentError::Shape => "The pattern does not match its beat.",
        }
    }
}

/// Beat and bars in the file follow `pattern`, which is the grid on screen.
/// The other knobs follow `params`. A slider can move a buffer before the
/// grid does, and the saved lanes have to stay the ones the user sees.
pub fn to_json(pattern: &Pattern, params: &ParamValues) -> Result<String, DocumentError> {
    let per_bar = pattern.beat.steps_per_bar();
    if per_bar == 0 || !pattern.steps.is_multiple_of(per_bar) {
        return Err(DocumentError::Shape);
    }
    let bars = pattern.steps / per_bar;
    if !(BARS_MIN..=BARS_MAX).contains(&bars) {
        return Err(DocumentError::Shape);
    }
    let mut params = *params;
    params.bars = bars as i32;
    params.beat = pattern.beat;

    let mut body = format!("{{\n  \"version\": {FILE_VERSION},\n  \"pattern\": {{\n");
    for (index, lane) in Lane::ALL.iter().enumerate() {
        if index > 0 {
            body.push_str(",\n");
        }
        body.push_str("    \"");
        body.push_str(lane.json_name());
        body.push_str("\": [");
        let velocities = &pattern.lanes[lane.index()].velocity;
        for step in 0..pattern.steps {
            if step > 0 {
                body.push_str(", ");
            }
            body.push_str(&json::format_velocity(velocities[step]));
        }
        body.push(']');
    }
    body.push_str("\n  },\n  \"params\": ");
    body.push_str(&params.write_json());
    body.push_str("\n}\n");
    Ok(body)
}

pub fn from_json(text: &str) -> Result<PatternDocument, DocumentError> {
    let mut cursor = Cursor::new(text);
    let mut version = None;
    let mut beat = None;
    let mut bars = None;
    let mut lanes = [None, None, None, None];
    let mut nested = None;
    let mut params = None;
    cursor.expect(b'{').map_err(syntax)?;
    cursor
        .object(|cursor, key| {
            match key {
                "version" => version = Some(cursor.integer()?),
                "beat" => beat = Some(parse_beat(cursor)?),
                "bars" => bars = Some(cursor.integer()?),
                "low" | "mid" | "high" | "extra" => {
                    lanes[lane_index(key)] = Some(cursor.number_array()?);
                }
                "pattern" => nested = Some(read_lanes(cursor)?),
                "params" => params = Some(read_params(cursor)?),
                _ => cursor.skip_value()?,
            }
            Ok(())
        })
        .map_err(syntax)?;
    cursor.expect(b'}').map_err(syntax)?;
    cursor.finish().map_err(syntax)?;

    match version {
        Some(1) => {
            let beat = beat.ok_or(DocumentError::NotPattern)?;
            let bars = bars.ok_or(DocumentError::NotPattern)?;
            Ok(PatternDocument {
                pattern: assemble(beat, bars, lanes)?,
                params: None,
            })
        }
        Some(2) => {
            let values = params.ok_or(DocumentError::NotPattern)?;
            let lanes = nested.ok_or(DocumentError::NotPattern)?;
            Ok(PatternDocument {
                pattern: assemble(values.beat, values.bars as i64, lanes)?,
                params: Some(values),
            })
        }
        Some(_) => Err(DocumentError::Newer),
        None => Err(DocumentError::NotPattern),
    }
}

fn parse_beat(cursor: &mut Cursor<'_>) -> Result<Beat, json::Error> {
    Beat::parse(&cursor.string()?).ok_or(json::Error)
}

fn read_params(cursor: &mut Cursor<'_>) -> Result<ParamValues, json::Error> {
    ParamValues::read(cursor).map_err(|error| match error {
        ReadError::Syntax | ReadError::Invalid => json::Error,
    })
}

fn read_lanes(cursor: &mut Cursor<'_>) -> Result<[Option<Vec<f32>>; LANES], json::Error> {
    cursor.expect(b'{')?;
    let mut lanes = [None, None, None, None];
    cursor.object(|cursor, key| {
        match key {
            "low" | "mid" | "high" | "extra" => {
                lanes[lane_index(key)] = Some(cursor.number_array()?);
            }
            _ => cursor.skip_value()?,
        }
        Ok(())
    })?;
    cursor.expect(b'}')?;
    Ok(lanes)
}

fn assemble(
    beat: Beat,
    bars: i64,
    lanes: [Option<Vec<f32>>; LANES],
) -> Result<Pattern, DocumentError> {
    if !(BARS_MIN as i64..=BARS_MAX as i64).contains(&bars) {
        return Err(DocumentError::Shape);
    }
    let steps = beat.steps_per_bar() * bars as usize;
    if steps == 0 || steps > MAX_STEPS {
        return Err(DocumentError::Shape);
    }
    let mut pattern = Pattern {
        steps,
        beat,
        ..Pattern::default()
    };
    for lane in 0..LANES {
        let Some(row) = lanes[lane].as_ref() else {
            return Err(DocumentError::NotPattern);
        };
        if row.len() != steps {
            return Err(DocumentError::Shape);
        }
        for (step, velocity) in row.iter().enumerate() {
            pattern.lanes[lane].velocity[step] = velocity.clamp(0.0, 1.0);
        }
    }
    Ok(pattern)
}

fn lane_index(key: &str) -> usize {
    match key {
        "low" => 0,
        "mid" => 1,
        "high" => 2,
        _ => 3,
    }
}

fn syntax(_: json::Error) -> DocumentError {
    DocumentError::NotPattern
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.0002, "{actual} vs {expected}");
    }

    #[test]
    fn a_file_round_trips_the_grid_and_the_knobs() {
        let mut pattern = Pattern {
            steps: 12,
            beat: Beat::SixEight,
            ..Pattern::default()
        };
        pattern.lanes[Lane::Low.index()].velocity[0] = 1.0;
        pattern.lanes[Lane::Mid.index()].velocity[3] = 0.5;
        let mut params = ParamValues::default();
        params.density = 0.2;
        params.syncopation = -0.35;
        params.symmetry = 0.1;
        params.pattern_var = 0.8;
        params.sound_var = 0.0;
        params.swing = 0.7;
        params.decay = 1.0;
        params.pitch = -7;
        params.tone = 0.3;
        params.sensitivity = 0.9;
        params.slice_position = -0.3;
        params.slice_shift = 5;
        params.bars = 1;
        params.beat = Beat::FourFour;
        params.tempo = 88.0;
        params.output = 0.5;
        params.seed = 77;

        let text = to_json(&pattern, &params).unwrap();
        assert!(text.contains("\"params\""), "{text}");
        let loaded = from_json(&text).unwrap();
        let values = loaded.params.expect("version 2 stores the knobs");
        assert_eq!(loaded.pattern.beat, Beat::SixEight);
        assert_eq!(loaded.pattern.steps, 12);
        assert_eq!(loaded.pattern.lanes[0].velocity[0], 1.0);
        assert_eq!(loaded.pattern.lanes[1].velocity[3], 0.5);
        assert_eq!(values.beat, Beat::SixEight);
        assert_eq!(values.bars, 2);
        close(values.density, 0.2);
        close(values.syncopation, -0.35);
        close(values.symmetry, 0.1);
        close(values.pattern_var, 0.8);
        close(values.sound_var, 0.0);
        close(values.swing, 0.7);
        close(values.decay, 1.0);
        assert_eq!(values.pitch, -7);
        close(values.tone, 0.3);
        close(values.sensitivity, 0.9);
        close(values.slice_position, -0.3);
        assert_eq!(values.slice_shift, 5);
        close(values.tempo, 88.0);
        close(values.output, 0.5);
        assert_eq!(values.seed, 77);
        assert_eq!(values.groove, 0);
    }

    #[test]
    fn a_file_without_a_groove_stays_free() {
        let pattern = Pattern::default();
        let text = to_json(&pattern, &ParamValues::default())
            .unwrap()
            .replace(",\n    \"groove\": 0", "");
        assert!(!text.contains("groove"), "{text}");
        let loaded = from_json(&text).unwrap();
        assert_eq!(loaded.params.unwrap().groove, 0);
    }

    #[test]
    fn a_file_without_slice_controls_keeps_their_defaults() {
        let pattern = Pattern::default();
        let text = to_json(&pattern, &ParamValues::default())
            .unwrap()
            .replace(",\n    \"slice_position\": 0", "")
            .replace(",\n    \"slice_shift\": 0", "");
        assert!(!text.contains("slice_position"), "{text}");
        assert!(!text.contains("slice_shift"), "{text}");
        let loaded = from_json(&text).unwrap();
        let values = loaded.params.unwrap();
        close(values.slice_position, 0.0);
        assert_eq!(values.slice_shift, 0);
    }

    #[test]
    fn an_out_of_range_knob_is_brought_back_onto_the_slider() {
        let pattern = Pattern::default();
        let mut params = ParamValues::default();
        params.density = 0.2;
        let text = to_json(&pattern, &params)
            .unwrap()
            .replace("\"density\": 0.2", "\"density\": 4");
        let loaded = from_json(&text).unwrap();
        close(loaded.params.unwrap().density, 0.5);
    }

    #[test]
    fn a_version_one_file_is_still_a_grid() {
        let text = r#"{"version":1,"beat":"6/8","bars":1,"low":[1,0,0,0,0,0],"mid":[0,0,0,0,0,0],"high":[0,0,0,0,0,0],"extra":[0,0,0,0,0,0]}"#;
        let loaded = from_json(text).unwrap();
        assert!(loaded.params.is_none());
        assert_eq!(loaded.pattern.beat, Beat::SixEight);
        assert_eq!(loaded.pattern.steps, 6);
        assert_eq!(loaded.pattern.lanes[0].velocity[0], 1.0);
    }

    #[test]
    fn a_short_lane_is_rejected() {
        let text =
            r#"{"version":1,"beat":"4/4","bars":1,"low":[0],"mid":[0],"high":[0],"extra":[0]}"#;
        assert_eq!(from_json(text), Err(DocumentError::Shape));
    }

    #[test]
    fn a_bar_count_the_grid_cannot_play_is_rejected() {
        let pattern = Pattern::default();
        let text = to_json(&pattern, &ParamValues::default())
            .unwrap()
            .replace("\"bars\": 1", "\"bars\": 9");
        assert_eq!(from_json(&text), Err(DocumentError::Shape));
    }

    #[test]
    fn prose_is_not_a_pattern() {
        assert_eq!(from_json("hello"), Err(DocumentError::NotPattern));
    }

    #[test]
    fn a_newer_file_is_left_alone() {
        assert_eq!(from_json("{\"version\": 9}"), Err(DocumentError::Newer));
    }
}
