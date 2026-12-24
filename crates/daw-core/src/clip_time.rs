//! Beats of the arrangement and beats inside a clip.

use crate::model::{Clip, ClipKind};
use crate::time::MIN_LENGTH_BEATS;

/// Where the content of a clip plays in the arrangement.
///
/// Content beats count from the start of the clip's whole material, like the notes of a
/// `MidiClip`. A clip may leave out the beginning of its material and may repeat the rest, so
/// a content beat is not simply a distance from the start of the clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipTimeline {
    pub start_beat: f64,
    pub length_beats: f64,
    /// Content beat at which the clip starts to play.
    pub content_start: f64,
    /// How much content plays before it repeats.
    pub loop_beats: f64,
}

impl Clip {
    #[inline]
    pub fn end_beat(&self) -> f64 {
        self.start_beat + self.length_beats
    }

    #[inline]
    pub fn timeline(&self, bpm: f64) -> ClipTimeline {
        ClipTimeline {
            start_beat: self.start_beat,
            length_beats: self.length_beats,
            content_start: match &self.kind {
                ClipKind::Audio(audio) => audio.region_start_beat(bpm),
                ClipKind::Midi(midi) => midi.offset_beats.max(0.0),
            },
            loop_beats: self.loop_length_beats.max(MIN_LENGTH_BEATS),
        }
    }
}

impl ClipTimeline {
    /// Content beat at which the content repeats.
    #[inline]
    pub fn content_end(&self) -> f64 {
        self.content_start + self.loop_beats
    }

    /// Whether some of the content plays more than once.
    #[inline]
    pub fn repeats(&self) -> bool {
        self.length_beats > self.loop_beats + 1e-4
    }

    /// Arrangement beat of content beat 0, if it played. Negative when the clip leaves out more
    /// than there is in front of it.
    #[inline]
    pub fn origin(&self) -> f64 {
        self.start_beat - self.content_start
    }

    /// Content beat at an arrangement beat, as if the content did not repeat.
    #[inline]
    pub fn to_content(&self, beat: f64) -> f64 {
        beat - self.origin()
    }

    /// Arrangement beat at which a content beat first plays.
    #[inline]
    pub fn to_arrangement(&self, content_beat: f64) -> f64 {
        self.origin() + content_beat
    }

    /// Content beat that is heard at an arrangement beat, `None` outside the clip.
    #[inline]
    pub fn playing_at(&self, beat: f64) -> Option<f64> {
        let elapsed = beat - self.start_beat;
        if !(0.0..=self.length_beats).contains(&elapsed) {
            return None;
        }
        let elapsed = if self.repeats() {
            elapsed % self.loop_beats
        } else {
            elapsed
        };
        Some(self.content_start + elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_convert_when_the_beginning_is_left_out_and_the_rest_repeats() {
        // Plays content beats 2 to 6, twice, from beat 8.
        let clip = ClipTimeline {
            start_beat: 8.0,
            length_beats: 8.0,
            content_start: 2.0,
            loop_beats: 4.0,
        };
        assert_eq!(clip.to_content(9.0), 3.0);
        assert_eq!(clip.to_arrangement(3.0), 9.0);
        assert_eq!(clip.content_end(), 6.0);

        assert_eq!(clip.playing_at(7.9), None);
        assert_eq!(clip.playing_at(8.0), Some(2.0));
        assert_eq!(clip.playing_at(13.0), Some(3.0));
        assert_eq!(clip.playing_at(16.1), None);

        let once = ClipTimeline { length_beats: 4.0, ..clip };
        assert_eq!(once.playing_at(12.0), Some(6.0));
    }
}
