use crate::types::TaskEvent;
use tokio::sync::mpsc;

/// eBPF 数据采集器配置
#[derive(Debug, Clone)]
pub struct CollectorConfig {
    /// BPF 程序路径 (编译好的 .o 文件)
    pub bpf_program: String,
    /// 事件缓冲区大小
    pub buffer_size: usize,
    /// 采集间隔（微秒, 0 = 每个事件）
    pub sample_interval_us: u64,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            bpf_program: "/usr/lib/valueos/valueos_bpf.o".to_string(),
            buffer_size: 4096,
            sample_interval_us: 0,
        }
    }
}

/// eBPF 数据采集器
///
/// 负责:
/// 1. 加载 BPF 程序到内核
/// 2. 附加到 tracepoint (sched_switch, mm_page_alloc, block_rq)
/// 3. 从 ring buffer 读取事件
/// 4. 通过 channel 发送给调用方
pub struct EbpfCollector {
    config: CollectorConfig,
    event_tx: Option<mpsc::Sender<TaskEvent>>,
    running: bool,
}

impl EbpfCollector {
    pub fn new(config: CollectorConfig) -> Self {
        Self {
            config,
            event_tx: None,
            running: false,
        }
    }

    /// 启动采集，返回事件接收端
    pub async fn start(&mut self) -> anyhow::Result<mpsc::Receiver<TaskEvent>> {
        if self.running {
            anyhow::bail!("Collector already running");
        }

        let (tx, rx) = mpsc::channel(self.config.buffer_size);
        self.event_tx = Some(tx.clone());

        #[cfg(target_os = "linux")]
        {
            self.start_aya(tx).await?;
        }

        #[cfg(not(target_os = "linux"))]
        {
            tracing::warn!("eBPF collector not available on this platform, using mock mode");
            self.start_mock(tx).await;
        }

        self.running = true;
        tracing::info!(
            "eBPF collector started (buffer_size={})",
            self.config.buffer_size
        );
        Ok(rx)
    }

    /// 停止采集
    pub fn stop(&mut self) {
        self.running = false;
        self.event_tx = None;
        tracing::info!("eBPF collector stopped");
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Linux: 使用 aya 加载真实 BPF 程序
    #[cfg(target_os = "linux")]
    async fn start_aya(&self, tx: mpsc::Sender<TaskEvent>) -> anyhow::Result<()> {
        use aya::programs::TracePoint;
        use aya::Bpf;
        use std::path::Path;
        use std::sync::Arc;

        let bpf_path = Path::new(&self.config.bpf_program);
        if !bpf_path.exists() {
            anyhow::bail!("BPF program not found: {}", self.config.bpf_program);
        }

        // 加载 BPF 程序
        let mut bpf = Bpf::load_file(bpf_path)?;

        // 附加 sched_switch tracepoint
        let program: &mut TracePoint = bpf
            .program_mut("handle_sched_switch")
            .ok_or_else(|| anyhow::anyhow!("handle_sched_switch program not found"))?
            .try_into()?;
        program.load()?;
        program.attach("sched", "sched_switch")?;

        // 附加 mm_page_alloc tracepoint
        if let Some(prog) = bpf.program_mut("handle_mm_page_alloc") {
            let tp: &mut TracePoint = prog.try_into()?;
            tp.load()?;
            tp.attach("kmem", "mm_page_alloc")?;
        }

        // 附加 block_rq_issue tracepoint
        if let Some(prog) = bpf.program_mut("handle_block_rq_issue") {
            let tp: &mut TracePoint = prog.try_into()?;
            tp.load()?;
            tp.attach("block", "block_rq_issue")?;
        }

        // 启动 ring buffer 读取任务
        let bpf = Arc::new(bpf);
        let bpf_clone = bpf.clone();
        tokio::spawn(async move {
            // Ring buffer 读取逻辑
            // 实际实现需要 aya 的 AsyncPerfEventArray
            tracing::info!("BPF event loop started");
            loop {
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                // TODO: 从 ring buffer 读取事件并通过 tx 发送
            }
        });

        Ok(())
    }

    /// 非 Linux: 生成模拟事件用于测试
    #[cfg(not(target_os = "linux"))]
    async fn start_mock(&self, tx: mpsc::Sender<TaskEvent>) {
        tokio::spawn(async move {
            let events = vec![
                TaskEvent {
                    pid: 1001,
                    priority: 100,
                    timestamp_ns: 0,
                    cpu_usage_x10000: 8500,
                    memory_pages: 1024,
                    io_wait_us: 500,
                    event_type: crate::types::EventType::SchedSwitch,
                },
                TaskEvent {
                    pid: 1002,
                    priority: 120,
                    timestamp_ns: 0,
                    cpu_usage_x10000: 5000,
                    memory_pages: 2048,
                    io_wait_us: 1000,
                    event_type: crate::types::EventType::SchedSwitch,
                },
                TaskEvent {
                    pid: 1003,
                    priority: 120,
                    timestamp_ns: 0,
                    cpu_usage_x10000: 1000,
                    memory_pages: 512,
                    io_wait_us: 8000,
                    event_type: crate::types::EventType::SchedSwitch,
                },
            ];

            for event in events {
                if tx.send(event).await.is_err() {
                    break;
                }
                tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
            }
        });
    }
}

/// 从 /proc 读取进程信息（补充 eBPF 未采集的数据）
pub fn read_proc_info(pid: u32) -> Option<ProcInfo> {
    let status_path = format!("/proc/{}/status", pid);
    let cmdline_path = format!("/proc/{}/cmdline", pid);

    let command = std::fs::read_to_string(&cmdline_path)
        .ok()?
        .replace('\0', " ")
        .trim()
        .to_string();

    let status = std::fs::read_to_string(&status_path).ok()?;
    let mut ppid = 0u32;
    let mut uid = 0u32;

    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("PPid:") {
            ppid = rest.trim().parse().unwrap_or(0);
        }
        if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest
                .split_whitespace()
                .next()
                .unwrap_or("0")
                .parse()
                .unwrap_or(0);
        }
    }

    Some(ProcInfo {
        pid,
        ppid,
        uid,
        command,
    })
}

/// /proc 读取的进程信息
#[derive(Debug, Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub command: String,
}
