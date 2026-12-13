use serde::{Deserialize, Serialize};

/// eBPF 采集的任务事件
///
/// 对应内核 BPF 程序输出到 ring buffer 的数据结构。
/// 布局是 `repr(C)` 自然对齐（含 padding）；BPF C 侧必须用同样的普通
/// struct（不要 `__attribute__((packed))`），两侧 `sizeof` 必须一致，
/// 读取端会按字节数校验并丢弃不匹配的记录。
#[repr(C)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TaskEvent {
    /// 进程 ID
    pub pid: u32,
    /// 调度优先级
    pub priority: i32,
    /// 时间戳（纳秒, bpf_ktime_get_ns）
    pub timestamp_ns: u64,
    /// CPU 使用率 × 10000 (避免浮点, 0-10000 = 0%-100%)
    pub cpu_usage_x10000: u32,
    /// 内存使用页数
    pub memory_pages: u64,
    /// IO 等待时间（微秒）
    pub io_wait_us: u64,
    /// 事件类型
    pub event_type: EventType,
}

/// 事件类型枚举
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventType {
    /// 进程切换事件 (tp/sched/sched_switch)
    SchedSwitch = 0,
    /// 内存分配事件 (tp/kmem/mm_page_alloc)
    MmPageAlloc = 1,
    /// IO 请求事件 (tp/block/block_rq_issue)
    BlockRqIssue = 2,
}

impl EventType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::SchedSwitch),
            1 => Some(Self::MmPageAlloc),
            2 => Some(Self::BlockRqIssue),
            _ => None,
        }
    }
}

/// SCHED_EXT 调度决策（写入 BPF map）
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SchedDecision {
    /// 进程 ID
    pub pid: u32,
    /// 优先级（0=Critical, 4=Background）
    pub priority: u8,
    /// 时间片（微秒）
    pub slice_us: u64,
    /// 价值密度 × 10000 (整数表示, 避免浮点)
    pub density_x10000: u32,
}

/// Wire type for BPF map values: plain `#[repr(C)]` data, no padding surprises.
#[cfg(target_os = "linux")]
unsafe impl aya::Pod for SchedDecision {}

/// BPF map 名称常量
pub const MAP_TASK_EVENTS: &str = "task_events";
pub const MAP_SCHED_DECISIONS: &str = "sched_decisions";
pub const MAP_TASK_SCORES: &str = "task_scores";

/// TaskEvent 到 TaskContext 的转换
impl TaskEvent {
    /// 转换为 valueos-core 的 TaskContext
    pub fn to_task_context(
        &self,
        task_type: &str,
        command: &str,
    ) -> valueos_core::types::TaskContext {
        valueos_core::types::TaskContext {
            task_id: self.pid.to_string(),
            task_type: task_type.to_string(),
            pid: self.pid,
            ppid: 0, // 需要从 /proc 获取
            command: command.to_string(),
            cpu_usage: self.cpu_usage_x10000 as f64 / 10000.0,
            memory_usage: (self.memory_pages as f64 * 4096.0) / (1024.0 * 1024.0 * 1024.0), // 假设 4GB 总内存
            io_wait: (self.io_wait_us as f64 / 1_000_000.0).min(1.0),
            runtime: 0.0, // 需要计算
            user_id: None,
            features: std::collections::HashMap::new(),
        }
    }
}
