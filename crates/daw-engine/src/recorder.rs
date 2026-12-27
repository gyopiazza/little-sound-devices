//! Writing what is recorded to disk while it is recorded.
//!
//! The audio thread puts what it records into a ring buffer. A thread of its own empties it, so
//! that neither a busy UI nor a slow disk loses audio, and a crash leaves all but the last second
//! in a file that can be played.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use daw_core::{APP_ID, AudioBuffer, PEAK_BLOCK_SIZE, RecordedAudioChunk, TrackId};

use crate::loader::file_version;
use crate::wav::WavWriter;

/// How often the ring buffer is emptied during a recording.
const POLL: Duration = Duration::from_millis(10);
/// How often files are brought up to date.
const FLUSH: Duration = Duration::from_secs(1);

/// What there is to see of a take while it is recorded.
#[derive(Debug, Default)]
struct Progress {
    start_sample: Option<u64>,
    peaks: Vec<(f32, f32)>,
}

/// A look at a take that is being recorded.
#[derive(Debug, Clone, Default)]
pub struct TakeProgress(Arc<Mutex<Progress>>);

impl TakeProgress {
    /// Add the peaks that are new since `peaks` was last updated, one for every
    /// [`PEAK_BLOCK_SIZE`] frames. Returns where the take starts, once it has.
    pub fn update(&self, peaks: &mut Vec<(f32, f32)>) -> Option<u64> {
        let progress = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        peaks.extend_from_slice(progress.peaks.get(peaks.len()..).unwrap_or_default());
        progress.start_sample
    }
}

/// A finished take.
pub struct RecordedTake {
    pub track_id: TrackId,
    pub start_sample: u64,
    pub audio: AudioBuffer,
    /// Its file, or why it could not be written.
    pub file: Result<PathBuf, String>,
}

enum Request {
    /// Forget what is left of an earlier recording.
    Begin(Sender<()>),
    Start(Take, Sender<()>),
    Finish(Vec<TrackId>, Sender<Vec<RecordedTake>>),
}

pub(crate) struct Recorder {
    requests: Option<Sender<Request>>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    pub(crate) fn new(chunks: rtrb::Consumer<RecordedAudioChunk>) -> Self {
        let (requests, received) = mpsc::channel();
        let writer = Writer { chunks, takes: HashMap::new(), flushed: Instant::now() };
        let thread = thread::Builder::new()
            .name(format!("{APP_ID}-recorder"))
            .spawn(move || writer.run(&received));
        Self {
            requests: Some(requests),
            thread: thread.ok(),
        }
    }

    fn request<T>(&self, request: impl FnOnce(Sender<T>) -> Request) -> Option<T> {
        let (reply, replied) = mpsc::channel();
        self.requests.as_ref()?.send(request(reply)).ok()?;
        replied.recv().ok()
    }

    pub(crate) fn begin(&self) {
        self.request(Request::Begin);
    }

    /// Record `track_id` to a new file at `path`, which appears with the first audio. Returns once
    /// nothing recorded from now on can be missed.
    pub(crate) fn start(&self, track_id: TrackId, path: PathBuf, sample_rate: u32) -> TakeProgress {
        let progress = TakeProgress::default();
        let take = Take::new(track_id, path, sample_rate, progress.clone());
        self.request(|started| Request::Start(take, started));
        progress
    }

    /// Finish the takes of `track_ids` with all that has been recorded so far. Those without any
    /// audio are left out. Their files may still be on the way to disk.
    pub(crate) fn finish(&self, track_ids: Vec<TrackId>) -> Vec<RecordedTake> {
        self.request(|reply| Request::Finish(track_ids, reply)).unwrap_or_default()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Writer {
    chunks: rtrb::Consumer<RecordedAudioChunk>,
    takes: HashMap<TrackId, Take>,
    flushed: Instant,
}

impl Writer {
    fn run(mut self, requests: &Receiver<Request>) {
        loop {
            // Nothing to do between recordings, so no polling either.
            let request = if self.takes.is_empty() {
                requests.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                requests.recv_timeout(POLL)
            };
            match request {
                Ok(Request::Begin(done)) => {
                    while self.chunks.pop().is_ok() {}
                    let _ = done.send(());
                }
                Ok(Request::Start(take, started)) => {
                    // What is left of an earlier take of the track is not part of this one.
                    self.empty_ring();
                    self.takes.insert(take.track_id, take);
                    let _ = started.send(());
                }
                Ok(Request::Finish(track_ids, reply)) => {
                    self.empty_ring();
                    let takes = track_ids.iter().filter_map(|id| self.takes.remove(id));
                    let (finished, files): (Vec<_>, Vec<_>) =
                        takes.filter_map(Take::finish).unzip();
                    let _ = reply.send(finished);
                    // Takes long enough to not have anyone wait for it.
                    for file in files.into_iter().flatten() {
                        if let Err(err) = file.sync() {
                            eprintln!("[daw] warning: a recording may not be on disk: {err}");
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.empty_ring();
                    if self.flushed.elapsed() >= FLUSH {
                        self.flushed = Instant::now();
                        self.takes.values_mut().for_each(Take::flush);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.empty_ring();
                    self.takes.values_mut().for_each(Take::flush);
                    return;
                }
            }
        }
    }

    /// First everything out of the ring buffer, then to disk.
    fn empty_ring(&mut self) {
        while let Ok(chunk) = self.chunks.pop() {
            if let Some(take) = self.takes.get_mut(&chunk.track_id) {
                take.add(&chunk);
            }
        }
        self.takes.values_mut().for_each(Take::write);
    }
}

struct Take {
    track_id: TrackId,
    path: PathBuf,
    sample_rate: u32,
    left: Vec<f32>,
    right: Vec<f32>,
    /// `None` before the first audio.
    file: Option<Result<WavWriter, String>>,
    /// Frames in `file`.
    written: usize,
    progress: TakeProgress,
}

impl Take {
    fn new(track_id: TrackId, path: PathBuf, sample_rate: u32, progress: TakeProgress) -> Self {
        Self {
            track_id,
            path,
            sample_rate,
            left: Vec::new(),
            right: Vec::new(),
            file: None,
            written: 0,
            progress,
        }
    }

    fn add(&mut self, chunk: &RecordedAudioChunk) {
        let frames = usize::from(chunk.frames).min(chunk.left.len());
        if frames == 0 {
            return;
        }
        let from = self.left.len();
        self.left.extend_from_slice(&chunk.left[..frames]);
        self.right.extend_from_slice(&chunk.right[..frames]);

        let whole = |frames: usize| frames / PEAK_BLOCK_SIZE;
        let new_blocks = whole(from)..whole(self.left.len());
        if from == 0 || !new_blocks.is_empty() {
            let mut progress = self.progress.0.lock().unwrap_or_else(PoisonError::into_inner);
            progress.start_sample.get_or_insert(chunk.start_sample);
            for block in new_blocks {
                let frames = block * PEAK_BLOCK_SIZE..(block + 1) * PEAK_BLOCK_SIZE;
                let mono = self.left[frames.clone()].iter().zip(&self.right[frames]);
                progress.peaks.push(mono.fold((0.0, 0.0), |(min, max), (l, r)| {
                    let sample = 0.5 * (l + r);
                    (f32::min(min, sample), f32::max(max, sample))
                }));
            }
        }
    }

    /// Bring the file up to what has been recorded.
    fn write(&mut self) {
        let (left, right) = (&self.left[self.written..], &self.right[self.written..]);
        if left.is_empty() {
            return;
        }
        let file = self.file.get_or_insert_with(|| {
            WavWriter::create(&self.path, self.sample_rate).map_err(|e| e.to_string())
        });
        if let Ok(writer) = file
            && let Err(err) = writer.write(left, right)
        {
            *file = Err(err.to_string());
        }
        self.written = self.left.len();
    }

    fn flush(&mut self) {
        if let Some(Ok(writer)) = &mut self.file
            && let Err(err) = writer.flush()
        {
            self.file = Some(Err(err.to_string()));
        }
    }

    fn finish(mut self) -> Option<(RecordedTake, Option<WavWriter>)> {
        self.write();
        self.flush();
        let (path, writer) = match self.file? {
            Ok(writer) => (Ok(self.path), Some(writer)),
            Err(err) => (Err(format!("'{}': {err}", self.path.display())), None),
        };
        let progress = self.progress.0.lock().unwrap_or_else(PoisonError::into_inner);
        let version = path.as_deref().map_or(0, file_version);
        let audio = AudioBuffer::from_stereo(self.sample_rate, self.left, self.right);
        let take = RecordedTake {
            track_id: self.track_id,
            start_sample: progress.start_sample?,
            audio: audio.with_file_version(version),
            file: path,
        };
        Some((take, writer))
    }
}

#[cfg(test)]
mod tests {
    use daw_core::RECORD_AUDIO_CHUNK_FRAMES;

    use super::*;
    use crate::wav::read_wav_f32;

    const A: TrackId = TrackId(7);
    const B: TrackId = TrackId(8);

    fn chunk(track_id: TrackId, start: u64, frames: usize) -> RecordedAudioChunk {
        let mut left = [0.0; RECORD_AUDIO_CHUNK_FRAMES];
        for (i, sample) in left[..frames].iter_mut().enumerate() {
            *sample = ((start as usize + i) as f32 * 0.01).sin();
        }
        let right = left.map(|s| s * 0.5);
        RecordedAudioChunk { track_id, start_sample: start, frames: frames as u16, left, right }
    }

    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("daw-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn wait_for(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(10), "waited too long");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn takes_are_on_disk_as_they_were_recorded() {
        let dir = folder("takes");
        let (mut ring, chunks) = rtrb::RingBuffer::new(64);
        let recorder = Recorder::new(chunks);
        ring.push(chunk(A, 5, 256)).unwrap();
        recorder.begin();
        let progress = recorder.start(A, dir.join("a.wav"), 48_000);
        recorder.start(B, dir.join("b.wav"), 48_000);

        // Many times what the ring buffer holds, while nobody but the recorder empties it.
        let mut expected = Vec::new();
        for i in 0..1_000 {
            let frames = if i % 3 == 0 { 100 } else { 256 };
            let next = chunk(A, 1_000 + expected.len() as u64, frames);
            expected.extend_from_slice(&next.left[..frames]);
            wait_for(|| !ring.is_full());
            ring.push(next).unwrap();
        }
        let mut peaks = Vec::new();
        wait_for(|| progress.0.lock().unwrap().peaks.len() == expected.len() / PEAK_BLOCK_SIZE);
        assert_eq!(progress.update(&mut peaks), Some(1_000));
        assert_eq!(progress.update(&mut peaks), Some(1_000));
        assert_eq!(peaks.len(), expected.len() / PEAK_BLOCK_SIZE);

        let takes = recorder.finish(vec![A, B]);
        assert_eq!(takes.len(), 1, "a track that recorded nothing has no take");
        assert!(!dir.join("b.wav").exists());
        let take = &takes[0];
        assert_eq!((take.track_id, take.start_sample), (A, 1_000));
        assert!(take.audio.left[..] == expected[..]);
        let file = read_wav_f32(take.file.as_ref().unwrap()).unwrap().unwrap();
        assert!(file.left[..] == expected[..] && file.right[..] == take.audio.right[..]);
        drop(recorder);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_missed_right_after_the_start() {
        let dir = folder("start");
        let (mut ring, chunks) = rtrb::RingBuffer::new(64);
        let recorder = Recorder::new(chunks);
        for i in 0..200 {
            recorder.start(A, dir.join(format!("{i}.wav")), 48_000);
            ring.push(chunk(A, 0, 256)).unwrap();
            assert_eq!(recorder.finish(vec![A]).len(), 1, "take {i}");
        }
        drop(recorder);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unfinished_take_can_be_played() {
        let dir = folder("crash");
        let (mut ring, chunks) = rtrb::RingBuffer::new(64);
        let recorder = Recorder::new(chunks);
        recorder.begin();
        recorder.start(A, dir.join("a.wav"), 48_000);
        ring.push(chunk(A, 0, 256)).unwrap();
        // Read while the recording goes on: what a crash would leave behind.
        let file = dir.join("a.wav");
        let frames = || read_wav_f32(&file).ok().flatten().map_or(0, |a| a.frame_count());
        wait_for(|| frames() == 256);
        drop(recorder);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_take_outlives_a_file_that_cannot_be_written() {
        let dir = folder("full");
        std::fs::write(&dir, "a file where the folder should go").unwrap();
        let (mut ring, chunks) = rtrb::RingBuffer::new(64);
        let recorder = Recorder::new(chunks);
        recorder.begin();
        recorder.start(A, dir.join("a.wav"), 48_000);
        ring.push(chunk(A, 0, 256)).unwrap();
        let takes = recorder.finish(vec![A]);
        assert!(takes[0].file.is_err());
        assert_eq!(takes[0].audio.frame_count(), 256);
        std::fs::remove_file(dir).unwrap();
    }
}
