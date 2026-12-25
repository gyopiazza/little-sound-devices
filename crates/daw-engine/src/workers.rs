//! Threads that help the audio callback with a block.
//!
//! A block is a set of tasks, some of which have to wait for others. The callback takes the most
//! urgent task itself, wakes as many threads as are of use, and returns only when all tasks are
//! done and no thread looks at them any more. Nothing here locks or allocates once it is set up.
//!
//! Threads are not tied to tasks: whichever is free takes the next one. After a task, a thread
//! goes on with one that was waiting for it, whose input is still in the cache of its core.

use std::cell::UnsafeCell;
use std::hint::spin_loop;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering::*};
use std::thread::{self, JoinHandle, Thread};

use crate::realtime::{FloatMode, RealtimeThread, ThreadSettings, Workgroup};

const WORDS: usize = 3;
pub(crate) const MAX_TASKS: usize = WORDS * 64;
/// Including the callback.
pub(crate) const MAX_THREADS: usize = 64;
/// How often a thread looks for another task before it sleeps: for some 10 µs, about as long as
/// waking it takes.
const LOOKS_BEFORE_SLEEP: usize = 1_000;

pub(crate) trait Tasks: Sync {
    /// Do task `index`.
    ///
    /// # Safety
    /// Every task it waits for is done, and it is done only once per block.
    unsafe fn run(&self, index: usize);
}

/// A set of numbers below [`MAX_TASKS`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TaskSet([u64; WORDS]);

impl TaskSet {
    /// Returns whether `index` was not in it yet.
    pub(crate) fn insert(&mut self, index: usize) -> bool {
        let (word, bit) = (&mut self.0[index / 64], 1 << (index % 64));
        let is_new = *word & bit == 0;
        *word |= bit;
        is_new
    }

    /// In ascending order.
    pub(crate) fn iter(self) -> impl Iterator<Item = usize> {
        self.0.into_iter().enumerate().flat_map(|(i, mut word)| {
            std::iter::from_fn(move || {
                let bit = word.trailing_zeros() as usize;
                (word != 0).then(|| {
                    word &= word - 1;
                    i * 64 + bit
                })
            })
        })
    }
}

/// Which tasks wait for which. A task only ever waits for ones with a lower number, so doing them
/// one after another works too, and they cannot wait for each other in a circle.
pub(crate) struct TaskGraph {
    len: usize,
    /// How many tasks each one waits for.
    waits_for: [u16; MAX_TASKS],
    /// The tasks that wait for each one.
    waiting: [TaskSet; MAX_TASKS],
}

impl TaskGraph {
    pub(crate) fn new() -> Self {
        Self {
            len: 0,
            waits_for: [0; MAX_TASKS],
            waiting: [TaskSet::default(); MAX_TASKS],
        }
    }

    pub(crate) fn reset(&mut self, len: usize) {
        assert!(len <= MAX_TASKS);
        *self = Self::new();
        self.len = len;
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Have `after` wait for `before`, which has the lower number.
    pub(crate) fn add(&mut self, before: usize, after: usize) {
        assert!(before < after && after < self.len);
        if self.waiting[before].insert(after) {
            self.waits_for[after] += 1;
        }
    }

    /// For each task, how long it and the longest chain of tasks waiting for it take.
    pub(crate) fn time_to_end(&self, costs: &[f32; MAX_TASKS]) -> [f32; MAX_TASKS] {
        let mut times = *costs;
        for task in (0..self.len).rev() {
            let longest = self.waiting[task].iter().map(|t| times[t]).fold(0.0, f32::max);
            times[task] += longest;
        }
        times
    }
}

/// What the threads need to know about a block.
struct Job {
    tasks: *const dyn Tasks,
    graph: *const TaskGraph,
    /// The tasks, from the most to the least urgent, and the place of each in that list.
    by_urgency: [u8; MAX_TASKS],
    place: [u8; MAX_TASKS],
    float_mode: FloatMode,
}

struct Shared {
    /// Written by the callback while `is_open` is false and `inside` is 0. Read by threads that
    /// count themselves as `inside` and then find `is_open` to be true.
    job: UnsafeCell<Option<Job>>,
    is_open: AtomicBool,
    inside: AtomicUsize,
    /// Tasks not done yet.
    left: AtomicUsize,
    /// How many tasks each one still waits for.
    waits_for: [AtomicU16; MAX_TASKS],
    /// Tasks that can start, by their place in `by_urgency`.
    ready: [AtomicU64; WORDS],
    /// Threads that sleep, a bit for each.
    asleep: AtomicU64,
    /// Threads that may be woken for this block.
    wanted: AtomicU64,
    quits: AtomicBool,
    settings: ThreadSettings,
    /// To wake them. Set once all have started.
    threads: OnceLock<Vec<Thread>>,
}

// SAFETY: `job` is only accessed as described there, and what it points to is `Sync`. All the rest
// is atomic.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

pub(crate) struct Workers {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

/// Tells the threads about changes of the output device.
#[derive(Clone)]
pub(crate) struct WorkersHandle(Arc<Shared>);

impl WorkersHandle {
    /// Have the threads join the workgroup of the device that now plays.
    pub(crate) fn set_workgroup(&self, workgroup: Workgroup) {
        self.0.settings.set_workgroup(workgroup);
    }
}

impl Workers {
    /// Start threads so that there are `threads` with the callback. An error if macOS
    /// does not let them run in real time: the callback would wait for threads that wait for
    /// others.
    pub(crate) fn start(threads: usize, needs_realtime: bool) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            job: UnsafeCell::new(None),
            is_open: AtomicBool::new(false),
            inside: AtomicUsize::new(0),
            left: AtomicUsize::new(0),
            waits_for: [const { AtomicU16::new(0) }; MAX_TASKS],
            ready: [const { AtomicU64::new(0) }; WORDS],
            asleep: AtomicU64::new(0),
            wanted: AtomicU64::new(0),
            quits: AtomicBool::new(false),
            settings: ThreadSettings::default(),
            threads: OnceLock::new(),
        });
        let mut workers = Self {
            shared,
            threads: Vec::new(),
        };
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        for index in 0..threads.clamp(1, MAX_THREADS) - 1 {
            let shared = Arc::clone(&workers.shared);
            let started_tx = started_tx.clone();
            let thread = thread::Builder::new()
                .name(format!("daw-audio-{}", index + 2))
                .spawn(move || {
                    let realtime = needs_realtime.then(|| RealtimeThread::new(&shared.settings));
                    let (realtime, result) = match realtime {
                        Some(Ok(thread)) => (Some(thread), Ok(())),
                        Some(Err(e)) => (None, Err(e)),
                        None => (None, Ok(())),
                    };
                    let is_ok = result.is_ok();
                    let _ = started_tx.send(result);
                    if is_ok {
                        shared.help(index, realtime);
                    }
                })
                .map_err(|e| format!("failed to start an audio thread: {e}"))?;
            workers.threads.push(thread);
        }
        for _ in 0..workers.threads.len() {
            started_rx.recv().map_err(|e| e.to_string())??;
        }
        let threads = workers.threads.iter().map(|t| t.thread().clone());
        let _ = workers.shared.threads.set(threads.collect());
        Ok(workers)
    }

    /// Threads including the callback.
    pub(crate) fn thread_count(&self) -> usize {
        self.threads.len() + 1
    }

    pub(crate) fn handle(&self) -> WorkersHandle {
        WorkersHandle(Arc::clone(&self.shared))
    }

    /// Audio thread: how long a block plays, so that the system knows when it has to be done.
    #[inline]
    pub(crate) fn set_block_time(&self, block_ns: u64) {
        self.shared.settings.set_block_time(block_ns);
    }

    /// Audio thread: do all tasks on up to `threads` threads, those first that are followed by the
    /// longest `time_to_end`.
    pub(crate) fn run(
        &mut self,
        tasks: &dyn Tasks,
        graph: &TaskGraph,
        time_to_end: &[f32; MAX_TASKS],
        threads: usize,
    ) {
        let shared = &*self.shared;
        let len = graph.len;
        let mut job = Job {
            // SAFETY: only makes the lifetime longer. No thread uses it after this function.
            tasks: unsafe {
                std::mem::transmute::<*const (dyn Tasks + '_), *const (dyn Tasks + 'static)>(tasks)
            },
            graph,
            by_urgency: std::array::from_fn(|i| i as u8),
            place: [0; MAX_TASKS],
            float_mode: FloatMode::current(),
        };
        job.by_urgency[..len].sort_unstable_by(|&a, &b| {
            let (time_a, time_b) = (time_to_end[a as usize], time_to_end[b as usize]);
            time_b.total_cmp(&time_a).then(a.cmp(&b))
        });

        let mut first = None;
        let mut ready = TaskSet::default();
        let mut ready_count = 0;
        for (place, &task) in job.by_urgency[..len].iter().enumerate() {
            let task = task as usize;
            job.place[task] = place as u8;
            shared.waits_for[task].store(graph.waits_for[task], Relaxed);
            if graph.waits_for[task] > 0 {
                continue;
            }
            if first.is_none() {
                first = Some(task);
            } else {
                ready.insert(place);
                ready_count += 1;
            }
        }
        let helpers = threads.clamp(1, self.thread_count()) - 1;
        shared.wanted.store((1u64 << helpers) - 1, Relaxed);
        shared.left.store(len, Relaxed);
        for (word, bits) in shared.ready.iter().zip(ready.0) {
            word.store(bits, Relaxed);
        }
        // SAFETY: the last call closed the job and waited until no thread was inside.
        unsafe { *shared.job.get() = Some(job) };
        shared.is_open.store(true, SeqCst);
        shared.wake(ready_count);

        // SAFETY: written above, and next written by the next call.
        let job = unsafe { (*shared.job.get()).as_ref().unwrap_unchecked() };
        shared.work(job, first);
        while shared.left.load(Acquire) > 0 {
            match shared.claim(job) {
                Some(task) => shared.work(job, Some(task)),
                None => spin_loop(),
            }
        }
        job.float_mode.apply();
        shared.is_open.store(false, SeqCst);
        while shared.inside.load(SeqCst) > 0 {
            spin_loop();
        }
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.shared.quits.store(true, SeqCst);
        for thread in self.threads.drain(..) {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

impl Shared {
    /// What a thread does until the engine stops.
    fn help(&self, index: usize, mut realtime: Option<RealtimeThread>) {
        let own_bit = 1u64 << index;
        while !self.quits.load(SeqCst) {
            self.inside.fetch_add(1, SeqCst);
            // Either this is seen to be open, or the callback, which closes it before it looks
            // at `inside`, waits for this thread.
            if self.is_open.load(SeqCst) {
                // SAFETY: see `job`.
                let job = unsafe { (*self.job.get()).as_ref().unwrap_unchecked() };
                self.work_until_done(job);
            }
            self.inside.fetch_sub(1, SeqCst);

            self.asleep.fetch_or(own_bit, SeqCst);
            // Whoever adds a task looks at `asleep` after that, so either this sees the task or
            // it is woken. A thread woken before it sleeps does not fall asleep.
            let has_work = self.is_open.load(SeqCst) && self.is_any_ready();
            if !(has_work && self.wanted.load(Relaxed) & own_bit != 0) && !self.quits.load(SeqCst) {
                thread::park();
            }
            self.asleep.fetch_and(!own_bit, SeqCst);
            if let Some(realtime) = &mut realtime {
                realtime.update(&self.settings);
            }
        }
    }

    fn work_until_done(&self, job: &Job) {
        let mut looks = 0;
        while looks < LOOKS_BEFORE_SLEEP && self.left.load(Acquire) > 0 {
            match self.claim(job) {
                Some(task) => {
                    self.work(job, Some(task));
                    looks = 0;
                }
                None => {
                    looks += 1;
                    spin_loop();
                }
            }
        }
    }

    /// Do `task`, and then those that were waiting for it.
    fn work(&self, job: &Job, mut task: Option<usize>) {
        while let Some(index) = task {
            // A plugin may have changed it.
            job.float_mode.apply();
            let abort_on_panic = AbortOnPanic;
            // SAFETY: the callback keeps both alive while a thread is inside. `index` was claimed
            // by this thread alone, after the last task it waits for was done.
            let graph = unsafe {
                (*job.tasks).run(index);
                &*job.graph
            };
            std::mem::forget(abort_on_panic);
            task = self.finish(job, graph, index);
        }
    }

    /// Returns the most urgent task that can start now, and leaves the others to other threads.
    fn finish(&self, job: &Job, graph: &TaskGraph, index: usize) -> Option<usize> {
        let mut next: Option<u8> = None;
        let mut others = 0;
        for waiting in graph.waiting[index].iter() {
            // Makes what this task wrote visible to the thread that does `waiting`.
            if self.waits_for[waiting].fetch_sub(1, AcqRel) != 1 {
                continue;
            }
            let place = job.place[waiting];
            let other = match next {
                None => {
                    next = Some(place);
                    continue;
                }
                Some(chosen) => {
                    next = Some(chosen.min(place));
                    chosen.max(place) as usize
                }
            };
            self.ready[other / 64].fetch_or(1 << (other % 64), SeqCst);
            others += 1;
        }
        self.wake(others);
        self.left.fetch_sub(1, AcqRel);
        next.map(|place| job.by_urgency[place as usize] as usize)
    }

    /// Take the most urgent task that is ready.
    fn claim(&self, job: &Job) -> Option<usize> {
        for (i, word) in self.ready.iter().enumerate() {
            let mut bits = word.load(Acquire);
            while bits != 0 {
                let bit = bits & bits.wrapping_neg();
                let before = word.fetch_and(!bit, AcqRel);
                if before & bit != 0 {
                    let place = i * 64 + bit.trailing_zeros() as usize;
                    return Some(job.by_urgency[place] as usize);
                }
                bits = before;
            }
        }
        None
    }

    fn is_any_ready(&self) -> bool {
        self.ready.iter().any(|word| word.load(SeqCst) != 0)
    }

    /// Wake up to `count` threads.
    fn wake(&self, count: usize) {
        for _ in 0..count {
            let asleep = self.asleep.load(SeqCst) & self.wanted.load(Relaxed);
            if asleep == 0 {
                return;
            }
            let bit = asleep & asleep.wrapping_neg();
            if self.asleep.fetch_and(!bit, SeqCst) & bit == 0 {
                continue;
            }
            if let Some(threads) = self.threads.get() {
                threads[bit.trailing_zeros() as usize].unpark();
            }
        }
    }
}

/// Ends the app when a task panics. The callback would wait for that task forever, and a panic in
/// the callback itself ends the app as well.
struct AbortOnPanic;

impl Drop for AbortOnPanic {
    fn drop(&mut self) {
        std::process::abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Checks that tasks run once, and after those they wait for.
    struct Recorder<'a> {
        before: &'a [Vec<usize>],
        /// Not atomic, so that ThreadSanitizer finds any access that is not in order.
        done: Vec<UnsafeCell<u32>>,
        round: u32,
        work: u32,
    }

    unsafe impl Sync for Recorder<'_> {}

    impl Tasks for Recorder<'_> {
        unsafe fn run(&self, index: usize) {
            for &before in &self.before[index] {
                let done = unsafe { *self.done[before].get() };
                assert_eq!(done, self.round, "{index} ran before {before}");
            }
            for i in 0..self.work * (index as u32 % 5) {
                std::hint::black_box(i);
            }
            let done = unsafe { &mut *self.done[index].get() };
            assert_eq!(*done, self.round - 1, "{index} ran twice");
            *done = self.round;
        }
    }

    fn random(state: &mut u64, below: usize) -> usize {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*state >> 33) as usize % below
    }

    #[test]
    fn tasks_run_once_and_after_those_they_wait_for() {
        for threads in [1, 2, 4, 8] {
            let mut workers = Workers::start(threads, false).unwrap();
            assert_eq!(workers.thread_count(), threads);
            let mut seed = threads as u64;
            for _ in 0..40 {
                let len = 1 + random(&mut seed, MAX_TASKS);
                let mut graph = TaskGraph::new();
                graph.reset(len);
                let mut before = vec![Vec::new(); len];
                for after in 1..len {
                    for _ in 0..random(&mut seed, 4) {
                        let task = random(&mut seed, after);
                        graph.add(task, after);
                        before[after].push(task);
                    }
                }
                let mut costs = [0.0; MAX_TASKS];
                for cost in &mut costs {
                    *cost = random(&mut seed, 100) as f32;
                }
                let mut tasks = Recorder {
                    before: &before,
                    done: (0..len).map(|_| UnsafeCell::new(0)).collect(),
                    round: 0,
                    work: random(&mut seed, 400) as u32,
                };
                for round in 1..=50 {
                    tasks.round = round;
                    let limit = 1 + random(&mut seed, threads);
                    workers.run(&tasks, &graph, &graph.time_to_end(&costs), limit);
                    assert!(tasks.done.iter_mut().all(|done| *done.get_mut() == round));
                    if round % 16 == 0 {
                        // Let the threads fall asleep.
                        thread::sleep(Duration::from_micros(200));
                    }
                }
            }
        }
    }

    #[test]
    fn independent_tasks_run_at_the_same_time() {
        struct Meet(std::sync::Barrier);
        impl Tasks for Meet {
            unsafe fn run(&self, _: usize) {
                self.0.wait();
            }
        }
        let mut workers = Workers::start(4, false).unwrap();
        let mut graph = TaskGraph::new();
        graph.reset(4);
        // Never returns unless all four run at once.
        for _ in 0..100 {
            workers.run(&Meet(std::sync::Barrier::new(4)), &graph, &[0.0; MAX_TASKS], 4);
        }
    }

    #[test]
    fn time_to_end_is_that_of_the_longest_path() {
        // 0 -> 2 -> 3, 1 -> 3, 4 alone.
        let mut graph = TaskGraph::new();
        graph.reset(5);
        for (before, after) in [(0, 2), (2, 3), (1, 3), (1, 3)] {
            graph.add(before, after);
        }
        assert_eq!(graph.waits_for[3], 2, "twice the same is once");
        let mut costs = [0.0; MAX_TASKS];
        costs[..5].copy_from_slice(&[1.0, 5.0, 2.0, 3.0, 4.0]);
        assert_eq!(graph.time_to_end(&costs)[..5], [6.0, 8.0, 5.0, 3.0, 4.0]);
    }

    #[test]
    fn sets_go_through_their_numbers_in_order() {
        let mut set = TaskSet::default();
        for index in [190, 0, 64, 63, 5, 128] {
            assert!(set.insert(index));
            assert!(!set.insert(index));
        }
        assert_eq!(set.iter().collect::<Vec<_>>(), [0, 5, 63, 64, 128, 190]);
    }
}
