//! Which tracks and returns can render at the same time, and whether that is worth it.

use std::time::Instant;

use super::*;
use crate::workers::{MAX_TASKS, TaskGraph, TaskSet, Tasks, Workers};

const _: () = assert!(MAX_TRACKS + MAX_RETURNS <= MAX_TASKS);

/// Below this share of the time a block plays, even in the worst of the recent ones, one thread is quick enough and more would only cost
/// energy.
const START_LOAD: f32 = 0.25;
/// Once several threads render, they go on until the load falls below this one.
const STOP_LOAD: f32 = 0.15;
/// Frames after which a peak counts half: half a second at 48 kHz. Plugins that collect samples
/// and then work through them at once do so several times within that.
const PEAK_HALF_LIFE: f32 = 24_000.0;
/// Pieces of a block may be as short as one frame, and would seem to take very long per frame.
const MIN_MEASURED_FRAMES: usize = 32;
/// What other threads have to save at least, as waking them takes time too.
const MIN_SAVING_NS: f32 = 50_000.0;

/// Tasks are the tracks in the order they are rendered, and then the returns.
pub(super) struct Schedule {
    pub(super) tasks: TaskGraph,
    /// The tracks that send to each return, as positions in the order they are rendered.
    pub(super) senders: [TaskSet; MAX_RETURNS],
    workers: Option<Workers>,
    is_parallel: bool,
    /// For tests, which render in no time.
    #[cfg(test)]
    pub(super) always_parallel: bool,
}

impl Schedule {
    pub(super) fn new() -> Self {
        Self {
            tasks: TaskGraph::new(),
            senders: [TaskSet::default(); MAX_RETURNS],
            workers: None,
            is_parallel: false,
            #[cfg(test)]
            always_parallel: false,
        }
    }

    pub(super) fn set_workers(&mut self, workers: Option<Workers>) {
        self.workers = workers;
    }

    fn is_always_parallel(&self) -> bool {
        #[cfg(test)]
        return self.always_parallel;
        #[cfg(not(test))]
        false
    }

    /// Render all tasks, at the same time if that is of use. `costs` is how long each one is
    /// expected to take, in nanoseconds.
    pub(super) fn run(&mut self, renderer: &Renderer<'_>, costs: &[f32; MAX_TASKS], block_ns: f32) {
        let threads = self.threads_worth_using(costs, block_ns);
        let always = self.is_always_parallel();
        if let Some(workers) = self.workers.as_mut().filter(|_| always || threads > 1) {
            let threads = if always { workers.thread_count() } else { threads };
            workers.run(renderer, &self.tasks, &self.tasks.time_to_end(costs), threads);
            return;
        }
        for task in 0..self.tasks.len() {
            // SAFETY: a task only waits for ones before it.
            unsafe { renderer.run(task) };
        }
    }

    fn threads_worth_using(&mut self, costs: &[f32; MAX_TASKS], block_ns: f32) -> usize {
        let Some(workers) = &self.workers else {
            return 1;
        };
        let total: f32 = costs[..self.tasks.len()].iter().sum();
        let least = if self.is_parallel { STOP_LOAD } else { START_LOAD };
        self.is_parallel = total >= least * block_ns;
        if !self.is_parallel {
            return 1;
        }
        // However many threads there are, the longest path takes as long as it does.
        let longest = self.tasks.time_to_end(costs).into_iter().fold(1.0, f32::max);
        let threads = ((total / longest).ceil() as usize).min(workers.thread_count());
        let saving = total - longest.max(total / threads as f32);
        if saving < MIN_SAVING_NS {
            return 1;
        }
        threads
    }

    /// Audio thread: how long the blocks of the device play.
    pub(super) fn set_block_time(&self, block_ns: u64) {
        if let Some(workers) = &self.workers {
            workers.set_block_time(block_ns);
        }
    }
}

/// How long a track takes to render, per frame, in the worst of the recent blocks. An average would
/// hide plugins that do most of their work in a few blocks, often in the same ones as others.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Cost {
    ns_per_frame: f32,
}

impl Cost {
    pub(super) fn of_block(self, frames: usize) -> f32 {
        self.ns_per_frame * frames as f32
    }

    /// Run `render` and add what it takes.
    #[inline]
    pub(super) fn measure(&mut self, frames: usize, render: impl FnOnce()) {
        let started = Instant::now();
        render();
        self.add(frames, started.elapsed().as_nanos() as f32);
    }

    #[inline]
    fn add(&mut self, frames: usize, ns: f32) {
        // Close to 0.5^(frames / PEAK_HALF_LIFE), for blocks far shorter than that.
        let kept = (1.0 - std::f32::consts::LN_2 * frames as f32 / PEAK_HALF_LIFE).max(0.5);
        let ns_per_frame = ns / frames.max(MIN_MEASURED_FRAMES) as f32;
        self.ns_per_frame = ns_per_frame.max(self.ns_per_frame * kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMES: usize = 128;
    const BLOCK_NS: f32 = FRAMES as f32 * 1e9 / 48_000.0;

    /// The threads used for each of `blocks`, in which each of 8 tracks takes a share of the time.
    fn threads_used(blocks: impl Iterator<Item = f32>) -> Vec<usize> {
        let mut schedule = Schedule::new();
        schedule.tasks.reset(8);
        schedule.set_workers(Some(Workers::start(4, false).unwrap()));
        let mut costs = [Cost::default(); 8];
        blocks
            .map(|share| {
                let mut expected = [0.0; MAX_TASKS];
                for (ns, cost) in expected.iter_mut().zip(&costs) {
                    *ns = cost.of_block(FRAMES);
                }
                let threads = schedule.threads_worth_using(&expected, BLOCK_NS);
                for cost in &mut costs {
                    cost.add(FRAMES, share * BLOCK_NS);
                }
                threads
            })
            .collect()
    }

    #[test]
    fn plugins_that_work_in_bursts_get_all_threads() {
        // 8 tracks at 12% fill the block they all work in, but average 6%.
        let threads = threads_used((1..200).map(|i| if i % 16 == 0 { 0.12 } else { 0.0 }));
        assert!(threads[16..].iter().all(|&threads| threads == 4), "{threads:?}");
    }

    #[test]
    fn small_projects_stay_on_one_thread() {
        assert!(threads_used((0..200).map(|_| 0.02)).iter().all(|&threads| threads == 1));
    }

    #[test]
    fn one_thread_renders_again_some_time_after_a_burst() {
        let two_seconds = 2 * 48_000 / FRAMES;
        let threads = threads_used((0..two_seconds).map(|i| if i == 0 { 0.12 } else { 0.0 }));
        assert_eq!((threads[1], threads[two_seconds - 1]), (4, 1));
    }

    #[test]
    fn a_piece_of_a_block_does_not_count_as_a_burst() {
        let mut cost = Cost::default();
        cost.add(FRAMES, 1_000.0);
        cost.add(1, 200.0);
        assert!(cost.of_block(FRAMES) <= 1_000.0);
    }
}
