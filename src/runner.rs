use crate::types::{RunConfig, SearchMode};
use chrono::Local;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

/// Shared by the asynchronous job control endpoint and its blocking runner.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn check(&self) -> io::Result<()> {
        if self.is_cancelled() {
            Err(cancelled_error())
        } else {
            Ok(())
        }
    }
}

fn cancelled_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Workflow stopped by user")
}

fn container_name() -> String {
    format!("radiant-fulcrum-gui-{}", uuid::Uuid::new_v4())
}

mod config_img {
    pub use crate::types::RunConfig;

    const DEFAULT_IMG: &'static str = "seerbio/radiant-fulcrum:latest";

    impl RunConfig {
        pub fn get_img(&self) -> String {
            self.img.to_owned().unwrap_or(DEFAULT_IMG.to_string())
        }
    }
}

/// Maps host directories to container mount points and provides path remapping
struct VolumeMapper {
    /// Maps host directory -> container mount point
    mounts: HashMap<PathBuf, PathBuf>,
    mount_counter: usize,
}

impl VolumeMapper {
    fn new() -> Self {
        Self {
            mounts: HashMap::new(),
            mount_counter: 0,
        }
    }

    fn canonicalize_path(host_path: &str) -> io::Result<PathBuf> {
        let path = Path::new(host_path);
        let abs_path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        Ok(abs_path.canonicalize().unwrap_or(abs_path))
    }

    fn get_or_create_mount(&mut self, host_dir: PathBuf) -> PathBuf {
        if let Some(existing) = self.mounts.get(&host_dir) {
            existing.clone()
        } else {
            let mount_point = PathBuf::from(format!("/data{}", self.mount_counter));
            self.mount_counter += 1;
            self.mounts.insert(host_dir, mount_point.clone());
            mount_point
        }
    }

    /// Registers a file path and returns the remapped container path
    fn remap_file(&mut self, host_path: &str) -> io::Result<String> {
        let abs_path = Self::canonicalize_path(host_path)?;

        let parent = abs_path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Path has no parent directory")
        })?;

        let mount_point = self.get_or_create_mount(parent.to_path_buf());

        let file_name = abs_path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Path has no file name"))?;

        Ok(mount_point.join(file_name).to_string_lossy().to_string())
    }

    /// Registers a directory path and returns the remapped container path
    fn remap_dir(&mut self, host_path: &str) -> io::Result<String> {
        let abs_path = Self::canonicalize_path(host_path)?;
        let mount_point = self.get_or_create_mount(abs_path);
        Ok(mount_point.to_string_lossy().to_string())
    }

    /// Returns the docker volume arguments (-v host:container for each mount)
    fn volume_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for (host_dir, container_dir) in &self.mounts {
            args.push("-v".to_string());
            args.push(format!(
                "{}:{}",
                host_dir.display(),
                container_dir.display()
            ));
        }
        args
    }
}

pub fn run_radiant_fulcrum<F>(
    config: RunConfig,
    cancellation: &CancellationToken,
    mut on_output: F,
) -> io::Result<i32>
where
    F: FnMut(&str),
{
    cancellation.check()?;
    let img = config.get_img();

    let dry_run = std::env::args().any(|arg| arg == "--dry-run");

    // Check that we can run docker
    match run_command(
        &mut |_| {},
        Command::new("which").arg("docker"),
        &mut None,
        cancellation,
        None,
    ) {
        Ok(0) => {}
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Unable to locate `docker` executable",
            ));
        }
    }

    if config.check_image_updates {
        if !dry_run {
            match pull_image(&img, cancellation, &mut on_output) {
                Ok(0) => {}
                Ok(i) => {
                    return Err(io::Error::new(
                        io::ErrorKind::Other,
                        format!("Unable to check for Docker image updates! Exit code {}", i),
                    ));
                }
                Err(e) => {
                    return Err(io::Error::new(
                        io::ErrorKind::Other,
                        format!("Unable to check for Docker image updates! {}", e),
                    ));
                }
            }
        } else {
            on_output("[dry-run] Skipping image update check.")
        }
    }

    // Check that the image can be run, and get the Radiant version
    cancellation.check()?;
    let version_container = container_name();
    let mut version_check = Command::new("docker");
    version_check.args(vec![
        "run".to_string(),
        "--rm".to_string(),
        "--name".to_string(),
        version_container.clone(),
        img.to_owned(),
        "bash".to_string(),
        "-c".to_string(),
        r"apt-cache policy radiantdia | grep -Po '(?<=Installed: )((?:\d+\.)*\d+)'".to_string(),
    ]);

    // Note: re-enable this once we're able to get a useful version number for Radiant.
    let mut ver: Option<String> = None;
    match run_command(
        &mut |s| ver = Some(s.to_string()),
        &mut version_check,
        &mut None,
        cancellation,
        Some(&version_container),
    ) {
        Ok(0) => {
            let msg = format!(
                "Found Radiant version {}",
                ver.map(|s| s.to_string()).unwrap_or("UNKNOWN".to_string())
            );
            on_output(msg.as_str());
        }
        Ok(i) => {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("Unable to run Radiant Docker image! Exit code {}", i),
            ));
        }
        Err(e) => {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("Unable to run Radiant Docker image! {}", e),
            ));
        }
    }

    let mut mapper = VolumeMapper::new();

    // Remap all file paths to container paths
    let library_container = mapper.remap_file(&config.library)?;
    let fasta_container = mapper.remap_file(&config.fasta)?;

    let config_container = if let Some(ref cfg) = config.config {
        if !cfg.is_empty() {
            Some(mapper.remap_file(cfg)?)
        } else {
            None
        }
    } else {
        None
    };

    let results_dir_container = if let Some(ref dir) = config.results_dir {
        if !dir.is_empty() {
            Some(mapper.remap_dir(dir)?)
        } else {
            None
        }
    } else {
        None
    };

    let mzml_files_container: Vec<String> = config
        .mzml_files
        .iter()
        .map(|f| mapper.remap_file(f))
        .collect::<io::Result<Vec<_>>>()?;

    // Build command arguments with remapped paths
    let mut args = vec![
        "radiant_fulcrum".to_string(),
        "-v".to_string(),
        "--library".to_string(),
        library_container,
        "--fasta".to_string(),
        fasta_container,
        "--fdr-thresh".to_string(),
        config.fdr_thresh,
        "--threads".to_string(),
        config.threads,
    ];

    if let Some(cfg) = config_container {
        args.push("--config".to_string());
        args.push(cfg);
    }

    match config.search_mode {
        SearchMode::Mbr => args.push("--mbr".to_string()),
        SearchMode::LibraryFree => args.push("--no-mbr".to_string()),
    }

    if let Some(dir) = results_dir_container {
        args.push("--results-dir".to_string());
        args.push(dir);
    }

    for file in mzml_files_container {
        args.push(file);
    }

    cancellation.check()?;
    let workflow_container = container_name();
    let mut cmd = Command::new("docker");
    cmd.arg("run")
        .arg("--rm")
        .arg("--name")
        .arg(&workflow_container);

    for vol_arg in mapper.volume_args() {
        cmd.arg(vol_arg);
    }

    for (host_dir, container_dir) in mapper.mounts {
        on_output(&format!(
            "Mounting folder {} -> {}",
            host_dir.display(),
            container_dir.display()
        ));
    }

    on_output(&format!("Running {args:?}"));

    cmd.arg(img).args(&args);
    if dry_run {
        let mut command_parts = vec![cmd.get_program().to_string_lossy().into_owned()];
        command_parts.extend(cmd.get_args().map(|arg| arg.to_string_lossy().into_owned()));

        on_output("[dry-run] Enabled via --dry-run");
        on_output(&format!("[dry-run] docker command: {command_parts:?}"));
        on_output("[dry-run] Skipping Docker execution");

        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            cancellation.check()?;
            thread::sleep(Duration::from_millis(50));
        }
        return Ok(0);
    }

    let timestamp = Local::now().format("%Y-%m-%d-%H%M%S").to_string();
    let log_filename = format!("radiant-fulcrum-{}.log", timestamp);

    // If no results directory is configured, the CLI will create one in the
    // current working dir; we can just write our log to "." to keep things simple.
    let log_dir = config
        .results_dir
        .as_ref()
        .filter(|dir| !dir.is_empty())
        .map(|s| s.as_str())
        .unwrap_or(".");

    let mut log_file = fs::create_dir_all(log_dir)
        .ok()
        .and_then(|_| File::create(Path::new(log_dir).join(&log_filename)).ok());

    run_command(
        &mut on_output,
        &mut cmd,
        &mut log_file,
        cancellation,
        Some(&workflow_container),
    )
}

fn pull_image<F>(
    img: &String,
    cancellation: &CancellationToken,
    mut on_output: F,
) -> Result<i32, io::Error>
where
    F: FnMut(&str),
{
    on_output(format!("Checking for updates of Docker image tag {}", img).as_str());

    // Check that the image can be run, and get the Radiant version
    let mut update_check = Command::new("docker");
    update_check.args(vec!["pull".to_string(), img.to_owned()]);

    run_command(
        &mut on_output,
        &mut update_check,
        &mut None,
        cancellation,
        None,
    )
}

/// Keep cleanup attached to process ownership, including early errors and
/// callback panics. Killing `docker run` alone leaves its container running.
struct RunningCommand {
    child: Child,
    container: Option<String>,
    docker_program: PathBuf,
    finished: bool,
}

impl RunningCommand {
    fn confirm_container_stopped(&mut self, on_output: &mut impl FnMut(&str)) {
        if let Some(name) = &self.container {
            stop_container(&self.docker_program, name, on_output);
        }
        self.container = None;
    }

    fn stop(&mut self, on_output: &mut impl FnMut(&str)) -> io::Result<()> {
        let _ = self.child.kill();
        let waited = self.child.wait();
        self.confirm_container_stopped(on_output);
        self.finished = true;
        waited.map(|_| ())
    }
}

impl Drop for RunningCommand {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.stop(&mut |_| {});
        }
    }
}

/// Removal is confirmed before the job can unlock the GUI. A temporarily
/// unreachable Docker daemon must not make a still-running workflow look stopped.
fn stop_container(docker_program: &Path, name: &str, on_output: &mut impl FnMut(&str)) {
    let mut reported_failure = false;
    loop {
        let result = Command::new(docker_program)
            .args(["rm", "--force", name])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|mut cleanup| {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    match cleanup.try_wait() {
                        Ok(Some(_)) => return cleanup.wait_with_output(),
                        Ok(None) => {}
                        Err(error) => {
                            let _ = cleanup.kill();
                            let _ = cleanup.wait();
                            return Err(error);
                        }
                    }
                    if Instant::now() >= deadline {
                        let _ = cleanup.kill();
                        let _ = cleanup.wait();
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Docker cleanup timed out",
                        ));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            });
        if let Ok(output) = result {
            if output.status.success()
                || String::from_utf8_lossy(&output.stderr)
                    .to_lowercase()
                    .contains("no such container")
            {
                return;
            }
        }
        if !reported_failure {
            on_output("Waiting for Docker to confirm the workflow container has stopped...");
            reported_failure = true;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn run_command<F>(
    on_output: &mut F,
    cmd: &mut Command,
    log_file: &mut Option<File>,
    cancellation: &CancellationToken,
    container: Option<&str>,
) -> Result<i32, io::Error>
where
    F: FnMut(&str),
{
    cancellation.check()?;
    let docker_program = PathBuf::from(cmd.get_program());
    let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut process = RunningCommand {
        child,
        container: container.map(str::to_owned),
        docker_program,
        finished: false,
    };
    let stdout = process.child.stdout.take();
    let stderr = process.child.stderr.take();

    // Read stdout/stderr concurrently while the owner continues to poll Stop,
    // even when the program has produced no newline or output at all.
    let (tx, rx) = mpsc::channel::<String>();
    let tx_stdout = tx.clone();
    let stdout_handle = stdout.map(|stdout| {
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx_stdout.send(line);
            }
        })
    });
    let stderr_handle = stderr.map(|stderr| {
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = tx.send(format!("[stderr] {}", line));
            }
        })
    });
    let mut disconnected = false;
    let mut exit_status = None;
    loop {
        if cancellation.is_cancelled() {
            // Stop the container before joining readers: a detached process may
            // keep the output pipes open after the Docker CLI has been killed.
            process.stop(on_output)?;
            if let Some(handle) = stdout_handle {
                let _ = handle.join();
            }
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            return Err(cancelled_error());
        }
        if !disconnected {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => {
                    on_output(&line);
                    if let Some(ref mut file) = log_file {
                        let _ = writeln!(file, "{}", line);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
            }
        } else {
            thread::sleep(Duration::from_millis(50));
        }
        if exit_status.is_none() {
            exit_status = process.child.try_wait()?;
        }
        // The daemon's workload may still own stdout/stderr after its attached
        // client exits. Clean it up before waiting for those pipes to close.
        if exit_status.is_some() {
            process.confirm_container_stopped(on_output);
        }
        if disconnected && exit_status.is_some() {
            break;
        }
    }
    if let Some(handle) = stdout_handle {
        let _ = handle.join();
    }
    if let Some(handle) = stderr_handle {
        let _ = handle.join();
    }
    // Docker's attached client can exit even while the daemon's container
    // survives. Confirm removal on every named completion path, including a
    // normal/nonzero exit and a Stop arriving after the final polling check.
    process.confirm_container_stopped(on_output);
    process.finished = true;
    cancellation.check()?;
    Ok(exit_status.unwrap().code().unwrap_or(-1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates Docker's attached CLI exiting while an independent workload
    /// continues running and keeps the output pipes open. Cleanup must stop the
    /// workload, rather than treating the CLI exit as proof of completion.
    #[cfg(unix)]
    struct MockDocker {
        directory: PathBuf,
        executable: PathBuf,
    }

    #[cfg(unix)]
    impl MockDocker {
        fn new(gate_cleanup: bool) -> Self {
            let directory = std::env::temp_dir().join(container_name());
            fs::create_dir_all(&directory).unwrap();
            let executable = directory.join("docker");
            // Never write an executable while other test threads fork. A child
            // can inherit its writable descriptor until exec and make a
            // simultaneous spawn fail with ETXTBSY on Linux. The checked-in
            // fixture is immutable and $0 still identifies this test's state.
            std::os::unix::fs::symlink(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock-docker.sh"),
                &executable,
            )
            .unwrap();
            if gate_cleanup {
                fs::write(directory.join("gate"), "").unwrap();
            }
            Self {
                directory,
                executable,
            }
        }
    }

    #[cfg(unix)]
    struct MockRun {
        directory: PathBuf,
        cancellation: CancellationToken,
        result: mpsc::Receiver<io::Result<i32>>,
        worker: Option<thread::JoinHandle<()>>,
    }

    #[cfg(unix)]
    impl MockRun {
        fn start(docker: &MockDocker, exit_code: &str) -> Self {
            let directory = docker.directory.clone();
            let executable = docker.executable.clone();
            let cancellation = CancellationToken::default();
            let token = cancellation.clone();
            let exit_code = exit_code.to_owned();
            let (sender, result) = mpsc::channel();
            let worker = thread::spawn(move || {
                let result = run_command(
                    &mut |_| {},
                    Command::new(executable).args(["run", &exit_code]),
                    &mut None,
                    &token,
                    Some("independent-workload"),
                );
                let _ = sender.send(result);
            });
            Self {
                directory,
                cancellation,
                result,
                worker: Some(worker),
            }
        }

        fn wait_for(&self, event: &str) {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !self.directory.join(event).exists() {
                match self.result.try_recv() {
                    Ok(result) => panic!("runner returned before {event}: {result:?}"),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        panic!("runner panicked before {event}")
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                assert!(Instant::now() < deadline, "timed out waiting for {event}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn release(&self, event: &str) {
            fs::write(self.directory.join(event), "").unwrap();
        }

        fn finish(mut self) -> io::Result<i32> {
            let result = self
                .result
                .recv_timeout(Duration::from_secs(30))
                .expect("runner did not finish after container cleanup");
            self.worker.take().unwrap().join().unwrap();
            result
        }
    }

    #[cfg(unix)]
    impl Drop for MockRun {
        fn drop(&mut self) {
            // Release all gates before cancelling, so failed assertions cannot
            // strand a worker or an in-progress cleanup subprocess.
            let _ = fs::write(self.directory.join("allow-client-exit"), "");
            let _ = fs::write(self.directory.join("allow-cleanup"), "");
            self.cancellation.cancel();
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    #[cfg(unix)]
    impl Drop for MockDocker {
        fn drop(&mut self) {
            // A failed assertion must not leave the independent test workload
            // behind, even when testing a regression in the production cleanup.
            if !self.directory.join("stopped").exists() {
                if let Ok(pid) = fs::read_to_string(self.directory.join("pid")) {
                    let _ = Command::new("kill").args(["-TERM", pid.trim()]).status();
                }
            }
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn cancellation_before_spawn_never_starts_the_command() {
        let cancellation = CancellationToken::default();
        cancellation.cancel();
        let error = run_command(
            &mut |_| {},
            &mut Command::new("this-command-must-not-be-spawned"),
            &mut None,
            &cancellation,
            None,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_stops_a_silent_process_without_waiting_for_output() {
        let cancellation = CancellationToken::default();
        let stop = cancellation.clone();
        let started = Instant::now();
        let requester = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            stop.cancel();
        });
        let result = run_command(
            &mut |_| {},
            Command::new("/bin/sleep").arg("30"),
            &mut None,
            &cancellation,
            None,
        );
        requester.join().unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn failed_docker_client_does_not_leave_its_independent_container_running() {
        let docker = MockDocker::new(false);
        let run = MockRun::start(&docker, "17");
        run.wait_for("client-ready");
        assert!(!docker.directory.join("stopped").exists());
        run.release("allow-client-exit");
        run.wait_for("cleanup-started");
        assert_eq!(run.finish().unwrap(), 17);
        assert!(
            docker.directory.join("stopped").exists(),
            "CLI failure must not be reported until its workload has stopped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stop_after_docker_client_exit_waits_for_container_cleanup() {
        let docker = MockDocker::new(true);
        let run = MockRun::start(&docker, "0");
        run.wait_for("client-ready");
        run.release("allow-client-exit");
        run.wait_for("cleanup-started");
        assert!(!docker.directory.join("stopped").exists());
        run.cancellation.cancel();
        run.release("allow-cleanup");
        assert_eq!(run.finish().unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(
            docker.directory.join("stopped").exists(),
            "late Stop must wait for actual container termination"
        );
    }

    #[test]
    #[ignore = "requires a running Docker daemon and a locally cached ubuntu:latest image"]
    fn real_docker_cancellation_stops_and_removes_the_container() {
        let image = Command::new("docker")
            .args(["image", "inspect", "ubuntu:latest"])
            .output()
            .expect("Docker must be installed");
        assert!(
            image.status.success(),
            "preload ubuntu:latest before running this test"
        );
        let cancellation = CancellationToken::default();
        let stop = cancellation.clone();
        let name = container_name();
        let mut saw_started = false;
        let result = run_command(
            &mut |line| {
                if line == "cancellation-ready" {
                    // Output from inside the container confirms it is running.
                    saw_started = true;
                    stop.cancel();
                }
            },
            Command::new("docker").args([
                "run",
                "--pull=never",
                "--rm",
                "--name",
                &name,
                "ubuntu:latest",
                "sh",
                "-c",
                "echo cancellation-ready; sleep 300",
            ]),
            &mut None,
            &cancellation,
            Some(&name),
        );
        assert!(saw_started, "the container must actually start before Stop");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        let inspect = Command::new("docker")
            .args(["inspect", &name])
            .output()
            .unwrap();
        assert!(
            !inspect.status.success(),
            "the stopped container must be removed"
        );
        assert!(
            String::from_utf8_lossy(&inspect.stderr)
                .to_lowercase()
                .contains("no such"),
            "unexpected Docker inspect failure: stdout={}, stderr={}",
            String::from_utf8_lossy(&inspect.stdout),
            String::from_utf8_lossy(&inspect.stderr)
        );
    }
}
