//! What the meters of the mixer show, and the scale they show it on.

/// The level of one channel, as linear amplitudes (`1.0` is 0 dB).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChannelLevel {
    /// The loudest sample. Rises at once and falls at a steady rate.
    pub peak: f32,
    /// The highest `peak` of late, held for a while.
    pub held: f32,
    /// The average power (root mean square), close to how loud the channel sounds. Never above
    /// `peak`.
    pub rms: f32,
}

/// The level of a track.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterLevel {
    pub left: ChannelLevel,
    pub right: ChannelLevel,
}

impl MeterLevel {
    pub fn is_silent(&self) -> bool {
        self.left.held <= 0.0 && self.right.held <= 0.0
    }
}

/// How close to clipping a level is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterZone {
    Low,
    /// Within 3 dB of clipping.
    Mid,
    Clipping,
}

impl MeterZone {
    pub fn of(level: f32) -> Self {
        if level >= 1.0 {
            Self::Clipping
        } else if level >= std::f32::consts::FRAC_1_SQRT_2 {
            Self::Mid
        } else {
            Self::Low
        }
    }
}

/// Levels in dB and how far up the meter they are: the scale of IEC 60268-18, which leaves most
/// of the room to the loud levels, with 6 dB added above 0 dB.
const SCALE: [(f32, f32); 8] = [
    (-70.0, 0.0),
    (-60.0, 2.5 / 115.0),
    (-50.0, 7.5 / 115.0),
    (-40.0, 15.0 / 115.0),
    (-30.0, 30.0 / 115.0),
    (-20.0, 50.0 / 115.0),
    (0.0, 100.0 / 115.0),
    (6.0, 1.0),
];

/// How far up a meter `db` is, from `0.0` to `1.0`.
pub fn meter_position_db(db: f32) -> f32 {
    for pair in SCALE.windows(2) {
        let ((low, from), (high, to)) = (pair[0], pair[1]);
        if db < high {
            return from + (to - from) * ((db - low) / (high - low)).max(0.0);
        }
    }
    1.0
}

/// How far up a meter the linear amplitude `level` is, from `0.0` to `1.0`.
pub fn meter_position(level: f32) -> f32 {
    if level > 0.0 { meter_position_db(20.0 * level.log10()) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_goes_up_steadily_from_silence_to_6_db() {
        assert_eq!(meter_position(0.0), 0.0);
        assert_eq!(meter_position(1e-5), 0.0);
        assert!((meter_position(1.0) - 100.0 / 115.0).abs() < 1e-6);
        assert!((meter_position(0.1) - 50.0 / 115.0).abs() < 1e-6);
        assert_eq!(meter_position(4.0), 1.0);
        let positions: Vec<f32> = (-70..=6).map(|db| meter_position_db(db as f32)).collect();
        assert!(positions.is_sorted_by(|a, b| a < b));
    }

    #[test]
    fn only_full_scale_and_above_is_clipping() {
        assert_eq!(MeterZone::of(0.70), MeterZone::Low);
        assert_eq!(MeterZone::of(0.71), MeterZone::Mid);
        assert_eq!(MeterZone::of(0.999), MeterZone::Mid);
        assert_eq!(MeterZone::of(1.0), MeterZone::Clipping);
    }
}
