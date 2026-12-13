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
        use aya::Ebpf;
        use std::path::Path;

        let bpf_path = Path::new(&self.config.bpf_program);
        if !bpf_path.exists() {
            anyhow::bail!("BPF program not found: {}", self.config.bpf_program);
        }

        // 加载 BPF 程序
        let mut bpf = Ebpf::load_file(bpf_path)?;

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

        // 从 "task_events" ring buffer 流式读取事件
        let ring: aya::maps::RingBuf<_> = bpf
            .take_map(crate::types::MAP_TASK_EVENTS)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "ring buffer map '{}' not found",
                    crate::types::MAP_TASK_EVENTS
                )
            })?
            .try_into()
            .map_err(|e| {
                anyhow::anyhow!(
                    "map '{}' is not a ring buffer: {e}",
                    crate::types::MAP_TASK_EVENTS
                )
            })?;

        tokio::spawn(async move {
            // bpf 必须活得比附加的 tracepoint 长，否则程序会被立刻卸载。
            let _keepalive = bpf;
            // SAFETY: RingBuf keeps its map fd open for as long as AsyncFd owns
            // it; the fd is never closed or replaced while registered.
            let mut ring = match unsafe { tokio::io::unix::AsyncFd::register(ring) } {
                Ok(r) => r,
                Err(err) => {
                    let (_ring, err) = err.into_parts();
                    tracing::error!("cannot register ring buffer: {err}");
                    return;
                }
            };
            tracing::info!("BPF event loop started");
            loop {
                let mut guard = match ring.readable_mut().await {
                    Ok(g) => g,
                    Err(err) => {
                        tracing::error!("ring buffer poll failed: {err}");
                        break;
                    }
                };
                let mut events = Vec::new();
                {
                    let inner = guard.get_inner_mut();
                    while let Some(record) = inner.next() {
                        match parse_task_event(&record) {
                            Some(event) => events.push(event),
                            None => tracing::warn!(
                                "dropping ring buffer record of {} bytes (TaskEvent is {})",
                                record.len(),
                                std::mem::size_of::<TaskEvent>()
                            ),
                        }
                    }
                }
                guard.clear_ready();
                for event in events {
                    if tx.send(event).await.is_err() {
                        return; // 采集器已停止
                    }
                }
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

/// 解码一条 `task_events` ring buffer 记录；长度与 wire 类型不符时返回 `None`。
#[cfg(any(target_os = "linux", test))]
fn parse_task_event(record: &[u8]) -> Option<TaskEvent> {
    if record.len() != std::mem::size_of::<TaskEvent>() {
        return None;
    }
    // TaskEvent 是 repr(C) 纯数据，按字节拷出即可。
    Some(unsafe { std::ptr::read_unaligned(record.as_ptr().cast::<TaskEvent>()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EventType;

    fn sample_event() -> TaskEvent {
        TaskEvent {
            pid: 4242,
            priority: 120,
            timestamp_ns: 1_234_567_890,
            cpu_usage_x10000: 4000,
            memory_pages: 256,
            io_wait_us: 1000,
            event_type: EventType::SchedSwitch,
        }
    }

    #[test]
    fn parse_task_event_round_trips_wire_bytes() {
        let event = sample_event();
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&event as *const TaskEvent).cast::<u8>(),
                std::mem::size_of::<TaskEvent>(),
            )
        };

        let parsed = parse_task_event(bytes).expect("wire bytes parse");
        assert_eq!(parsed.pid, event.pid);
        assert_eq!(parsed.priority, event.priority);
        assert_eq!(parsed.timestamp_ns, event.timestamp_ns);
        assert_eq!(parsed.cpu_usage_x10000, event.cpu_usage_x10000);
        assert_eq!(parsed.memory_pages, event.memory_pages);
        assert_eq!(parsed.io_wait_us, event.io_wait_us);
        assert_eq!(parsed.event_type, event.event_type);
    }

    #[test]
    fn parse_task_event_rejects_wrong_size() {
        assert!(parse_task_event(&[0u8; 3]).is_none());
        let overlong = vec![0u8; std::mem::size_of::<TaskEvent>() + 1];
        assert!(parse_task_event(&overlong).is_none());
    }
}
