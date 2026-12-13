//! L2 actuation via cgroup v2 `cpu.weight`: map [`Priority`] onto CPU weights.
//!
//! Each task is placed in its own leaf cgroup (`<root>/valueos/<pid>`), where
//! weight 1..10000 apportions CPU relative to siblings (kernel default 100).
//! The placement needs cgroup v2 with the `cpu` controller delegated to
//! `<root>/valueos`; refused writes are recorded per task instead of aborting
//! the scheduling tick.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use valueos_core::backend::{BackendError, ScheduleBackend, TaskId};
use valueos_core::types::{Priority, ScheduleDecision};

use crate::ApplyOutcome;

/// Map core [`Priority`] to a cgroup v2 `cpu.weight` (1..=10000, default 100).
///
/// Pure mapping — the priority itself comes from core's density formula.
pub fn cpu_weight_for(priority: Priority) -> u64 {
    match priority {
        Priority::Critical => 800,
        Priority::High => 400,
        Priority::Medium => 100,
        Priority::Low => 50,
        Priority::Background => 10,
    }
}

/// Latest cgroup placement recorded for one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupRecord {
    pub pid: u32,
    pub priority: Priority,
    pub cpu_weight: u64,
    /// Leaf cgroup the task is (to be) placed in.
    pub path: PathBuf,
    /// Recorded for reporting only; L2 cannot actuate time slices.
    pub time_slice_ms: Option<u64>,
    pub outcome: ApplyOutcome,
}

/// Applies decisions as per-task cgroup `cpu.weight`.
#[derive(Debug)]
pub struct CgroupBackend {
    root: PathBuf,
    namespace: String,
    dry_run: bool,
    records: HashMap<u32, CgroupRecord>,
    scores: HashMap<TaskId, f64>,
}

impl Default for CgroupBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl CgroupBackend {
    /// System mode on Linux rooted at `/sys/fs/cgroup`; dry-run on any other
    /// host so development builds still exercise the full loop.
    pub fn new() -> Self {
        let dry_run = !cfg!(target_os = "linux");
        if dry_run {
            tracing::warn!("cgroup actuation targets Linux; running in dry-run mode");
        }
        Self::empty(PathBuf::from("/sys/fs/cgroup"), dry_run)
    }

    /// System mode against an explicit cgroup root (containers, tests).
    ///
    /// An explicit root always writes — the caller picked where.
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self::empty(root.into(), false)
    }

    /// Record decisions without writing any cgroup files.
    pub fn dry_run() -> Self {
        Self::empty(PathBuf::from("/sys/fs/cgroup"), true)
    }

    fn empty(root: PathBuf, dry_run: bool) -> Self {
        Self {
            root,
            namespace: "valueos".into(),
            dry_run,
            records: HashMap::new(),
            scores: HashMap::new(),
        }
    }

    pub fn is_dry_run(&self) -> bool {
        self.dry_run
    }

    /// Cgroup root this backend writes under.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Latest record for `pid`, if any.
    pub fn record_for(&self, pid: u32) -> Option<&CgroupRecord> {
        self.records.get(&pid)
    }

    /// All records currently held (one per pid), for display and tests.
    pub fn records(&self) -> impl Iterator<Item = &CgroupRecord> {
        self.records.values()
    }

    /// Score pairs recorded by [`ScheduleBackend::refresh_scores`].
    pub fn scores(&self) -> &HashMap<TaskId, f64> {
        &self.scores
    }

    /// Number of tasks whose cgroup placement was refused.
    pub fn failed_count(&self) -> usize {
        self.records
            .values()
            .filter(|r| matches!(r.outcome, ApplyOutcome::Failed(_)))
            .count()
    }

    /// Create the leaf cgroup, move `pid` in, and set its `cpu.weight`.
    fn place_in_cgroup(&self, pid: u32, dir: &Path, weight: u64) -> Result<(), String> {
        let namespace_dir = self.root.join(&self.namespace);
        std::fs::create_dir_all(&namespace_dir)
            .map_err(|e| format!("create {}: {e}", namespace_dir.display()))?;

        // Enable the cpu controller for leaf cgroups (no-op if already on).
        // Failure is non-fatal here: the cpu.weight write below is what matters.
        let subtree = namespace_dir.join("cgroup.subtree_control");
        if let Err(err) = std::fs::write(&subtree, "+cpu") {
            tracing::debug!("could not enable cpu on {}: {err}", subtree.display());
        }

        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        std::fs::write(dir.join("cgroup.procs"), pid.to_string())
            .map_err(|e| format!("move pid {pid} into {}: {e}", dir.display()))?;
        std::fs::write(dir.join("cpu.weight"), weight.to_string())
            .map_err(|e| format!("set cpu.weight on {}: {e}", dir.display()))?;
        Ok(())
    }
}

impl ScheduleBackend for CgroupBackend {
    fn apply(&mut self, decision: &ScheduleDecision) -> Result<(), BackendError> {
        let pid = parse_pid(&decision.task_id)?;
        let weight = cpu_weight_for(decision.priority);
        let dir = self.root.join(&self.namespace).join(pid.to_string());

        let outcome = if self.dry_run {
            ApplyOutcome::DryRun
        } else {
            match self.place_in_cgroup(pid, &dir, weight) {
                Ok(()) => ApplyOutcome::Applied,
                Err(err) => {
                    tracing::warn!("cgroup placement pid={pid} refused: {err}");
                    ApplyOutcome::Failed(err)
                }
            }
        };

        self.records.insert(
            pid,
            CgroupRecord {
                pid,
                priority: decision.priority,
                cpu_weight: weight,
                path: dir,
                time_slice_ms: decision.time_slice_ms,
                outcome,
            },
        );
        Ok(())
    }

    fn refresh_scores(&mut self, scores: &[(TaskId, f64)]) -> Result<(), BackendError> {
        // L2 has no in-kernel score table; scores are accounted for reporting.
        for (task_id, score) in scores {
            self.scores.insert(task_id.clone(), *score);
        }
        Ok(())
    }
}

fn parse_pid(task_id: &str) -> Result<u32, BackendError> {
    task_id
        .parse::<u32>()
        .map_err(|_| BackendError::Apply(format!("task_id '{task_id}' is not a pid")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use valueos_core::types::ValueVector;

    fn decision(task_id: &str, priority: Priority) -> ScheduleDecision {
        ScheduleDecision {
            task_id: task_id.into(),
            priority,
            density: 0.5,
            value_vector: ValueVector::new(),
            time_slice_ms: Some(10),
            cpu_affinity: None,
        }
    }

    /// Unique scratch root under the system temp dir, removed on drop.
    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "valueos-cgroup-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp root");
            Self { path }
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn priority_maps_to_spread_cpu_weights() {
        assert_eq!(cpu_weight_for(Priority::Critical), 800);
        assert_eq!(cpu_weight_for(Priority::High), 400);
        assert_eq!(cpu_weight_for(Priority::Medium), 100);
        assert_eq!(cpu_weight_for(Priority::Low), 50);
        assert_eq!(cpu_weight_for(Priority::Background), 10);
    }

    #[test]
    fn dry_run_records_path_without_writing() {
        let mut backend = CgroupBackend::dry_run();
        backend.apply(&decision("55", Priority::Low)).unwrap();

        let record = backend.record_for(55).expect("record kept");
        assert_eq!(record.cpu_weight, 50);
        assert_eq!(
            record.path,
            PathBuf::from("/sys/fs/cgroup/valueos/55"),
            "record shows where the task would be placed"
        );
        assert_eq!(record.outcome, ApplyOutcome::DryRun);
        assert!(!record.path.exists());
    }

    #[test]
    fn apply_writes_procs_and_weight_files() {
        let root = TempRoot::new("write");
        let mut backend = CgroupBackend::with_root(&root.path);
        assert!(!backend.is_dry_run());

        backend.apply(&decision("77", Priority::High)).unwrap();

        let record = backend.record_for(77).expect("record kept");
        assert_eq!(record.outcome, ApplyOutcome::Applied);
        assert_eq!(record.cpu_weight, 400);

        let dir = root.path.join("valueos").join("77");
        assert_eq!(
            std::fs::read_to_string(dir.join("cgroup.procs")).unwrap(),
            "77"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("cpu.weight")).unwrap(),
            "400"
        );
    }

    #[test]
    fn failed_placement_is_recorded_not_fatal() {
        let root = TempRoot::new("fail");
        // Block the namespace path with a plain file so create_dir_all fails.
        std::fs::write(root.path.join("valueos"), "not a dir").unwrap();

        let mut backend = CgroupBackend::with_root(&root.path);
        backend.apply(&decision("88", Priority::Medium)).unwrap();

        let record = backend.record_for(88).expect("record kept");
        assert!(matches!(record.outcome, ApplyOutcome::Failed(_)));
        assert_eq!(backend.failed_count(), 1);
    }

    #[test]
    fn refresh_scores_accounts_pairs() {
        let mut backend = CgroupBackend::dry_run();
        backend
            .refresh_scores(&[(TaskId::from("3"), 0.9)])
            .unwrap();
        assert_eq!(backend.scores().get("3"), Some(&0.9));
    }

    #[test]
    fn apply_rejects_non_pid_task_id() {
        let mut backend = CgroupBackend::dry_run();
        let err = backend
            .apply(&decision("task-α", Priority::Low))
            .unwrap_err();
        assert!(matches!(err, BackendError::Apply(_)));
    }

    #[test]
    fn schedule_backend_is_object_safe() {
        let mut backend: Box<dyn ScheduleBackend> = Box::new(CgroupBackend::dry_run());
        backend.apply(&decision("1", Priority::Critical)).unwrap();
        backend
            .refresh_scores(&[(TaskId::from("1"), 0.9)])
            .unwrap();
    }
}
