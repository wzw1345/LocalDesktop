mod elevate;
mod input;
mod monitor;
mod screen;
mod state;
mod video;
mod web;

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8};

use axum::Router;
use axum::routing::{get, post};

use state::AppState;

const DEFAULT_PORT: u16 = 18080;
const FORBIDDEN_PORT: u16 = 8080;

fn print_help() {
    println!("LocalDesktop - 局域网系统监控 / 截屏 / 屏幕共享与远程控制");
    println!();
    println!("用法:");
    println!("  LocalDesktop [--port <端口>]");
    println!();
    println!("选项:");
    println!("  -p, --port <端口>   监听端口（默认 {DEFAULT_PORT}，不能使用 {FORBIDDEN_PORT}）");
    println!("  -h, --help          显示帮助信息");
    println!();
    println!("环境变量:");
    println!("  LOCALDESKTOP_PORT   监听端口（命令行 --port 优先）");
}

fn parse_port() -> Result<u16, String> {
    let mut args = std::env::args().skip(1);
    let mut port: Option<u16> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" | "-p" => {
                let value = args.next().ok_or("--port 需要一个端口号")?;
                port = Some(
                    value
                        .parse::<u16>()
                        .map_err(|_| format!("无效的端口号: {value}"))?,
                );
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            // 内部参数：提权重试标记，避免 UAC 取消后循环拉起
            "--no-elevate" => {}
            other => {
                if let Ok(value) = other.parse::<u16>() {
                    port = Some(value);
                } else {
                    return Err(format!("未知参数: {other}"));
                }
            }
        }
    }

    let port = port
        .or_else(|| {
            std::env::var("LOCALDESKTOP_PORT")
                .ok()
                .and_then(|value| value.parse::<u16>().ok())
        })
        .unwrap_or(DEFAULT_PORT);

    if port == FORBIDDEN_PORT {
        return Err(format!(
            "{FORBIDDEN_PORT} 端口已被占用/禁用，请使用其他端口（默认 {DEFAULT_PORT}）"
        ));
    }
    if port == 0 {
        return Err("端口号不能为 0".to_string());
    }
    Ok(port)
}

#[tokio::main]
async fn main() {
    let port = match parse_port() {
        Ok(port) => port,
        Err(err) => {
            eprintln!("参数错误: {err}");
            std::process::exit(1);
        }
    };

    let elevated = elevate::ensure_elevated();
    let addresses = state::local_ipv4_addresses();
    let initial_bounds = screen::screen_bounds().ok();

    let (screen_tx, _) = tokio::sync::broadcast::channel(32);
    let (input_tx, input_rx) = std::sync::mpsc::channel();

    let state = Arc::new(AppState {
        port,
        addresses: addresses.clone(),
        elevated,
        system_enabled: AtomicBool::new(false),
        processes_enabled: AtomicBool::new(false),
        share_enabled: AtomicBool::new(false),
        input_state: AtomicU8::new(0),
        system: std::sync::RwLock::new(None),
        processes: std::sync::RwLock::new(None),
        screen_bounds: std::sync::RwLock::new(initial_bounds),
        video_init: std::sync::RwLock::new(None),
        video_caps: std::sync::RwLock::new(state::VideoCaps::default()),
        force_jpeg: AtomicBool::new(false),
        screen_tx,
        input_tx,
    });

    monitor::spawn_monitor(state.clone());
    input::spawn_input_thread(state.clone(), input_rx);
    tokio::spawn(screen::stream_loop(state.clone()));

    let app = Router::new()
        .route("/", get(web::index))
        .route("/license", get(web::license))
        .route("/licenses", get(web::third_party_licenses))
        .route("/favicon.ico", get(web::favicon))
        .route("/api/status", get(web::get_status))
        .route("/api/features/{feature}", post(web::set_feature))
        .route("/api/system", get(web::get_system))
        .route("/api/processes", get(web::get_processes))
        .route("/api/screenshot", get(web::get_screenshot))
        .route("/ws/screen", get(web::ws_screen))
        .with_state(state);

    // 提权重启时旧进程刚退出，端口可能短暂被占用，稍作重试
    let mut listener = None;
    let mut last_bind_error = None;
    for attempt in 0..20 {
        match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            Ok(value) => {
                listener = Some(value);
                break;
            }
            Err(err) => {
                last_bind_error = Some(err);
                if attempt < 19 {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
            }
        }
    }
    let listener = match listener {
        Some(listener) => listener,
        None => {
            eprintln!(
                "无法监听 0.0.0.0:{port}: {}",
                last_bind_error
                    .map(|err| err.to_string())
                    .unwrap_or_else(|| "未知错误".to_string())
            );
            std::process::exit(1);
        }
    };

    println!("LocalDesktop 已启动");
    println!("监听地址: 0.0.0.0:{port}");
    if addresses.is_empty() {
        println!("本机访问: http://127.0.0.1:{port}");
    } else {
        for ip in &addresses {
            println!("局域网访问: http://{ip}:{port}");
        }
        println!("本机访问: http://127.0.0.1:{port}");
    }
    if let Some(is_admin) = elevated {
        if is_admin {
            println!("管理员权限: 已获取");
        } else {
            println!("管理员权限: 未获取（可能无法控制任务管理器等管理员窗口）");
        }
    }
    println!("默认所有采集/共享功能均已关闭，请在网页中按需开启。");
    let _ = std::io::stdout().flush();

    if let Err(err) = axum::serve(listener, app).await {
        eprintln!("服务异常退出: {err}");
    }
}
