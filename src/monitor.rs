use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Networks, ProcessRefreshKind, ProcessesToUpdate,
    RefreshKind, System,
};

use crate::state::{
    AppState, CpuInfo, InterfaceInfo, MemoryInfo, NetworkInfo, ProcessInfo, ProcessSnapshot,
    SystemSnapshot, now_ms,
};

pub fn spawn_monitor(state: Arc<AppState>) {
    std::thread::spawn(move || run_monitor(state));
}

fn empty_network_info() -> NetworkInfo {
    NetworkInfo {
        received_per_sec: 0.0,
        transmitted_per_sec: 0.0,
        total_received: 0,
        total_transmitted: 0,
        interfaces: Vec::new(),
    }
}

fn is_loopback(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == "lo" || lower.contains("loopback")
}

fn build_network_info(
    networks: &Networks,
    prev: &mut HashMap<String, (u64, u64)>,
    dt: f64,
    has_prev: bool,
) -> NetworkInfo {
    let mut interfaces = Vec::new();
    let mut total_rx_rate = 0.0;
    let mut total_tx_rate = 0.0;
    let mut total_rx = 0u64;
    let mut total_tx = 0u64;

    for (name_os, data) in networks.iter() {
        let name = name_os.to_string_lossy().to_string();
        if is_loopback(&name) {
            continue;
        }

        let rx_total = data.total_received();
        let tx_total = data.total_transmitted();
        let previous = prev.get(&name).copied();

        let (rx_rate, tx_rate) = match (has_prev, previous) {
            (true, Some((prev_rx, prev_tx))) if dt > 0.0 => (
                rx_total.saturating_sub(prev_rx) as f64 / dt,
                tx_total.saturating_sub(prev_tx) as f64 / dt,
            ),
            _ => (0.0, 0.0),
        };

        prev.insert(name.clone(), (rx_total, tx_total));

        let addresses = data
            .ip_networks()
            .iter()
            .map(|net| net.addr.to_string())
            .collect();

        total_rx_rate += rx_rate;
        total_tx_rate += tx_rate;
        total_rx += rx_total;
        total_tx += tx_total;

        interfaces.push(InterfaceInfo {
            name,
            received_per_sec: rx_rate,
            transmitted_per_sec: tx_rate,
            total_received: rx_total,
            total_transmitted: tx_total,
            addresses,
        });
    }

    interfaces.sort_by(|a, b| a.name.cmp(&b.name));

    NetworkInfo {
        received_per_sec: total_rx_rate,
        transmitted_per_sec: total_tx_rate,
        total_received: total_rx,
        total_transmitted: total_tx,
        interfaces,
    }
}

#[cfg(target_os = "linux")]
fn count_connections(pids: &[u32]) -> HashMap<u32, u32> {
    use std::collections::HashSet;

    let mut inodes = HashSet::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6", "/proc/net/udp", "/proc/net/udp6"] {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in content.lines().skip(1) {
            let mut fields = line.split_whitespace();
            if let Some(inode) = fields.nth(9) {
                if let Ok(value) = inode.parse::<u64>() {
                    if value > 0 {
                        inodes.insert(value);
                    }
                }
            }
        }
    }

    let mut result = HashMap::new();
    for &pid in pids {
        let mut count = 0u32;
        if let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) {
            for entry in entries.flatten() {
                if let Ok(target) = std::fs::read_link(entry.path()) {
                    let target = target.to_string_lossy();
                    if let Some(rest) = target.strip_prefix("socket:[") {
                        if let Some(num) = rest.strip_suffix(']') {
                            if let Ok(inode) = num.parse::<u64>() {
                                if inodes.contains(&inode) {
                                    count += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        result.insert(pid, count);
    }
    result
}

fn run_monitor(state: Arc<AppState>) {
    let mut system: Option<System> = None;
    let mut networks: Option<Networks> = None;
    let mut prev_net: HashMap<String, (u64, u64)> = HashMap::new();
    let mut last_net_instant: Option<Instant> = None;
    let mut net_ready = false;

    let mut was_system = false;
    let mut was_processes = false;

    loop {
        let system_on = state.system_enabled.load(Ordering::Relaxed);
        let processes_on = state.processes_enabled.load(Ordering::Relaxed);

        if system_on != was_system {
            if !system_on {
                if let Ok(mut guard) = state.system.write() {
                    *guard = None;
                }
            }
            was_system = system_on;
        }
        if processes_on != was_processes {
            if !processes_on {
                if let Ok(mut guard) = state.processes.write() {
                    *guard = None;
                }
            }
            was_processes = processes_on;
        }

        // 所有采集功能关闭时：释放采集器并进入低频空转，保持网页服务即可
        if !system_on && !processes_on {
            if system.is_some() {
                system = None;
                networks = None;
                prev_net.clear();
                last_net_instant = None;
                net_ready = false;
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }

        if system.is_none() {
            let refresh_kind = RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::everything())
                .with_memory(MemoryRefreshKind::everything());
            match System::new_with_specifics(refresh_kind) {
                Ok(mut sys) => {
                    sys.refresh_cpu_usage();
                    networks = Networks::new_with_refreshed_list().ok();
                    system = Some(sys);
                }
                Err(err) => {
                    eprintln!("[monitor] 初始化系统信息失败: {err}");
                    std::thread::sleep(Duration::from_millis(1000));
                    continue;
                }
            }
            // 等待一小段时间，使 CPU 使用率差值有效
            std::thread::sleep(Duration::from_millis(600));
            continue;
        }

        let Some(sys) = system.as_mut() else {
            continue;
        };

        sys.refresh_cpu_usage();
        sys.refresh_memory();

        if processes_on {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing()
                    .with_cpu()
                    .with_memory()
                    .without_tasks(),
            );
        }

        let mut network_info = empty_network_info();
        if system_on {
            if let Some(nets) = networks.as_mut() {
                nets.refresh(true);
                let now = Instant::now();

                if !net_ready {
                    prev_net.clear();
                    for (name, data) in nets.iter() {
                        prev_net.insert(
                            name.to_string_lossy().to_string(),
                            (data.total_received(), data.total_transmitted()),
                        );
                    }
                    net_ready = true;
                    last_net_instant = Some(now);
                    network_info = build_network_info(nets, &mut prev_net, 0.0, false);
                } else {
                    let dt = last_net_instant
                        .map(|t| now.duration_since(t).as_secs_f64())
                        .unwrap_or(0.0);
                    last_net_instant = Some(now);
                    network_info = build_network_info(nets, &mut prev_net, dt, true);
                }
            }
        } else {
            net_ready = false;
        }

        if system_on {
            let total_memory = sys.total_memory();
            let used_memory = sys.used_memory();
            let available_memory = sys.available_memory();
            let memory_percent = if total_memory > 0 {
                used_memory as f64 / total_memory as f64 * 100.0
            } else {
                0.0
            };
            let swap_total = sys.total_swap();
            let swap_used = sys.used_swap();
            let swap_percent = if swap_total > 0 {
                swap_used as f64 / swap_total as f64 * 100.0
            } else {
                0.0
            };

            let cpu = CpuInfo {
                usage_percent: sys.global_cpu_usage(),
                cores: sys.cpus().len(),
                per_core: sys.cpus().iter().map(|cpu| cpu.usage()).collect(),
            };
            let memory = MemoryInfo {
                total: total_memory,
                used: used_memory,
                available: available_memory,
                usage_percent: memory_percent,
                swap_total,
                swap_used,
                swap_percent,
            };
            let load_avg = System::load_average()
                .ok()
                .map(|load| [load.one, load.five, load.fifteen]);

            let snapshot = SystemSnapshot {
                timestamp_ms: now_ms(),
                cpu,
                memory,
                network: network_info,
                load_avg,
                uptime_secs: System::uptime().unwrap_or(0),
            };
            if let Ok(mut guard) = state.system.write() {
                *guard = Some(snapshot);
            }
        }

        if processes_on {
            let total_memory = sys.total_memory();
            // sysinfo 的进程 CPU 使用率以单核为 100% 累计，多核进程会超过 100%；
            // 除以逻辑核心数后与任务管理器的“占系统总 CPU 百分比”口径一致。
            let cpu_count = sys.cpus().len().max(1) as f32;
            let mut processes: Vec<ProcessInfo> = sys
                .processes()
                .values()
                .map(|process| {
                    let memory_bytes = process.memory();
                    ProcessInfo {
                        pid: process.pid().as_u32(),
                        name: process.name().to_string_lossy().to_string(),
                        cpu_percent: (process.cpu_usage() / cpu_count).clamp(0.0, 100.0),
                        memory_bytes,
                        memory_percent: if total_memory > 0 {
                            memory_bytes as f64 / total_memory as f64 * 100.0
                        } else {
                            0.0
                        },
                        connections: None,
                    }
                })
                .collect();

            let total_processes = processes.len();

            let mut top_cpu = processes.clone();
            top_cpu.sort_by(|a, b| {
                b.cpu_percent
                    .partial_cmp(&a.cpu_percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            top_cpu.truncate(10);

            processes.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes));
            let mut top_memory = processes;
            top_memory.truncate(10);

            #[cfg(target_os = "linux")]
            {
                let mut pids: Vec<u32> = top_cpu
                    .iter()
                    .chain(top_memory.iter())
                    .map(|p| p.pid)
                    .collect();
                pids.sort_unstable();
                pids.dedup();
                let connections = count_connections(&pids);
                for process in top_cpu.iter_mut().chain(top_memory.iter_mut()) {
                    process.connections = Some(*connections.get(&process.pid).unwrap_or(&0));
                }
            }

            let snapshot = ProcessSnapshot {
                timestamp_ms: now_ms(),
                total_processes,
                top_cpu,
                top_memory,
            };
            if let Ok(mut guard) = state.processes.write() {
                *guard = Some(snapshot);
            }
        }

        std::thread::sleep(Duration::from_millis(1000));
    }
}
