//! One owner for how benchmark workers are set up, started and timed.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use futures::future::try_join_all;
use tokio::sync::Barrier;

use crate::scenarios::RequestSample;

/// What the workers did, and how long each phase took.
#[derive(Debug, Default)]
pub(crate) struct Measured {
    /// One per request that was attempted.
    pub(crate) samples: Vec<RequestSample>,
    /// One per worker that could not start. None of its requests was sent.
    pub(crate) setup_errors: Vec<String>,
    /// Starting every worker and its resources.
    pub(crate) setup_time: Duration,
    /// First request to last answer, with every worker ready beforehand.
    pub(crate) wall_time: Duration,
}

/// Split `total` requests over the workers, wait until all are ready, then
/// time the requests alone. `work` gets the worker's index, its share of the
/// requests and what `setup` made for it.
pub(crate) async fn run<S, Setup, Ready, Work, Done>(
    total: usize,
    concurrency: usize,
    setup: Setup,
    work: Work,
) -> Result<Measured>
where
    S: Send + 'static,
    Setup: Fn() -> Ready,
    Ready: Future<Output = Result<S, String>> + Send + 'static,
    Work: Fn(usize, usize, S) -> Done + Clone + Send + 'static,
    Done: Future<Output = Vec<RequestSample>> + Send + 'static,
{
    let workers = concurrency.min(total).max(1);
    let barrier = Arc::new(Barrier::new(workers));
    let created = Instant::now();
    let tasks = (0..workers).map(|index| {
        let count = total / workers + usize::from(index < total % workers);
        let (barrier, ready, work) = (barrier.clone(), setup(), work.clone());
        tokio::spawn(async move {
            let ready = ready.await;
            // A worker that failed still arrives, or the others would wait.
            barrier.wait().await;
            let started = Instant::now();
            let samples = match ready {
                Ok(state) => Ok(work(index, count, state).await),
                Err(error) => Err(error),
            };
            (started, Instant::now(), samples)
        })
    });
    let joined = try_join_all(tasks).await.context("join benchmark workers")?;

    let started = joined.iter().map(|worker| worker.0).min().unwrap_or(created);
    let mut measured = Measured {
        setup_time: started - created,
        ..Measured::default()
    };
    for (_, finished, samples) in joined {
        match samples {
            Ok(samples) => {
                measured.wall_time = measured.wall_time.max(finished - started);
                measured.samples.extend(samples);
            }
            Err(error) => measured.setup_errors.push(error),
        }
    }
    Ok(measured)
}

#[cfg(test)]
mod tests;
