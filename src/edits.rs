//! Clicks on the grid.
//!
//! Generation still rebuilds a groove from the seed. A cell the user has touched
//! keeps the velocity they set, including an explicit rest, until Randomize
//! clears the overlay or a pattern file replaces it.

use crate::json::{self, Cursor};
use crate::score::{LANES, MAX_STEPS, Pattern};

/// Off, then three steps, then full. Another click after full returns to off.
const VELOCITY_LEVELS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

pub fn next_velocity(current: f32) -> f32 {
    for level in VELOCITY_LEVELS {
        if level > current + 0.001 {
            return level;
        }
    }
    0.0
}

#[derive(Clone, Debug, PartialEq)]
pub struct PatternEdits {
    /// `None` follows the generated groove. `Some` is a click, including 0.
    cells: [[Option<f32>; MAX_STEPS]; LANES],
}

impl Default for PatternEdits {
    fn default() -> Self {
        Self {
            cells: [[None; MAX_STEPS]; LANES],
        }
    }
}

impl PatternEdits {
    pub fn set(&mut self, lane: usize, step: usize, velocity: f32) {
        if lane < LANES && step < MAX_STEPS {
            self.cells[lane][step] = Some(velocity.clamp(0.0, 1.0));
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn apply(&self, pattern: &mut Pattern) {
        let steps = pattern.steps.min(MAX_STEPS);
        for lane in 0..LANES {
            for step in 0..steps {
                if let Some(velocity) = self.cells[lane][step] {
                    pattern.lanes[lane].velocity[step] = velocity;
                }
            }
        }
    }

    /// Every step of `pattern` becomes an edit, so a loaded file does not drift
    /// when a macro moves.
    pub fn lock_pattern(&mut self, pattern: &Pattern) {
        self.clear();
        let steps = pattern.steps.min(MAX_STEPS);
        for lane in 0..LANES {
            for step in 0..steps {
                self.cells[lane][step] = Some(pattern.lanes[lane].velocity[step].clamp(0.0, 1.0));
            }
        }
    }

    pub fn to_persist(&self) -> String {
        let mut cells = Vec::new();
        for lane in 0..LANES {
            for step in 0..MAX_STEPS {
                if let Some(velocity) = self.cells[lane][step] {
                    cells.push(format!(
                        "{{\"lane\":{lane},\"step\":{step},\"velocity\":{}}}",
                        json::format_velocity(velocity)
                    ));
                }
            }
        }
        if cells.is_empty() {
            return String::new();
        }
        format!("{{\"version\":1,\"cells\":[{}]}}", cells.join(","))
    }

    pub fn from_persist(text: &str) -> Result<Self, json::Error> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::default());
        }
        let mut cursor = Cursor::new(text);
        let mut version = None;
        let mut edits = Self::default();
        cursor.expect(b'{')?;
        cursor.object(|cursor, key| match key {
            "version" => {
                version = Some(cursor.integer()?);
                Ok(())
            }
            "cells" => {
                cursor.expect(b'[')?;
                cursor.array(|cursor| {
                    let mut lane = None;
                    let mut step = None;
                    let mut velocity = None;
                    cursor.expect(b'{')?;
                    cursor.object(|cursor, key| match key {
                        "lane" => {
                            lane = Some(cursor.integer()?);
                            Ok(())
                        }
                        "step" => {
                            step = Some(cursor.integer()?);
                            Ok(())
                        }
                        "velocity" => {
                            velocity = Some(cursor.number()?);
                            Ok(())
                        }
                        _ => cursor.skip_value(),
                    })?;
                    cursor.expect(b'}')?;
                    let (Some(lane), Some(step), Some(velocity)) = (lane, step, velocity) else {
                        return Err(json::Error);
                    };
                    edits.set(lane as usize, step as usize, velocity);
                    Ok(())
                })?;
                cursor.expect(b']')?;
                Ok(())
            }
            _ => cursor.skip_value(),
        })?;
        cursor.expect(b'}')?;
        cursor.finish()?;
        match version {
            Some(1) => Ok(edits),
            _ => Err(json::Error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::Lane;

    #[test]
    fn clicks_cycle_from_off_to_full() {
        let mut velocity = 0.0;
        let mut seen = Vec::new();
        for _ in 0..VELOCITY_LEVELS.len() + 1 {
            velocity = next_velocity(velocity);
            seen.push(velocity);
        }
        assert_eq!(seen, vec![0.25, 0.5, 0.75, 1.0, 0.0, 0.25]);
    }

    #[test]
    fn a_generated_accent_steps_up_then_wraps() {
        assert_eq!(next_velocity(0.82), 1.0);
        assert_eq!(next_velocity(1.0), 0.0);
        assert_eq!(next_velocity(0.48), 0.5);
    }

    #[test]
    fn an_edit_replaces_one_cell() {
        let mut pattern = Pattern::default();
        pattern.lanes[0].velocity[0] = 0.8;
        pattern.lanes[1].velocity[4] = 0.4;
        pattern.steps = 16;
        let mut edits = PatternEdits::default();
        edits.set(0, 0, 0.0);
        edits.apply(&mut pattern);
        assert_eq!(pattern.lanes[0].velocity[0], 0.0);
        assert_eq!(pattern.lanes[1].velocity[4], 0.4);
    }

    #[test]
    fn persist_round_trips_sparse_cells() {
        let mut edits = PatternEdits::default();
        edits.set(Lane::Mid.index(), 3, 0.75);
        edits.set(Lane::High.index(), 15, 1.0);
        let restored = PatternEdits::from_persist(&edits.to_persist()).unwrap();
        assert_eq!(restored, edits);
        assert_eq!(
            PatternEdits::from_persist("").unwrap(),
            PatternEdits::default()
        );
    }
}
