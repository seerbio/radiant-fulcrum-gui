use crate::queue::QueueStep;
use crate::types::RunConfig;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunResult {
    pub job_id: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StepProgress {
    pub id: String,
    pub status: StepStatus,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JobStatus {
    pub running: bool,
    pub output: String,
    pub exit_code: Option<i32>,
    pub steps: Vec<StepProgress>,
}

#[cfg(not(feature = "web"))]
mod shared_impl {
    use super::*;
    use once_cell::sync::Lazy;
    use std::collections::HashMap;
    use std::io;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    type JobState = Arc<Mutex<JobStatus>>;
    static JOBS: Lazy<Mutex<HashMap<String, JobState>>> = Lazy::new(|| Mutex::new(HashMap::new()));

    pub async fn start_radiant_fulcrum_impl<F>(
        config: RunConfig,
        spawn_fn: F,
    ) -> Result<RunResult, String>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) + Send + 'static,
    {
        start_workflow_queue_impl(vec![QueueStep::new(config)], spawn_fn).await
    }

    pub async fn start_workflow_queue_impl<F>(
        steps: Vec<QueueStep>,
        spawn_fn: F,
    ) -> Result<RunResult, String>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) + Send + 'static,
    {
        start_workflow_queue_with_runner(steps, spawn_fn, |config, on_output| {
            crate::runner::run_radiant_fulcrum(config, on_output)
        })
        .await
    }

    /// Keep ownership of the complete snapshot in the backend task. Polling or
    /// navigating away from the form does not control whether later steps run.
    async fn start_workflow_queue_with_runner<F, R>(
        steps: Vec<QueueStep>,
        spawn_fn: F,
        runner: R,
    ) -> Result<RunResult, String>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) + Send + 'static,
        R: FnMut(RunConfig, &mut dyn FnMut(&str)) -> io::Result<i32> + Send + 'static,
    {
        crate::queue::validate_queue(&steps)?;
        let job_id = uuid::Uuid::new_v4().to_string();
        let state = Arc::new(Mutex::new(JobStatus {
            running: true,
            output: String::new(),
            exit_code: None,
            steps: steps
                .iter()
                .map(|step| StepProgress {
                    id: step.id.clone(),
                    status: StepStatus::Pending,
                    exit_code: None,
                })
                .collect(),
        }));
        JOBS.lock().await.insert(job_id.clone(), state.clone());
        spawn_fn(Box::new(move || execute_queue(steps, state, runner)));
        Ok(RunResult { job_id })
    }

    fn append_line(output: &mut String, line: &str) {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(line);
    }

    fn with_status<T>(state: &JobState, update: impl FnOnce(&mut JobStatus) -> T) -> T {
        futures_lite::future::block_on(async {
            let mut status = state.lock().await;
            update(&mut status)
        })
    }

    fn execute_queue<R>(steps: Vec<QueueStep>, state: JobState, mut runner: R)
    where
        R: FnMut(RunConfig, &mut dyn FnMut(&str)) -> io::Result<i32>,
    {
        let total = steps.len();
        for (index, step) in steps.into_iter().enumerate() {
            with_status(&state, |status| {
                status.steps[index].status = StepStatus::Running;
                append_line(
                    &mut status.output,
                    &format!("--- Step {}/{} [{}] ---", index + 1, total, step.id),
                );
            });
            // A runner panic must not strand the queue as running.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runner(step.config, &mut |line| {
                    with_status(&state, |status| append_line(&mut status.output, line));
                })
            }))
            .unwrap_or_else(|payload| {
                let message = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("unknown runner failure");
                Err(io::Error::other(format!("Runner panicked: {message}")))
            });
            let code = result.as_ref().copied().unwrap_or(-1);
            with_status(&state, |status| {
                status.steps[index].status = if code == 0 {
                    StepStatus::Completed
                } else {
                    StepStatus::Failed
                };
                status.steps[index].exit_code = Some(code);
                let message = match result {
                    Ok(code) => format!(
                        "--- Step {}/{} exited with code {} ---",
                        index + 1,
                        total,
                        code
                    ),
                    Err(error) => format!(
                        "--- Step {}/{} failed to run: {} ---",
                        index + 1,
                        total,
                        error
                    ),
                };
                append_line(&mut status.output, &message);
                if code != 0 {
                    for remaining in status.steps.iter_mut().skip(index + 1) {
                        remaining.status = StepStatus::Skipped;
                    }
                    if index + 1 < total {
                        append_line(
                            &mut status.output,
                            "--- Remaining steps skipped because a step failed. ---",
                        );
                    }
                }
                if code != 0 || index + 1 == total {
                    status.exit_code = Some(code);
                    status.running = false;
                    append_line(
                        &mut status.output,
                        &format!("--- Queue finished with exit code {} ---", code),
                    );
                }
            });
            if code != 0 {
                break;
            }
        }
    }

    pub async fn get_job_status_impl(job_id: String) -> Result<JobStatus, String> {
        let state = JOBS
            .lock()
            .await
            .get(&job_id)
            .cloned()
            .ok_or_else(|| "Job not found".to_string())?;
        let status = state.lock().await.clone();
        Ok(status)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::types::valid_test_config;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex as StdMutex;

        fn steps() -> Vec<QueueStep> {
            ["first", "second", "third"]
                .iter()
                .map(|name| QueueStep::new(valid_test_config(name)))
                .collect()
        }

        #[test]
        fn runs_every_step_in_order_without_overlap_and_collects_output() {
            futures_lite::future::block_on(async {
                let calls = Arc::new(StdMutex::new(Vec::new()));
                let active = Arc::new(AtomicUsize::new(0));
                let captured_calls = calls.clone();
                let captured_active = active.clone();
                let submitted = steps();
                let ids: Vec<_> = submitted.iter().map(|step| step.id.clone()).collect();
                let result = start_workflow_queue_with_runner(
                    submitted,
                    |task| task(),
                    move |config, on_output| {
                        assert_eq!(captured_active.fetch_add(1, Ordering::SeqCst), 0);
                        captured_calls.lock().unwrap().push(config.library.clone());
                        on_output(&format!("output from {}", config.library));
                        assert_eq!(captured_active.fetch_sub(1, Ordering::SeqCst), 1);
                        Ok(0)
                    },
                )
                .await
                .unwrap();
                let status = get_job_status_impl(result.job_id).await.unwrap();
                assert_eq!(
                    *calls.lock().unwrap(),
                    vec!["first.tsv", "second.tsv", "third.tsv"]
                );
                assert!(!status.running);
                assert_eq!(status.exit_code, Some(0));
                assert_eq!(
                    status.steps,
                    ids.into_iter()
                        .map(|id| StepProgress {
                            id,
                            status: StepStatus::Completed,
                            exit_code: Some(0),
                        })
                        .collect::<Vec<_>>()
                );
                assert!(status.output.contains("Step 1/3"));
                assert!(status.output.contains("Step 3/3 exited with code 0"));
                assert!(status.output.contains("output from second.tsv"));
                assert!(status
                    .output
                    .ends_with("Queue finished with exit code 0 ---"));
            });
        }

        #[test]
        fn nonzero_exit_stops_execution_and_marks_remaining_steps_skipped() {
            futures_lite::future::block_on(async {
                let calls = Arc::new(AtomicUsize::new(0));
                let captured = calls.clone();
                let result = start_workflow_queue_with_runner(
                    steps(),
                    |task| task(),
                    move |_, _| {
                        let call = captured.fetch_add(1, Ordering::SeqCst);
                        Ok(if call == 0 { 0 } else { 17 })
                    },
                )
                .await
                .unwrap();
                let status = get_job_status_impl(result.job_id).await.unwrap();
                assert_eq!(calls.load(Ordering::SeqCst), 2);
                assert_eq!(
                    status
                        .steps
                        .iter()
                        .map(|step| step.status)
                        .collect::<Vec<_>>(),
                    vec![
                        StepStatus::Completed,
                        StepStatus::Failed,
                        StepStatus::Skipped
                    ]
                );
                assert_eq!(status.steps[1].exit_code, Some(17));
                assert_eq!(status.steps[2].exit_code, None);
                assert_eq!(status.exit_code, Some(17));
                assert!(!status.running);
                assert!(status.output.contains("Remaining steps skipped"));
            });
        }

        #[test]
        fn startup_error_records_failure_and_never_runs_later_steps() {
            futures_lite::future::block_on(async {
                let calls = Arc::new(AtomicUsize::new(0));
                let captured = calls.clone();
                let result = start_workflow_queue_with_runner(
                    steps(),
                    |task| task(),
                    move |_, _| {
                        captured.fetch_add(1, Ordering::SeqCst);
                        Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "docker unavailable",
                        ))
                    },
                )
                .await
                .unwrap();
                let status = get_job_status_impl(result.job_id).await.unwrap();
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                assert_eq!(status.steps[0].status, StepStatus::Failed);
                assert_eq!(status.steps[1].status, StepStatus::Skipped);
                assert_eq!(status.exit_code, Some(-1));
                assert!(!status.running);
                assert!(status.output.contains("docker unavailable"));
            });
        }

        #[test]
        fn runner_panic_finishes_the_queue_as_failed() {
            futures_lite::future::block_on(async {
                let result = start_workflow_queue_with_runner(
                    steps(),
                    |task| task(),
                    |_, _| panic!("unexpected runner failure"),
                )
                .await
                .unwrap();
                let status = get_job_status_impl(result.job_id).await.unwrap();
                assert!(!status.running);
                assert_eq!(status.exit_code, Some(-1));
                assert_eq!(status.steps[0].status, StepStatus::Failed);
                assert_eq!(status.steps[1].status, StepStatus::Skipped);
                assert!(status
                    .output
                    .contains("Runner panicked: unexpected runner failure"));
            });
        }

        #[test]
        fn backend_owns_a_snapshot_before_the_detached_task_starts() {
            futures_lite::future::block_on(async {
                let pending_task = Arc::new(StdMutex::new(None));
                let captured_task = pending_task.clone();
                let calls = Arc::new(StdMutex::new(Vec::new()));
                let captured_calls = calls.clone();
                let mut submitted = steps();
                let result = start_workflow_queue_with_runner(
                    submitted.clone(),
                    move |task| *captured_task.lock().unwrap() = Some(task),
                    move |config, _| {
                        captured_calls.lock().unwrap().push(config.library);
                        Ok(0)
                    },
                )
                .await
                .unwrap();
                let initial = get_job_status_impl(result.job_id.clone()).await.unwrap();
                assert!(initial.running);
                assert_eq!(initial.exit_code, None);
                assert!(initial
                    .steps
                    .iter()
                    .all(|step| step.status == StepStatus::Pending));
                submitted[0].config.library = "edited.tsv".to_string();
                submitted.reverse();
                submitted.clear();
                let task = pending_task.lock().unwrap().take().unwrap();
                task();
                let finished = get_job_status_impl(result.job_id).await.unwrap();
                assert!(!finished.running);
                assert_eq!(
                    *calls.lock().unwrap(),
                    vec!["first.tsv", "second.tsv", "third.tsv"]
                );
            });
        }

        #[test]
        fn polling_reports_the_active_step_and_output_before_completion() {
            futures_lite::future::block_on(async {
                let pending_task = Arc::new(StdMutex::new(None));
                let captured_task = pending_task.clone();
                let (started_tx, started_rx) = std::sync::mpsc::channel();
                let (finish_tx, finish_rx) = std::sync::mpsc::channel();
                let mut first = true;
                let result = start_workflow_queue_with_runner(
                    steps(),
                    move |task| *captured_task.lock().unwrap() = Some(task),
                    move |_, on_output| {
                        if first {
                            first = false;
                            on_output("still processing");
                            started_tx.send(()).unwrap();
                            finish_rx.recv().unwrap();
                        }
                        Ok(0)
                    },
                )
                .await
                .unwrap();
                let task = pending_task.lock().unwrap().take().unwrap();
                let worker = std::thread::spawn(task);
                started_rx.recv().unwrap();
                let status = get_job_status_impl(result.job_id.clone()).await.unwrap();
                assert!(status.running);
                assert_eq!(status.exit_code, None);
                assert_eq!(status.steps[0].status, StepStatus::Running);
                assert_eq!(status.steps[1].status, StepStatus::Pending);
                assert!(status.output.ends_with("still processing"));
                finish_tx.send(()).unwrap();
                worker.join().unwrap();
                let final_status = get_job_status_impl(result.job_id).await.unwrap();
                assert!(!final_status.running);
                assert_eq!(final_status.exit_code, Some(0));
                assert!(final_status
                    .steps
                    .iter()
                    .all(|step| step.status == StepStatus::Completed));
            });
        }

        #[test]
        fn invalid_queue_is_rejected_without_spawning_a_task() {
            futures_lite::future::block_on(async {
                let result = start_workflow_queue_with_runner(
                    Vec::new(),
                    |_| panic!("invalid queue must not spawn"),
                    |_, _| Ok(0),
                )
                .await;
                assert!(result.is_err());
                let mut invalid = steps();
                invalid[2].config.threads = "-1".to_string();
                let result = start_workflow_queue_with_runner(
                    invalid,
                    |_| panic!("all steps must be validated before spawning"),
                    |_, _| Ok(0),
                )
                .await;
                assert!(result.unwrap_err().contains("Step 3"));
            });
        }

        #[test]
        fn unknown_jobs_return_an_error() {
            let result = futures_lite::future::block_on(get_job_status_impl("missing".to_string()));
            assert_eq!(result.unwrap_err(), "Job not found");
        }
    }
}

#[cfg(not(feature = "web"))]
fn spawn_blocking_task(task: Box<dyn FnOnce() + Send>) {
    tokio::task::spawn_blocking(task);
}

// ============================================================================
// Fullstack (Server + Web) Implementation - uses #[server] macros
// ============================================================================

#[cfg(any(feature = "web", feature = "server"))]
mod server_fns {
    use serde::{Deserialize, Serialize};

    #[cfg(feature = "server")]
    use std::path::PathBuf;

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
    pub struct FileEntry {
        pub name: String,
        pub path: String,
        pub is_dir: bool,
    }

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
    pub struct DirectoryListing {
        pub current_path: String,
        pub parent_path: Option<String>,
        pub entries: Vec<FileEntry>,
    }

    #[cfg(feature = "server")]
    pub fn list_directory_impl(path: Option<String>) -> Result<DirectoryListing, String> {
        let path = path.unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/"))
                .to_string_lossy()
                .to_string()
        });

        let path_buf = PathBuf::from(&path);
        let canonical = path_buf.canonicalize().map_err(|e| e.to_string())?;
        let parent_path = canonical.parent().map(|p| p.to_string_lossy().to_string());

        let mut entries = Vec::new();
        let read_dir = std::fs::read_dir(&canonical).map_err(|e| e.to_string())?;

        for entry in read_dir {
            let entry = entry.map_err(|e| e.to_string())?;
            let metadata = entry.metadata().map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();

            if name.starts_with('.') {
                continue;
            }

            entries.push(FileEntry {
                name,
                path: entry.path().to_string_lossy().to_string(),
                is_dir: metadata.is_dir(),
            });
        }

        entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });

        Ok(DirectoryListing {
            current_path: canonical.to_string_lossy().to_string(),
            parent_path,
            entries,
        })
    }
}

#[cfg(any(feature = "web", feature = "server"))]
pub use server_fns::*;

#[cfg(any(feature = "server", feature = "web"))]
mod fullstack_impl {
    use super::*;
    use dioxus::prelude::*;

    #[server]
    pub async fn list_directory(path: Option<String>) -> Result<DirectoryListing, ServerFnError> {
        crate::server_fns::list_directory_impl(path).map_err(ServerFnError::new)
    }

    #[server]
    pub async fn start_radiant_fulcrum(config: RunConfig) -> Result<RunResult, ServerFnError> {
        shared_impl::start_radiant_fulcrum_impl(config, super::spawn_blocking_task)
            .await
            .map_err(ServerFnError::new)
    }

    #[server]
    pub async fn start_workflow_queue(steps: Vec<QueueStep>) -> Result<RunResult, ServerFnError> {
        shared_impl::start_workflow_queue_impl(steps, super::spawn_blocking_task)
            .await
            .map_err(ServerFnError::new)
    }

    #[server]
    pub async fn get_job_status(job_id: String) -> Result<JobStatus, ServerFnError> {
        shared_impl::get_job_status_impl(job_id)
            .await
            .map_err(ServerFnError::new)
    }
}

#[cfg(any(feature = "server", feature = "web"))]
pub use fullstack_impl::*;

// ============================================================================
// Desktop Implementation - runs locally without server functions
// ============================================================================
// #[cfg(all(feature = "desktop", not(feature = "server"), not(feature = "web")))]
// pub async fn list_directory(path: Option<String>) -> Result<DirectoryListing, String> {
//     shared_impl::list_directory_impl(path)
// }

#[cfg(all(feature = "desktop", not(feature = "server"), not(feature = "web")))]
pub async fn start_radiant_fulcrum(config: RunConfig) -> Result<RunResult, String> {
    shared_impl::start_radiant_fulcrum_impl(config, spawn_blocking_task).await
}

#[cfg(all(feature = "desktop", not(feature = "server"), not(feature = "web")))]
pub async fn start_workflow_queue(steps: Vec<QueueStep>) -> Result<RunResult, String> {
    shared_impl::start_workflow_queue_impl(steps, spawn_blocking_task).await
}

#[cfg(all(feature = "desktop", not(feature = "server"), not(feature = "web")))]
pub async fn get_job_status(job_id: String) -> Result<JobStatus, String> {
    shared_impl::get_job_status_impl(job_id).await
}
