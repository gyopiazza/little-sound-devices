//! Beats of the arrangement and beats inside a clip.

use std::ops::Range;

use crate::model::{Clip, ClipKind, Project};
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
    /// Content beat at which each pass starts to play.
    pub content_start: f64,
    /// How much content plays before it repeats.
    pub loop_beats: f64,
    /// How much of the first pass is cut off at the start of the clip.
    pub cut_beats: f64,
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
            cut_beats: self.cut_beats,
        }
    }

    /// Leave only what is between two beats, counted from the start of the clip. The rest is
    /// hidden, not removed: the region stays, what is left plays when it did, and a `from` below 0
    /// or a `to` past the end brings back what was cut before, or adds repeats.
    pub fn cut_to(&mut self, from: f64, to: f64) {
        self.start_beat += from;
        self.length_beats = (to - from).max(MIN_LENGTH_BEATS);
        self.set_cut(self.cut_beats + from);
    }

    /// Start `beats` into the region, or as far into one of its repeats.
    pub fn set_cut(&mut self, beats: f64) {
        let region = self.loop_length_beats.max(MIN_LENGTH_BEATS);
        let cut = beats.rem_euclid(region);
        // Rounding can leave it a hair before the pass it starts with.
        self.cut_beats = if region - cut < 1e-6 { 0.0 } else { cut };
    }

    /// Take the place and the region of `other`, an earlier version of this clip.
    pub fn restore_placement(&mut self, other: &Clip) {
        self.start_beat = other.start_beat;
        self.length_beats = other.length_beats;
        self.loop_length_beats = other.loop_length_beats;
        self.cut_beats = other.cut_beats;
        match (&mut self.kind, &other.kind) {
            (ClipKind::Audio(audio), ClipKind::Audio(other)) => {
                audio.offset_secs = other.offset_secs;
                audio.offset_beats = other.offset_beats;
            }
            (ClipKind::Midi(midi), ClipKind::Midi(other)) => midi.offset_beats = other.offset_beats,
            _ => {}
        }
    }
}

impl Project {
    /// The time axis of the Clip Detail: that of the active clip, or one for all the edited clips.
    pub fn detail_timeline(&self) -> Option<ClipTimeline> {
        let bpm = self.bpm.max(1.0);
        self.detail_clips().map(|(_, clip)| clip.timeline(bpm)).reduce(ClipTimeline::joined)
    }
}

impl ClipTimeline {
    /// One timeline over both, on which time never repeats. Its content beat 0 is the earlier of
    /// theirs.
    pub fn joined(self, other: Self) -> Self {
        let start_beat = self.start_beat.min(other.start_beat);
        let end_beat =
            (self.start_beat + self.length_beats).max(other.start_beat + other.length_beats);
        Self {
            start_beat,
            length_beats: end_beat - start_beat,
            content_start: start_beat - self.origin().min(other.origin()),
            loop_beats: end_beat - start_beat,
            cut_beats: 0.0,
        }
    }

    /// Content beats that are heard before anything repeats.
    #[inline]
    pub fn first_pass(&self) -> Range<f64> {
        let start = self.first_content();
        start..self.content_end().min(start + self.length_beats)
    }

    /// Content beat at which the content repeats.
    #[inline]
    pub fn content_end(&self) -> f64 {
        self.content_start + self.loop_beats
    }

    /// Whether some of the content plays more than once.
    #[inline]
    pub fn repeats(&self) -> bool {
        self.cut_beats + self.length_beats > self.loop_beats + 1e-4
    }

    /// Content beat that is heard first.
    #[inline]
    pub fn first_content(&self) -> f64 {
        self.content_start + self.cut_beats
    }

    /// Arrangement beat of content beat 0, if it played. Negative when the clip leaves out more
    /// than there is in front of it.
    #[inline]
    pub fn origin(&self) -> f64 {
        self.start_beat - self.first_content()
    }

    /// Content beat at an arrangement beat, as if the content did not repeat.
    #[inline]
    pub fn to_content(&self, beat: f64) -> f64 {
        beat - self.origin()
    }

    /// Arrangement beat at which a content beat plays in the first pass, before the start of the
    /// clip if it is cut off there.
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
        let in_pass = self.cut_beats + elapsed;
        if !self.repeats() {
            return Some(self.content_start + in_pass);
        }
        let in_pass = in_pass % self.loop_beats;
        // Rounding can leave it a hair before the end of the pass it finished.
        let has_finished = self.loop_beats - in_pass < 1e-9;
        Some(self.content_start + if has_finished { 0.0 } else { in_pass })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MidiClip, TrackKind};

    #[test]
    fn beats_convert_when_the_beginning_is_left_out_and_the_rest_repeats() {
        // Plays content beats 2 to 6, twice, from beat 8.
        let clip = ClipTimeline {
            start_beat: 8.0,
            length_beats: 8.0,
            content_start: 2.0,
            loop_beats: 4.0,
            cut_beats: 0.0,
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

        // Without its first three beats, the rest plays when it did.
        let cut = ClipTimeline { start_beat: 11.0, length_beats: 5.0, cut_beats: 3.0, ..clip };
        assert!(cut.repeats());
        for beat in [11.0, 11.5, 12.0, 15.0] {
            assert_eq!(cut.playing_at(beat), clip.playing_at(beat));
            assert_eq!(cut.to_content(beat), clip.to_content(beat));
        }
        assert_eq!(cut.playing_at(10.9), None);
        assert_eq!(cut.first_pass(), 5.0..6.0);
        assert_eq!(ClipTimeline { length_beats: 3.0, ..clip }.first_pass(), 2.0..5.0);
    }

    #[test]
    fn a_pass_starts_at_its_first_beat_also_where_beats_are_rounded() {
        let clip = ClipTimeline {
            start_beat: 4.0 + 1.0 / 3.0,
            length_beats: 16.0,
            content_start: 0.0,
            loop_beats: 4.0,
            cut_beats: 0.0,
        };
        for pass in 0..4 {
            let beat = clip.to_arrangement(4.0 * f64::from(pass));
            assert!(clip.playing_at(beat).is_some_and(|content| content < 1e-9), "pass {pass}");
        }
    }

    #[test]
    fn edited_clips_share_one_time_axis() {
        let mut project = Project::new_default(48_000);
        let track = project.add_track(TrackKind::Midi, None);
        let other = project.add_track(TrackKind::Midi, None);
        let midi = || ClipKind::Midi(MidiClip::new(Vec::new()));
        let late = project.add_clip(track, "Late", 8.0, 8.0, midi()).unwrap();
        let early = project.add_clip(other, "Early", 4.0, 2.0, midi()).unwrap();
        // The early one starts one beat into its material, the late one plays its region twice.
        project.set_midi_clip_region(other, early, 1.0, 3.0);
        project.set_midi_clip_region(track, late, 0.0, 4.0);
        let edited = |project: &Project| {
            project.edited_clips().map(|(_, clip, _)| clip.id).collect::<Vec<_>>()
        };

        project.selected_clip = Some((track, late));
        project.selected_clips.clear();
        assert_eq!(edited(&project), [late]);
        let alone = project.clip(track, late).unwrap().timeline(project.bpm);
        assert_eq!(project.detail_timeline(), Some(alone));

        project.selected_clips = [(track, late), (other, early)].into();
        assert_eq!(edited(&project), [late, early]);
        let both = project.detail_timeline().unwrap();
        assert_eq!((both.origin(), both.start_beat, both.length_beats), (3.0, 4.0, 12.0));
        assert!(!both.repeats());
        assert_eq!(both.playing_at(4.0), Some(1.0));
        assert_eq!(both.playing_at(13.0), Some(10.0));

        project.selected_clip = Some((other, early));
        assert_eq!(edited(&project), [early, late]);
        assert_eq!(project.detail_timeline(), Some(both));

        project.selected_clip = None;
        assert_eq!(edited(&project), []);
        assert_eq!(project.detail_timeline(), None);
    }
}
