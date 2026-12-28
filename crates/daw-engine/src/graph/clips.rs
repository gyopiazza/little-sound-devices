//! What clips contribute to a block: audio, and MIDI events.

use super::*;

pub(super) fn mix_audio_clips(
    clips: &[daw_core::Clip],
    out_l: &mut [f32],
    out_r: &mut [f32],
    buf_zeroed: &mut bool,
    block_start: u64,
    block_end: u64,
    engine_sr: u32,
    bpm: f64,
) -> bool {
    let sr_f64 = engine_sr as f64;
    let mut wrote_any = false;

    for clip in clips {
        let ClipKind::Audio(audio) = &clip.kind else {
            continue;
        };
        let buf = &audio.buffer;
        let buf_frames = buf.frame_count();
        if buf_frames == 0 || buf.sample_rate == 0 {
            continue;
        }

        let clip_start = beats_to_samples(clip.start_beat, sr_f64, bpm);
        let clip_len = beats_to_samples(clip.length_beats, sr_f64, bpm);
        let clip_end = clip_start.saturating_add(clip_len);
        if clip_end <= block_start || clip_start >= block_end {
            continue;
        }

        let loop_len_samples = beats_to_samples(clip.loop_length_beats.max(1e-4), sr_f64, bpm);
        // Where in the first pass the clip starts. Measured from the end of the clip, so that
        // rounding does not make a clip repeat that ends with its region.
        let cut_end = beats_to_samples(clip.cut_beats + clip.length_beats, sr_f64, bpm);
        let cut = cut_end.saturating_sub(clip_len);
        let looped = loop_len_samples > 0 && cut + clip_len > loop_len_samples;

        let start_frame = clip_start.saturating_sub(block_start) as usize;
        let end_frame = (clip_end.min(block_end) - block_start) as usize;
        if start_frame >= end_frame {
            continue;
        }

        let gain = audio.effective_gain();
        if gain <= 1e-6 {
            continue;
        }
        let unity_gain = (gain - 1.0).abs() < 1e-6;

        let offset_secs = audio.playback_offset_secs(bpm);
        let offset_engine_f64 = offset_secs * sr_f64;
        let offset_engine_round = offset_engine_f64.round();
        let exact_one_to_one = buf.sample_rate == engine_sr
            && (offset_engine_f64 - offset_engine_round).abs() < 1e-6;

        if exact_one_to_one {
            // Span-split 1:1 copy path (zero `%` modulo per sample, vectorizes across slices).
            let offset_samples = offset_engine_round as i64;
            let mut f = start_frame;
            while f < end_frame {
                let rel = block_start + f as u64 - clip_start + cut;
                let (rel_loop, max_loop_span) = if looped {
                    let r = (rel % loop_len_samples) as usize;
                    (r, (loop_len_samples as usize).saturating_sub(r))
                } else {
                    (rel as usize, usize::MAX)
                };
                let remaining = end_frame - f;
                let src_i64 = offset_samples + rel_loop as i64;
                if src_i64 < 0 {
                    let lead_silence = (-src_i64) as usize;
                    let skip = remaining.min(max_loop_span).min(lead_silence);
                    if skip == 0 {
                        break;
                    }
                    f += skip;
                    continue;
                }
                let src_idx = src_i64 as usize;
                if src_idx >= buf_frames {
                    if looped && max_loop_span > 0 {
                        f += remaining.min(max_loop_span);
                        continue;
                    }
                    break;
                }
                let avail_buf = buf_frames - src_idx;
                let span = remaining.min(max_loop_span).min(avail_buf);
                if span == 0 {
                    break;
                }
                if !*buf_zeroed {
                    out_l.fill(0.0);
                    out_r.fill(0.0);
                    *buf_zeroed = true;
                }
                wrote_any = true;
                let src_l = &buf.left[src_idx..src_idx + span];
                let src_r = &buf.right[src_idx..src_idx + span];
                if unity_gain {
                    for (d, &s) in out_l[f..f + span].iter_mut().zip(src_l) {
                        *d += s;
                    }
                    for (d, &s) in out_r[f..f + span].iter_mut().zip(src_r) {
                        *d += s;
                    }
                } else {
                    for (d, &s) in out_l[f..f + span].iter_mut().zip(src_l) {
                        *d += s * gain;
                    }
                    for (d, &s) in out_r[f..f + span].iter_mut().zip(src_r) {
                        *d += s * gain;
                    }
                }
                f += span;
            }
        } else {
            // Span-split linear interpolation (sample-rate mismatch or sub-sample offset),
            // also zero `%` per sample across each contiguous loop span.
            let buf_sr = buf.sample_rate as f64;
            let ratio = buf_sr / sr_f64;
            let offset_src = offset_secs * buf_sr;
            let last_idx = buf_frames - 1;
            let buf_l = &buf.left;
            let buf_r = &buf.right;

            let mut f = start_frame;
            while f < end_frame {
                let rel = block_start + f as u64 - clip_start + cut;
                let (rel_loop, max_loop_span) = if looped {
                    let r = rel % loop_len_samples;
                    (r, (loop_len_samples - r) as usize)
                } else {
                    (rel, usize::MAX)
                };
                let remaining = end_frame - f;
                let span = remaining.min(max_loop_span);
                if span == 0 {
                    break;
                }
                let mut src_pos = offset_src + (rel_loop as f64) * ratio;
                if src_pos < 0.0 {
                    let lead_frames = ((-src_pos) / ratio).ceil().max(1.0) as usize;
                    let skip = span.min(lead_frames);
                    f += skip;
                    continue;
                }
                if (src_pos as usize) >= buf_frames {
                    if looped {
                        f += span;
                        continue;
                    }
                    break;
                }
                if !*buf_zeroed {
                    out_l.fill(0.0);
                    out_r.fill(0.0);
                    *buf_zeroed = true;
                }
                wrote_any = true;
                for dst_idx in f..f + span {
                    let idx0 = src_pos as usize;
                    if idx0 >= buf_frames {
                        break;
                    }
                    let frac = (src_pos - idx0 as f64) as f32;
                    let idx1 = (idx0 + 1).min(last_idx);
                    out_l[dst_idx] += (buf_l[idx0] + (buf_l[idx1] - buf_l[idx0]) * frac) * gain;
                    out_r[dst_idx] += (buf_r[idx0] + (buf_r[idx1] - buf_r[idx0]) * frac) * gain;
                    src_pos += ratio;
                }
                f += span;
            }
        }
    }

    wrote_any
}

#[inline]
pub(super) fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[inline]
pub(super) fn note_triggers_with_probability(
    rng_generation: u64,
    clip_id: u64,
    iter: u64,
    note_start_beat: f64,
    pitch: u8,
    probability: f32,
) -> bool {
    if probability >= 1.0 {
        return true;
    }
    if probability <= 0.0 {
        return false;
    }
    let mut h = splitmix64(rng_generation ^ clip_id.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    h = splitmix64(h ^ iter.wrapping_mul(0x517C_C1B7_2722_0A95));
    h = splitmix64(h ^ note_start_beat.to_bits() ^ ((pitch as u64) << 56));
    let u = ((h >> 40) as f32) * (1.0 / 16_777_216.0);
    u < probability
}

/// A note of a clip, in one of the passes of its loop.
pub(super) struct ClipNote<'a> {
    pub(super) clip_id: u64,
    pub(super) clip_idx: usize,
    pub(super) iter: u64,
    pub(super) note: &'a daw_core::MidiNote,
    /// Among the sorted notes of the clip.
    pub(super) note_idx: usize,
    /// Song position where the note starts, or would if the clip did not start later.
    pub(super) origin_beat: f64,
    /// Song positions in samples.
    pub(super) on: u64,
    pub(super) off: u64,
}

impl ClipNote<'_> {
    pub(super) fn triggers(&self, rng_generation: u64) -> bool {
        note_triggers_with_probability(
            rng_generation,
            self.clip_id,
            self.iter,
            self.note.start_beat,
            self.note.pitch,
            self.note.probability,
        )
    }
}

/// Visit all notes that start, sound or end in the block, and some just before or after it.
pub(super) fn for_each_note(
    clips: &[daw_core::Clip],
    block_start: u64,
    block_end: u64,
    sr_f64: f64,
    bpm: f64,
    mut visit: impl FnMut(ClipNote<'_>),
) {
    let block_start_beat = samples_to_beats(block_start, sr_f64, bpm);
    let block_end_beat = samples_to_beats(block_end, sr_f64, bpm);

    for (clip_idx, clip) in clips.iter().enumerate() {
        let ClipKind::Midi(midi_clip) = &clip.kind else {
            continue;
        };
        if midi_clip.notes.is_empty() {
            continue;
        }
        let clip_start = beats_to_samples(clip.start_beat, sr_f64, bpm);
        let clip_end = clip_start.saturating_add(beats_to_samples(clip.length_beats, sr_f64, bpm));
        // A clip that ends just where the block starts still has to end its last notes.
        if clip_end < block_start || clip_start >= block_end {
            continue;
        }

        let stats = midi_clip.notes.stats();
        let sorted = &stats.sorted;
        let max_dur = stats.max_duration_beats.max(0.0);

        let clip_end_beat = clip.end_beat();
        let first_pass_beat = clip.start_beat - clip.cut_beats;
        let timeline = clip.timeline(bpm);
        let loop_len = timeline.loop_beats;
        let (region_start, region_end) = (timeline.content_start, timeline.content_end());

        let first_iter = ((block_start_beat - first_pass_beat).max(0.0) / loop_len).floor() as u64;
        let last_iter =
            ((block_end_beat.min(clip_end_beat) - first_pass_beat).max(0.0) / loop_len).floor()
                as u64;

        for iter in first_iter.saturating_sub(1)..=last_iter {
            let iter_start_beat = first_pass_beat + (iter as f64) * loop_len;
            // Rounding must not start another pass at the very end.
            if iter_start_beat >= clip_end_beat - 1e-9 {
                break;
            }
            let iter_end_beat = (iter_start_beat + loop_len).min(clip_end_beat);

            let rel_lo =
                (region_start + block_start_beat - iter_start_beat - max_dur - 1e-6).max(region_start);
            let rel_hi = (region_start + block_end_beat - iter_start_beat + 1e-6).min(region_end);
            let start_idx = sorted.partition_point(|n| n.start_beat < rel_lo);

            for (note_idx, note) in sorted.iter().enumerate().skip(start_idx) {
                if note.start_beat >= region_end || note.start_beat > rel_hi {
                    break;
                }
                let origin_beat = iter_start_beat + (note.start_beat - region_start);
                let note_start_beat = origin_beat;
                if note_start_beat >= iter_end_beat {
                    continue;
                }
                let note_end_beat = (note_start_beat + note.duration_beats).min(iter_end_beat);
                // Of notes that the start of the clip cuts through, the rest is heard.
                if note_start_beat < clip.start_beat && note_end_beat <= clip.start_beat + 1e-5 {
                    continue;
                }
                let note_start_beat = note_start_beat.max(clip.start_beat);
                visit(ClipNote {
                    clip_id: clip.id.0,
                    clip_idx,
                    iter,
                    note,
                    note_idx,
                    origin_beat,
                    on: beats_to_samples(note_start_beat, sr_f64, bpm),
                    off: beats_to_samples(note_end_beat, sr_f64, bpm),
                });
            }
        }
    }
}

pub(super) fn collect_midi_events(
    track: &mut TrackNode,
    midi_buf: &mut Vec<MidiEvent>,
    block_start: u64,
    block_end: u64,
    sr_f64: f64,
    bpm: f64,
    rng_generation: u64,
) {
    let active_notes = &mut track.active_notes;
    for_each_note(&track.state.clips, block_start, block_end, sr_f64, bpm, |n| {
        let on_in_block = n.on >= block_start && n.on < block_end;
        let off_in_block = n.off >= block_start && n.off < block_end;
        if (on_in_block || off_in_block) && !n.triggers(rng_generation) {
            return;
        }
        let (channel, note) = (0, n.note.pitch);
        if on_in_block {
            let kind = MidiEventKind::NoteOn { channel, note, velocity: n.note.velocity };
            push_midi(midi_buf, MidiEvent { sample_offset: (n.on - block_start) as u32, kind }, false);
            active_notes.set(channel, note, true);
        }
        if off_in_block {
            let kind = MidiEventKind::NoteOff { channel, note, velocity: 0 };
            push_midi(midi_buf, MidiEvent { sample_offset: (n.off - block_start) as u32, kind }, false);
            active_notes.set(channel, note, false);
        }
    });

    #[inline]
    fn midi_sort_key(e: &MidiEvent) -> (u32, u8) {
        let order = match e.kind {
            MidiEventKind::NoteOff { .. } => 0u8,
            MidiEventKind::ControlChange { .. }
            | MidiEventKind::PitchBend { .. }
            | MidiEventKind::ChannelPressure { .. }
            | MidiEventKind::PolyPressure { .. } => 1u8,
            MidiEventKind::NoteOn { .. } => 2u8,
        };
        (e.sample_offset, order)
    }
    // Order NoteOff before NoteOn when both occur on the exact same sample (clean loop retrigger).
    if !midi_buf.is_sorted_by_key(midi_sort_key) {
        midi_buf.sort_unstable_by_key(midi_sort_key);
    }
}
