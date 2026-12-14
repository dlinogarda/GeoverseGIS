//! Background work.
//!
//! Every GDAL invocation happens on a worker thread so the UI keeps
//! repainting. The previous version had a single `Option<Receiver<..>>`
//! slot, which meant one job at a time and no way to tell which job a result
//! belonged to. This tracks jobs by id and keeps a queue.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use crate::layer::{LayerSource, Prepared};

pub type JobId = u64;

/// What a finished job produced.
#[derive(Debug)]
pub struct JobOutput {
    /// Files written, to be added as layers.
    pub outputs: Vec<(PathBuf, LayerSource)>,
    /// Text for the log.
    pub message: String,
    /// Non-fatal notes from the tool.
    pub warnings: Vec<String>,
    /// Layers read on the worker thread, ready for the UI to adopt.
    ///
    /// Decoding a preview and parsing a few hundred thousand vertices takes
    /// long enough to drop frames, so it happens here; only the GPU upload,
    /// which must be on the UI thread, is left for the caller.
    pub prepared: Vec<Prepared>,
}

impl JobOutput {
    pub fn message(msg: impl Into<String>) -> Self {
        Self {
            outputs: Vec::new(),
            message: msg.into(),
            warnings: Vec::new(),
            prepared: Vec::new(),
        }
    }

    pub fn with_prepared(mut self, prepared: Prepared) -> Self {
        self.prepared.push(prepared);
        self
    }

    pub fn with_output(mut self, path: PathBuf, source: LayerSource) -> Self {
        self.outputs.push((path, source));
        self
    }

    pub fn with_warning(mut self, w: impl Into<String>) -> Self {
        self.warnings.push(w.into());
        self
    }
}

/// A job in flight.
pub struct Job {
    pub id: JobId,
    pub label: String,
    pub started: std::time::Instant,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<JobOutput, String>>,
}

impl Job {
    pub fn elapsed(&self) -> std::time::Duration {
        self.started.elapsed()
    }

    /// Ask the job to stop.
    ///
    /// Cooperative only: a GDAL subprocess already running is left to finish,
    /// because killing `gdalwarp` mid-write leaves a truncated GeoTIFF that
    /// looks valid to a file manager. The flag is checked between steps.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// A handle passed into the worker closure.
#[derive(Clone)]
pub struct JobContext {
    cancel: Arc<AtomicBool>,
}

impl JobContext {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Return an error if the job has been cancelled, for use between steps.
    pub fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            Err("cancelled".to_string())
        } else {
            Ok(())
        }
    }
}

/// The set of running jobs.
#[derive(Default)]
pub struct JobQueue {
    jobs: Vec<Job>,
    next_id: JobId,
}

/// A job that has finished, ready for the application to apply.
pub struct Finished {
    pub id: JobId,
    pub label: String,
    pub duration: std::time::Duration,
    pub result: Result<JobOutput, String>,
}

impl JobQueue {
    /// Spawn work on a background thread.
    pub fn spawn<F>(&mut self, label: impl Into<String>, work: F) -> JobId
    where
        F: FnOnce(JobContext) -> Result<JobOutput, String> + Send + 'static,
    {
        self.next_id += 1;
        let id = self.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let ctx = JobContext {
            cancel: cancel.clone(),
        };
        let label = label.into();
        let thread_label = label.clone();
        // A panic in a worker must not take down the UI, and must not leave
        // the job pending forever: catch it and report it as a failure.
        std::thread::Builder::new()
            .name(format!("geoversegis-job-{id}"))
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(ctx)))
                    .unwrap_or_else(|_| {
                        Err(format!("{thread_label} panicked; see stderr for details"))
                    });
                let _ = tx.send(outcome);
            })
            .map(|_| ())
            .unwrap_or_else(|e| {
                // Could not even start a thread. Report it through the same
                // channel so the caller's handling is uniform.
                let _ = tx_fallback(&label, e);
            });

        self.jobs.push(Job {
            id,
            label,
            started: std::time::Instant::now(),
            cancel,
            rx,
        });
        id
    }

    /// Collect every job that has finished since the last call.
    pub fn poll(&mut self) -> Vec<Finished> {
        let mut done = Vec::new();
        self.jobs.retain(|job| match job.rx.try_recv() {
            Ok(result) => {
                done.push(Finished {
                    id: job.id,
                    label: job.label.clone(),
                    duration: job.elapsed(),
                    result,
                });
                false
            }
            Err(TryRecvError::Disconnected) => {
                done.push(Finished {
                    id: job.id,
                    label: job.label.clone(),
                    duration: job.elapsed(),
                    result: Err("the worker stopped without reporting a result".into()),
                });
                false
            }
            Err(TryRecvError::Empty) => true,
        });
        done
    }

    pub fn is_busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter()
    }

    pub fn cancel(&self, id: JobId) {
        if let Some(job) = self.jobs.iter().find(|j| j.id == id) {
            job.cancel();
        }
    }

    pub fn cancel_all(&self) {
        self.jobs.iter().for_each(|j| j.cancel());
    }

    /// A one-line summary for the status bar.
    pub fn status(&self) -> String {
        match self.jobs.len() {
            0 => "Ready".into(),
            1 => {
                let j = &self.jobs[0];
                format!("{} — {:.0}s", j.label, j.elapsed().as_secs_f64())
            }
            n => format!("{n} jobs running"),
        }
    }
}

fn tx_fallback(label: &str, e: std::io::Error) -> std::io::Result<()> {
    eprintln!("geoversegis: could not start a worker thread for {label}: {e}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn drain(queue: &mut JobQueue) -> Vec<Finished> {
        for _ in 0..600 {
            let done = queue.poll();
            if !done.is_empty() {
                return done;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("job did not finish within three seconds");
    }

    #[test]
    fn runs_work_and_returns_its_output() {
        let mut q = JobQueue::default();
        let id = q.spawn("test", |_| Ok(JobOutput::message("done")));
        assert!(q.is_busy());
        let done = drain(&mut q);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].id, id);
        assert_eq!(done[0].result.as_ref().unwrap().message, "done");
        assert!(!q.is_busy());
    }

    #[test]
    fn propagates_errors() {
        let mut q = JobQueue::default();
        q.spawn("failing", |_| Err("gdalwarp exploded".into()));
        let done = drain(&mut q);
        assert_eq!(done[0].result.as_ref().unwrap_err(), "gdalwarp exploded");
    }

    #[test]
    fn a_panicking_worker_does_not_hang_the_queue() {
        // Without catch_unwind the channel would drop and the job would be
        // reported as a disconnect; either way it must not stay pending.
        let mut q = JobQueue::default();
        q.spawn("panicking", |_| panic!("boom"));
        let done = drain(&mut q);
        assert!(done[0].result.is_err());
        assert!(!q.is_busy());
    }

    #[test]
    fn jobs_run_concurrently_and_keep_their_identities() {
        let mut q = JobQueue::default();
        let a = q.spawn("a", |_| {
            std::thread::sleep(Duration::from_millis(30));
            Ok(JobOutput::message("a"))
        });
        let b = q.spawn("b", |_| Ok(JobOutput::message("b")));
        assert_eq!(q.len(), 2, "the queue must not serialise jobs");

        let mut seen = Vec::new();
        for _ in 0..600 {
            seen.extend(q.poll());
            if seen.len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().any(|f| f.id == a));
        assert!(seen.iter().any(|f| f.id == b));
    }

    #[test]
    fn cancellation_is_observed_by_the_worker() {
        let mut q = JobQueue::default();
        q.spawn("long", |ctx| {
            for _ in 0..1000 {
                ctx.check()?;
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(JobOutput::message("ran to completion"))
        });
        std::thread::sleep(Duration::from_millis(20));
        q.cancel_all();
        let done = drain(&mut q);
        assert_eq!(done[0].result.as_ref().unwrap_err(), "cancelled");
    }

    #[test]
    fn status_describes_the_queue() {
        let mut q = JobQueue::default();
        assert_eq!(q.status(), "Ready");
        q.spawn("Reprojecting", |_| {
            std::thread::sleep(Duration::from_millis(100));
            Ok(JobOutput::message(""))
        });
        assert!(q.status().contains("Reprojecting"));
        q.spawn("Buffering", |_| {
            std::thread::sleep(Duration::from_millis(100));
            Ok(JobOutput::message(""))
        });
        assert_eq!(q.status(), "2 jobs running");
        let _ = drain(&mut q);
    }

    #[test]
    fn job_output_builder_collects_outputs_and_warnings() {
        let out = JobOutput::message("ok")
            .with_output(PathBuf::from("/tmp/a.tif"), LayerSource::Raster)
            .with_warning("CRS was assumed");
        assert_eq!(out.outputs.len(), 1);
        assert_eq!(out.warnings.len(), 1);
    }
}
