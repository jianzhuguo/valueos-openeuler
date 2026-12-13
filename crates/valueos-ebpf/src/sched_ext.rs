use crate::types::SchedDecision;
use valueos_core::density::{DensityCalculator, ResourceWeights};
use valueos_core::priority::PriorityScheduler;
use valueos_core::types::{Priority, TaskContext};
use valueos_core::value::ValueAssessor;

/// SCHED_EXT 调度器配置
#[derive(Debug, Clone)]
pub struct SchedExtConfig {
    /// 优先级阈值
    pub thresholds: valueos_core::types::PriorityThresholds,
    /// 资源权重
    pub resource_weights: ResourceWeights,
    /// 维度权重
    pub dimension_weights: std::collections::HashMap<String, f64>,
    /// BPF map 更新间隔（微秒）
    pub update_interval_us: u64,
}

impl Default for SchedExtConfig {
    fn default() -> Self {
        let mut dimension_weights = std::collections::HashMap::new();
        dimension_weights.insert("value".to_string(), 0.4);
        dimension_weights.insert("importance".to_string(), 0.35);
        dimension_weights.insert("emotion".to_string(), 0.25);

        Self {
            thresholds: valueos_core::types::PriorityThresholds::default(),
            resource_weights: ResourceWeights::default(),
            dimension_weights,
            update_interval_us: 10_000, // 10ms
        }
    }
}

/// SCHED_EXT 调度器
///
/// 连接价值评估引擎和 BPF 调度 map：
/// 1. 接收 eBPF 采集的任务事件
/// 2. 调用评估引擎计算价值分数
/// 3. 计算价值密度
/// 4. 生成调度决策并写入 BPF map
///
/// BPF 端的 dispatch 函数从 map 读取决策，执行实际调度。
pub struct SchedExtScheduler {
    config: SchedExtConfig,
    assessor: Box<dyn ValueAssessor>,
    density_calc: DensityCalculator,
    priority_scheduler: PriorityScheduler,
    /// 任务缓存 (pid → (最近出现时间, 最近的 TaskContext))
    task_cache: std::collections::HashMap<u32, (std::time::Instant, TaskContext)>,
}

impl SchedExtScheduler {
    pub fn new(config: SchedExtConfig, assessor: Box<dyn ValueAssessor>) -> Self {
        let density_calc = DensityCalculator::new().with_weights(config.resource_weights.clone());

        let priority_scheduler =
            PriorityScheduler::new().with_thresholds(config.thresholds.clone());

        Self {
            config,
            assessor,
            density_calc,
            priority_scheduler,
            task_cache: std::collections::HashMap::new(),
        }
    }

    /// 处理一个任务事件，返回调度决策
    pub fn process_event(&mut self, task: TaskContext) -> SchedDecision {
        // 1. 评估价值
        let value_vector = self.assessor.assess(&task);

        // 2. 计算价值密度
        let density =
            self.density_calc
                .calculate(&value_vector, &task, &self.config.dimension_weights);

        // 3. 确定优先级和时间片
        let schedule_decision = self.priority_scheduler.decide(&task, value_vector, density);

        // 4. 更新缓存
        self.task_cache
            .insert(task.pid, (std::time::Instant::now(), task));

        // 5. 转换为 BPF map 格式（整数，避免浮点）
        SchedDecision {
            pid: schedule_decision.task_id.parse().unwrap_or(0),
            priority: priority_to_u8(schedule_decision.priority),
            slice_us: schedule_decision.time_slice_ms.unwrap_or(10) * 1000,
            density_x10000: (density * 10000.0) as u32,
        }
    }

    /// 批量处理事件
    pub fn process_events(&mut self, tasks: Vec<TaskContext>) -> Vec<SchedDecision> {
        tasks.into_iter().map(|t| self.process_event(t)).collect()
    }

    /// 将调度决策写入 BPF map (Linux only)
    #[cfg(target_os = "linux")]
    pub fn update_bpf_map(
        &self,
        bpf: &mut aya::Ebpf,
        decisions: &[SchedDecision],
    ) -> anyhow::Result<()> {
        use crate::types::MAP_SCHED_DECISIONS;
        use aya::maps::HashMap as BpfHashMap;

        let mut map: BpfHashMap<_, u32, SchedDecision> = bpf
            .map_mut(MAP_SCHED_DECISIONS)
            .ok_or_else(|| anyhow::anyhow!("BPF map '{}' not found", MAP_SCHED_DECISIONS))?
            .try_into()?;

        for decision in decisions {
            map.insert(decision.pid, decision, 0)?;
            tracing::debug!(
                "BPF map updated: pid={} priority={} slice={}us density={}",
                decision.pid,
                decision.priority,
                decision.slice_us,
                decision.density_x10000
            );
        }

        Ok(())
    }

    /// 获取缓存的任务数
    pub fn active_tasks(&self) -> usize {
        self.task_cache.len()
    }

    /// 清理过期缓存：丢弃超过 `max_age_secs` 未再出现的任务。
    ///
    /// 非有限或负的 `max_age_secs` 不清理任何条目。
    pub fn evict_stale(&mut self, max_age_secs: f64) {
        let Ok(max_age) = std::time::Duration::try_from_secs_f64(max_age_secs) else {
            return;
        };
        self.task_cache
            .retain(|_, (seen_at, _)| seen_at.elapsed() < max_age);
    }
}

pub(crate) fn priority_to_u8(p: Priority) -> u8 {
    match p {
        Priority::Critical => 0,
        Priority::High => 1,
        Priority::Medium => 2,
        Priority::Low => 3,
        Priority::Background => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use valueos_core::value::RuleBasedAssessor;

    fn make_task(pid: u32, cpu: f64, io: f64) -> TaskContext {
        TaskContext {
            task_id: pid.to_string(),
            task_type: "interactive".to_string(),
            pid,
            ppid: 1,
            command: format!("task-{}", pid),
            cpu_usage: cpu,
            memory_usage: 0.3,
            io_wait: io,
            runtime: 60.0,
            user_id: Some(1000),
            features: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn test_process_event() {
        let config = SchedExtConfig::default();
        let assessor = Box::new(RuleBasedAssessor::new());
        let mut scheduler = SchedExtScheduler::new(config, assessor);

        let task = make_task(1234, 0.5, 0.1);
        let decision = scheduler.process_event(task);

        assert_eq!(decision.pid, 1234);
        assert!(decision.slice_us > 0);
        assert!(decision.density_x10000 > 0);
    }

    #[test]
    fn test_batch_processing() {
        let config = SchedExtConfig::default();
        let assessor = Box::new(RuleBasedAssessor::new());
        let mut scheduler = SchedExtScheduler::new(config, assessor);

        // system 高CPU vs background 低CPU → 类型差异应产生优先级差异
        let tasks = vec![
            TaskContext {
                task_id: "1".to_string(),
                task_type: "system".to_string(),
                pid: 1,
                ppid: 1,
                command: "trading".to_string(),
                cpu_usage: 0.8,
                memory_usage: 0.1,
                io_wait: 0.05,
                runtime: 60.0,
                user_id: None,
                features: std::collections::HashMap::new(),
            },
            TaskContext {
                task_id: "2".to_string(),
                task_type: "background".to_string(),
                pid: 2,
                ppid: 1,
                command: "log-collector".to_string(),
                cpu_usage: 0.1,
                memory_usage: 0.1,
                io_wait: 0.9,
                runtime: 3600.0,
                user_id: Some(1000),
                features: std::collections::HashMap::new(),
            },
        ];

        let decisions = scheduler.process_events(tasks);
        assert_eq!(decisions.len(), 2);
        assert_eq!(scheduler.active_tasks(), 2);

        for d in &decisions {
            println!(
                "pid={} priority={} density={}",
                d.pid, d.priority, d.density_x10000
            );
        }

        // system 任务的优先级应高于 background 任务
        assert!(
            decisions[0].priority < decisions[1].priority,
            "system task should have higher priority than background: {} vs {}",
            decisions[0].priority,
            decisions[1].priority
        );
    }

    #[test]
    fn test_priority_to_u8() {
        assert_eq!(priority_to_u8(Priority::Critical), 0);
        assert_eq!(priority_to_u8(Priority::Background), 4);
    }

    #[test]
    fn test_evict_stale_drops_old_entries() {
        let config = SchedExtConfig::default();
        let assessor = Box::new(RuleBasedAssessor::new());
        let mut scheduler = SchedExtScheduler::new(config, assessor);

        scheduler.process_event(make_task(1, 0.5, 0.1));
        scheduler.process_event(make_task(2, 0.2, 0.3));
        assert_eq!(scheduler.active_tasks(), 2);

        // Fresh entries survive a realistic window.
        scheduler.evict_stale(60.0);
        assert_eq!(scheduler.active_tasks(), 2);

        // A zero window keeps nothing.
        scheduler.evict_stale(0.0);
        assert_eq!(scheduler.active_tasks(), 0);
    }

    #[test]
    fn test_evict_stale_ignores_non_finite_window() {
        let config = SchedExtConfig::default();
        let assessor = Box::new(RuleBasedAssessor::new());
        let mut scheduler = SchedExtScheduler::new(config, assessor);

        scheduler.process_event(make_task(7, 0.5, 0.1));
        scheduler.evict_stale(f64::NAN);
        scheduler.evict_stale(f64::INFINITY);
        scheduler.evict_stale(-1.0);
        assert_eq!(scheduler.active_tasks(), 1);
    }
}
