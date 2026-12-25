//! Which tracks and returns can render at the same time, and whether that is worth it.

use std::time::Instant;

use super::*;
use crate::workers::{MAX_TASKS, TaskGraph, TaskSet, Tasks, Workers};

const _: () = assert!(MAX_TRACKS + MAX_RETURNS <= MAX_TASKS);

/// Below this share of the time a block plays, one thread is quick enough and more would only cost
/// energy.
const START_LOAD: f32 = 0.25;
/// Once several threads render, they go on until the load falls below this one.
const STOP_LOAD: f32 = 0.15;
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

/// How long a track takes to render, per frame, averaged over some blocks.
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
        let ns_per_frame = started.elapsed().as_nanos() as f32 / frames.max(1) as f32;
        self.ns_per_frame += (ns_per_frame - self.ns_per_frame) * 0.25;
    }
}
