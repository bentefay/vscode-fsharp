//! Explicit-artifact validation on bounded native threads. No tool execution.
//! A completed job is not a published model: every certificate is replayed with
//! the same retained descriptors, and the JSON itself is checked again.
use super::Model;
use crate::{cancellation::CancellationToken, validation::Generation};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(30);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Permit {
    fn acquire() -> Result<Self> {
        ACTIVE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 4).then_some(n + 1)
            })
            .map_err(|_| anyhow::anyhow!("Native context validation job limit reached"))?;
        Ok(Self)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub background_micros: u64,
    pub publication_micros: u64,
    pub background: crate::validation::Metrics,
    pub publication: crate::validation::Metrics,
    pub retained_digests: usize,
}

pub struct ValidationJob {
    token: CancellationToken,
    receiver: mpsc::Receiver<Result<ValidatedModel>>,
    started: Instant,
    consumed: bool,
}
pub struct ValidatedModel {
    root: String,
    path: String,
    fingerprint: String,
    value: Value,
    generation: Generation,
    metrics: Metrics,
}
impl ValidationJob {
    pub fn start(root: String, path: String) -> Result<Self> {
        Self::start_with_timeout(root, path, DEADLINE)
    }
    fn start_with_timeout(root: String, path: String, timeout: Duration) -> Result<Self> {
        ensure!(
            Path::new(&root).is_absolute() && Path::new(&path).is_absolute(),
            "Context validation requires absolute root and model paths"
        );
        ensure!(
            timeout <= DEADLINE,
            "Context validation deadline exceeds its bound"
        );
        let permit = Permit::acquire()?;
        let token = CancellationToken::new();
        let worker_token = token.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let (done, deadline) = mpsc::sync_channel::<()>(1);
        let deadline_token = token.clone();
        let started = Instant::now();
        std::thread::Builder::new()
            .name("context-deadline".into())
            .spawn(move || {
                if matches!(
                    deadline.recv_timeout(timeout),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    deadline_token.cancel();
                }
            })?;
        std::thread::Builder::new()
            .name("context-validation".into())
            .spawn(move || {
                let _permit = permit;
                let _scope = worker_token.enter();
                let result = (|| {
                    ensure!(
                        started.elapsed() < timeout,
                        "Context validation deadline exceeded"
                    );
                    worker_token.check()?;
                    let mut options = OpenOptions::new();
                    options.read(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
                    }
                    let mut file = options.open(&path).context("Open evaluated context")?;
                    let metadata = file.metadata()?;
                    ensure!(
                        metadata.is_file() && metadata.len() <= MAX_MODEL_BYTES,
                        "Evaluated context is not a regular file within 64 MiB"
                    );
                    let mut bytes = Vec::with_capacity(metadata.len() as usize);
                    let mut buffer = [0u8; 65536];
                    loop {
                        worker_token.check()?;
                        let count = file.read(&mut buffer)?;
                        if count == 0 {
                            break;
                        }
                        ensure!(
                            bytes.len() + count <= MAX_MODEL_BYTES as usize,
                            "Evaluated context grew beyond 64 MiB"
                        );
                        bytes.extend_from_slice(&buffer[..count]);
                    }
                    let fingerprint = format!("{:x}", Sha256::digest(&bytes));
                    let value: Value = serde_json::from_slice(&bytes)?;
                    drop(bytes);
                    let mut generation = Generation::default();
                    generation.verify_file(Path::new(&path), &fingerprint, false)?;
                    let result = Model::from_evaluated_with(&root, &value, &mut generation);
                    generation.finish(result)?;
                    generation.verify_file(Path::new(&path), &fingerprint, false)?;
                    worker_token.check()?;
                    ensure!(
                        started.elapsed() < timeout,
                        "Context validation deadline exceeded"
                    );
                    let metrics = Metrics {
                        background_micros: started.elapsed().as_micros() as u64,
                        background: generation.metrics(),
                        retained_digests: generation.retained_digests(),
                        ..Default::default()
                    };
                    Ok(ValidatedModel {
                        root,
                        path,
                        fingerprint,
                        value,
                        generation,
                        metrics,
                    })
                })();
                let _ = done.send(());
                let _ = sender.send(result);
            })?;
        Ok(Self {
            token,
            receiver,
            started,
            consumed: false,
        })
    }
    pub fn cancel(&self) {
        self.token.cancel();
    }
    pub fn elapsed_micros(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }
    pub fn poll(&mut self) -> Result<Option<ValidatedModel>> {
        ensure!(!self.consumed, "Context validation result already consumed");
        self.token.check()?;
        match self.receiver.try_recv() {
            Ok(result) => {
                self.consumed = true;
                result.map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                anyhow::bail!("Context validation worker stopped without a result")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        path::PathBuf,
        sync::Mutex,
        time::{SystemTime, UNIX_EPOCH},
    };
    static JOB_TEST: Mutex<()> = Mutex::new(());
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "context-job-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn model(&self) -> PathBuf {
            let input = self.0.join("input");
            fs::write(&input, b"original").unwrap();
            let model = self.0.join("projects.json");
            fs::write(&model,serde_json::to_vec(&json!({"completeness":"exact","projects":[],"inputs":[input],
                "inputHashes":[{"path":input,"sha256":format!("{:x}",Sha256::digest(b"original"))}]})).unwrap()).unwrap();
            model
        }
        fn start(&self, path: &Path) -> ValidationJob {
            ValidationJob::start(
                self.0.to_string_lossy().into(),
                path.to_string_lossy().into(),
            )
            .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn finish(job: &mut ValidationJob) -> Result<ValidatedModel> {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = job.poll()? {
                return Ok(result);
            }
            ensure!(Instant::now() < until, "Test validation job did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn job_publication_rechecks_model_and_dependency_changes() {
        let _lock = JOB_TEST.lock().unwrap();
        let fixture = Fixture::new();
        for target in ["projects.json", "input"] {
            let path = fixture.model();
            let mut job = fixture.start(&path);
            let completed = finish(&mut job).unwrap();
            let changed = fixture.0.join(target);
            fs::write(&changed, b"mutated after background validation").unwrap();
            assert!(completed.revalidate().is_err());
        }
        for target in ["projects.json", "input"] {
            let path = fixture.model();
            let mut job = fixture.start(&path);
            // Neither a racing worker result nor its publication replay may
            // adopt the original expectation after an input changed.
            fs::write(fixture.0.join(target), b"mutated while pending").unwrap();
            if let Ok(completed) = finish(&mut job) {
                assert!(completed.revalidate().is_err());
            }
        }
        let path = fixture.model();
        let (model, metrics) = finish(&mut fixture.start(&path))
            .unwrap()
            .revalidate()
            .unwrap();
        assert!(model.exact);
        assert!(metrics.background.bytes_hashed > 0);
        assert_eq!(metrics.publication.bytes_hashed, 0);
        assert!(metrics.retained_digests <= 128);
    }
    #[test]
    fn job_cancellation_deadline_and_input_bounds_never_publish() {
        let _lock = JOB_TEST.lock().unwrap();
        let fixture = Fixture::new();
        let path = fixture.model();
        let mut job = fixture.start(&path);
        job.cancel();
        assert!(finish(&mut job).is_err());
        drop(job);
        let mut job = ValidationJob::start_with_timeout(
            fixture.0.to_string_lossy().into(),
            path.to_string_lossy().into(),
            Duration::from_nanos(1),
        )
        .unwrap();
        assert!(finish(&mut job).is_err());
        drop(job);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_MODEL_BYTES + 1)
            .unwrap();
        assert!(finish(&mut fixture.start(&path)).is_err());
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(finish(&mut fixture.start(&path)).is_err());
    }
    #[test]
    fn deadline_interrupts_actual_large_digest_work() {
        let _lock = JOB_TEST.lock().unwrap();
        let fixture = Fixture::new();
        let path = fixture.model();
        fs::OpenOptions::new()
            .write(true)
            .open(fixture.0.join("input"))
            .unwrap()
            .set_len(512 * 1024 * 1024)
            .unwrap();
        let started = Instant::now();
        let mut job = ValidationJob::start_with_timeout(
            fixture.0.to_string_lossy().into(),
            path.to_string_lossy().into(),
            Duration::from_millis(1),
        )
        .unwrap();
        let error = match finish(&mut job) {
            Ok(_) => panic!("Deadline published a context"),
            Err(error) => error,
        };
        assert!(
            error.is::<crate::cancellation::Cancelled>() || error.to_string().contains("deadline"),
            "{error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    #[test]
    #[ignore = "requires an explicitly evaluated actual project model"]
    fn actual_context_job_revalidates_inside_foreground_budget() {
        let _lock = JOB_TEST.lock().unwrap();
        let path = std::env::var("FSHARP_CONTEXT_MODEL").expect("FSHARP_CONTEXT_MODEL");
        let root = std::env::var("FSHARP_CONTEXT_ROOT").expect("FSHARP_CONTEXT_ROOT");
        let mut job = ValidationJob::start(root, path).unwrap();
        let ready = finish(&mut job).unwrap();
        let scope = crate::foreground::Scope::enter();
        let (model, metrics) = ready.revalidate().unwrap();
        drop(scope);
        assert!(model.exact && !model.projects.is_empty());
        assert!(metrics.retained_digests <= 128);
        println!(
            "CONTEXT_VALIDATION_METRICS {}",
            serde_json::to_string(&metrics).unwrap()
        );
    }
}
impl Drop for ValidationJob {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl ValidatedModel {
    pub fn revalidate(mut self) -> Result<(Model, Metrics)> {
        let started = Instant::now();
        self.generation
            .verify_file(Path::new(&self.path), &self.fingerprint, false)?;
        let result = Model::from_evaluated_with(&self.root, &self.value, &mut self.generation);
        let mut model = self.generation.finish(result)?;
        self.generation
            .verify_file(Path::new(&self.path), &self.fingerprint, false)?;
        let current = self.generation.metrics();
        let previous = self.metrics.background;
        self.metrics.publication = crate::validation::Metrics {
            file_states_checked: current.file_states_checked - previous.file_states_checked,
            regular_file_reads: current.regular_file_reads - previous.regular_file_reads,
            requested_bytes: current.requested_bytes - previous.requested_bytes,
            bytes_hashed: current.bytes_hashed - previous.bytes_hashed,
            digest_cache_hits: current.digest_cache_hits - previous.digest_cache_hits,
        };
        self.metrics.publication_micros = started.elapsed().as_micros() as u64;
        self.metrics.retained_digests = self.generation.retained_digests();
        model.validation_metrics = current;
        Ok((model, self.metrics))
    }
}
