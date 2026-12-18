use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::{mpsc, RwLock};

use axum::body::Bytes;
use serde::{Deserialize, Serialize};
use sysinfo::Networks;
use tokio::sync::broadcast;

/// 屏幕逻辑/物理边界，用于把网页归一化坐标映射为鼠标坐标
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ScreenBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CpuInfo {
    pub usage_percent: f32,
    pub cores: usize,
    pub per_core: Vec<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub usage_percent: f64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub swap_percent: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InterfaceInfo {
    pub name: String,
    pub received_per_sec: f64,
    pub transmitted_per_sec: f64,
    pub total_received: u64,
    pub total_transmitted: u64,
    pub addresses: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkInfo {
    pub received_per_sec: f64,
    pub transmitted_per_sec: f64,
    pub total_received: u64,
    pub total_transmitted: u64,
    pub interfaces: Vec<InterfaceInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemSnapshot {
    pub timestamp_ms: u64,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub network: NetworkInfo,
    pub load_avg: Option<[f64; 3]>,
    pub uptime_secs: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub memory_percent: f64,
    /// 该进程当前网络连接（socket）数量；Linux 下采集，其他平台为 None
    pub connections: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    pub timestamp_ms: u64,
    pub total_processes: usize,
    pub top_cpu: Vec<ProcessInfo>,
    pub top_memory: Vec<ProcessInfo>,
}

#[derive(Clone, Debug)]
pub struct VideoInit {
    pub codec: String,
    pub mime: String,
    pub encoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub init: Bytes,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoCaps {
    pub vp9: bool,
}

impl Default for VideoCaps {
    fn default() -> Self {
        Self { vp9: true }
    }
}

#[derive(Clone)]
pub enum ScreenEvent {
    /// JPEG 回退帧
    Frame(Bytes),
    /// H.264 分片 MP4 初始化段
    VideoInit(VideoInit),
    /// H.264 分片 MP4 媒体分片
    VideoSegment(Bytes),
    Error(String),
}

#[derive(Clone, Copy, Debug)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub enum RemoteKey {
    Backspace,
    Delete,
    Return,
    Tab,
    Escape,
    LeftArrow,
    RightArrow,
    UpArrow,
    DownArrow,
    Home,
    End,
    PageUp,
    PageDown,
    Space,
}

#[derive(Clone, Copy, Debug)]
pub enum ShortcutAction {
    Copy,
    Paste,
    Cut,
    SelectAll,
}

#[derive(Clone, Debug)]
pub enum InputCommand {
    Move {
        x: i32,
        y: i32,
    },
    Button {
        button: MouseButton,
        pressed: bool,
        x: i32,
        y: i32,
    },
    Click {
        button: MouseButton,
        x: i32,
        y: i32,
    },
    Scroll {
        delta: i32,
        x: i32,
        y: i32,
    },
    Text(String),
    Key(RemoteKey),
    Shortcut(ShortcutAction),
}

pub struct AppState {
    pub port: u16,
    pub addresses: Vec<String>,
    /// Windows 下表示是否已获得管理员权限；其他平台为 None
    pub elevated: Option<bool>,

    pub system_enabled: AtomicBool,
    pub processes_enabled: AtomicBool,
    pub share_enabled: AtomicBool,
    pub input_state: AtomicU8,

    pub system: RwLock<Option<SystemSnapshot>>,
    pub processes: RwLock<Option<ProcessSnapshot>>,
    pub screen_bounds: RwLock<Option<ScreenBounds>>,
    /// 当前视频编码初始化信息，供新连接的客户端立即获取
    pub video_init: RwLock<Option<VideoInit>>,
    /// 当前浏览器支持的视频解码能力
    pub video_caps: RwLock<VideoCaps>,
    /// 浏览器不支持视频解码时强制回退到 JPEG 模式
    pub force_jpeg: AtomicBool,

    pub screen_tx: broadcast::Sender<ScreenEvent>,
    pub input_tx: mpsc::Sender<InputCommand>,
}

#[derive(Serialize)]
pub struct FeatureFlags {
    pub system: bool,
    pub processes: bool,
    pub share: bool,
}

#[derive(Serialize)]
pub struct StatusResponse {
    pub port: u16,
    pub platform: &'static str,
    pub addresses: Vec<String>,
    pub features: FeatureFlags,
    pub screen: Option<ScreenBounds>,
    pub mouse_available: Option<bool>,
    pub elevated: Option<bool>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 获取本机可供局域网访问的 IPv4 地址
pub fn local_ipv4_addresses() -> Vec<String> {
    let mut result = Vec::new();
    if let Ok(networks) = Networks::new_with_refreshed_list() {
        for (_name, data) in networks.iter() {
            for net in data.ip_networks() {
                if let IpAddr::V4(v4) = net.addr {
                    if !v4.is_loopback() && !v4.is_link_local() {
                        let s = v4.to_string();
                        if !result.contains(&s) {
                            result.push(s);
                        }
                    }
                }
            }
        }
    }

    // 兜底：通过路由表探测默认出口地址（不会真正发包）
    if result.is_empty() {
        if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
            if socket.connect("8.8.8.8:80").is_ok() {
                if let Ok(addr) = socket.local_addr() {
                    if !addr.ip().is_loopback() {
                        result.push(addr.ip().to_string());
                    }
                }
            }
        }
    }

    result
}
