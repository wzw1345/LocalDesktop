use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use axum::body::Bytes;

use crate::screen;
use crate::state::{AppState, ScreenEvent, VideoCaps, VideoInit};

const TARGET_FPS: u32 = 15;
const MAX_WIDTH: u32 = 1600;

#[derive(Clone, Copy, Debug)]
enum EncoderKind {
    Vp9Nvenc,
    Vp9Qsv,
    Vp9Vaapi,
    VpxVp9,
}

#[derive(Clone, Debug)]
struct EncoderChoice {
    name: &'static str,
    hardware: bool,
    kind: EncoderKind,
    vaapi_device: Option<String>,
}

static FFMPEG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static ENCODER_CACHE: Mutex<Option<EncoderChoice>> = Mutex::new(None);

pub fn ffmpeg_path() -> Option<PathBuf> {
    FFMPEG_PATH
        .get_or_init(|| {
            if let Ok(custom) = std::env::var("LOCALDESKTOP_FFMPEG") {
                let path = PathBuf::from(custom);
                if path.exists() {
                    return Some(path);
                }
            }
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    let name = if cfg!(windows) {
                        "ffmpeg.exe"
                    } else {
                        "ffmpeg"
                    };
                    let candidate = dir.join(name);
                    if candidate.exists() {
                        return Some(candidate);
                    }
                }
            }
            let ok = Command::new("ffmpeg")
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if ok {
                Some(PathBuf::from("ffmpeg"))
            } else {
                None
            }
        })
        .clone()
}

#[cfg(target_os = "linux")]
fn find_vaapi_devices() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("renderD") {
                Some(format!("/dev/dri/{name}"))
            } else {
                None
            }
        })
        .collect();
    nodes.sort();
    nodes
}

#[cfg(not(target_os = "linux"))]
fn find_vaapi_devices() -> Vec<String> {
    Vec::new()
}

fn vp9_candidates() -> Vec<EncoderChoice> {
    let mut list = Vec::new();

    if cfg!(target_os = "windows") || cfg!(target_os = "linux") {
        // NVIDIA / Intel 硬件 VP9 编码
        list.push(EncoderChoice {
            name: "vp9_nvenc",
            hardware: true,
            kind: EncoderKind::Vp9Nvenc,
            vaapi_device: None,
        });
        list.push(EncoderChoice {
            name: "vp9_qsv",
            hardware: true,
            kind: EncoderKind::Vp9Qsv,
            vaapi_device: None,
        });
    }
    if cfg!(target_os = "linux") {
        // AMD / Intel 硬件 VP9 编码
        for device in find_vaapi_devices() {
            list.push(EncoderChoice {
                name: "vp9_vaapi",
                hardware: true,
                kind: EncoderKind::Vp9Vaapi,
                vaapi_device: Some(device),
            });
        }
    }

    // 软件 VP9 编码
    list.push(EncoderChoice {
        name: "libvpx-vp9",
        hardware: false,
        kind: EncoderKind::VpxVp9,
        vaapi_device: None,
    });
    list
}

fn output_dims(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (2, 2);
    }
    let mut out_w = width.min(MAX_WIDTH);
    out_w -= out_w % 2;
    let mut out_h = ((height as u64 * out_w as u64) / width as u64) as u32;
    out_h -= out_h % 2;
    (out_w.max(2), out_h.max(2))
}

fn input_and_encoder_args(
    choice: &EncoderChoice,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    fps: u32,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    if let Some(device) = &choice.vaapi_device {
        args.extend([
            "-init_hw_device".into(),
            format!("vaapi=va:{device}"),
            "-filter_hw_device".into(),
            "va".into(),
        ]);
    }
    args.extend([
        "-fflags".into(),
        "+genpts".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgb24".into(),
        "-s".into(),
        format!("{in_w}x{in_h}"),
        "-r".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ]);

    let scale = format!("scale={out_w}:{out_h}:flags=fast_bilinear");
    let filter = match choice.kind {
        EncoderKind::Vp9Vaapi => format!("{scale},format=nv12,hwupload"),
        EncoderKind::Vp9Qsv => format!("{scale},format=nv12"),
        _ => format!("{scale},format=yuv420p"),
    };
    args.extend(["-vf".into(), filter]);

    match choice.kind {
        EncoderKind::Vp9Nvenc => args.extend([
            "-c:v".into(),
            "vp9_nvenc".into(),
            "-preset".into(),
            "p1".into(),
            "-b:v".into(),
            "3M".into(),
            "-maxrate".into(),
            "5M".into(),
            "-bufsize".into(),
            "2M".into(),
            "-g".into(),
            "15".into(),
        ]),
        EncoderKind::Vp9Qsv => args.extend([
            "-c:v".into(),
            "vp9_qsv".into(),
            "-preset".into(),
            "veryfast".into(),
            "-b:v".into(),
            "3M".into(),
            "-maxrate".into(),
            "5M".into(),
            "-bufsize".into(),
            "2M".into(),
            "-g".into(),
            "15".into(),
        ]),
        EncoderKind::Vp9Vaapi => args.extend([
            "-c:v".into(),
            "vp9_vaapi".into(),
            "-b:v".into(),
            "3M".into(),
            "-maxrate".into(),
            "5M".into(),
            "-bufsize".into(),
            "2M".into(),
            "-g".into(),
            "15".into(),
        ]),
        EncoderKind::VpxVp9 => args.extend([
            "-c:v".into(),
            "libvpx-vp9".into(),
            "-deadline".into(),
            "realtime".into(),
            "-cpu-used".into(),
            "8".into(),
            "-row-mt".into(),
            "1".into(),
            "-lag-in-frames".into(),
            "0".into(),
            "-auto-alt-ref".into(),
            "0".into(),
            "-b:v".into(),
            "3M".into(),
            "-maxrate".into(),
            "5M".into(),
            "-bufsize".into(),
            "2M".into(),
            "-g".into(),
            "15".into(),
            "-keyint_min".into(),
            "15".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]),
    }
    args
}

fn probe_args(choice: &EncoderChoice, width: u32, height: u32) -> Vec<String> {
    let mut args = input_and_encoder_args(choice, width, height, width, height, 10);
    args.extend([
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    args
}

fn real_args(
    choice: &EncoderChoice,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
) -> Vec<String> {
    let mut args = input_and_encoder_args(choice, in_w, in_h, out_w, out_h, TARGET_FPS);
    args.extend([
        "-an".into(),
        "-f".into(),
        "webm".into(),
        "-live".into(),
        "1".into(),
        "-cluster_time_limit".into(),
        "200".into(),
        "-flush_packets".into(),
        "1".into(),
        "pipe:1".into(),
    ]);
    args
}

fn probe_encoder(ffmpeg: &PathBuf, choice: &EncoderChoice, width: u32, height: u32) -> bool {
    let Ok(mut child) = Command::new(ffmpeg)
        .args(probe_args(choice, width, height))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let frame = vec![0u8; (width as usize) * (height as usize) * 3];
            let _ = stdin.write_all(&frame);
            let _ = stdin.flush();
        });
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                return false;
            }
        }
    }
}

fn select_encoder(ffmpeg: &PathBuf, width: u32, height: u32, caps: VideoCaps) -> Result<EncoderChoice> {
    if !caps.vp9 {
        return Err(anyhow!("浏览器不支持 VP9 视频解码"));
    }
    if let Ok(guard) = ENCODER_CACHE.lock() {
        if let Some(choice) = guard.as_ref() {
            return Ok(choice.clone());
        }
    }

    for choice in vp9_candidates() {
        if probe_encoder(ffmpeg, &choice, width, height) {
            eprintln!(
                "[video] 选择 VP9 编码器: {}（{}）",
                choice.name,
                if choice.hardware { "硬件编码" } else { "软件编码" }
            );
            if let Ok(mut guard) = ENCODER_CACHE.lock() {
                *guard = Some(choice.clone());
            }
            return Ok(choice);
        }
    }

    Err(anyhow!(
        "未找到可用的 VP9 编码器，请确认 ffmpeg 支持 vp9_nvenc/vp9_qsv/vp9_vaapi 或 libvpx-vp9"
    ))
}

fn is_active(state: &AppState) -> bool {
    state
        .share_enabled
        .load(std::sync::atomic::Ordering::Relaxed)
        && state.screen_tx.receiver_count() > 0
        && !state.force_jpeg.load(std::sync::atomic::Ordering::Relaxed)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn read_webm_stream(
    mut stdout: impl Read,
    state: Arc<AppState>,
    choice: EncoderChoice,
    width: u32,
    height: u32,
) {
    const CLUSTER_ID: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];
    let mut header_buf = Vec::new();
    let mut header_sent = false;
    let mut buf = vec![0u8; 32768];

    loop {
        let n = match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if !header_sent {
            header_buf.extend_from_slice(&buf[..n]);
            if let Some(pos) = find_subslice(&header_buf, &CLUSTER_ID) {
                let header = header_buf[..pos].to_vec();
                let rest = header_buf[pos..].to_vec();
                let init = VideoInit {
                    codec: "vp9".into(),
                    mime: "video/webm; codecs=\"vp9\"".into(),
                    encoder: choice.name.to_string(),
                    hardware: choice.hardware,
                    width,
                    height,
                    init: Bytes::from(header),
                };
                if let Ok(mut guard) = state.video_init.write() {
                    *guard = Some(init.clone());
                }
                let _ = state.screen_tx.send(ScreenEvent::VideoInit(init));
                header_sent = true;
                if !rest.is_empty() {
                    let _ = state
                        .screen_tx
                        .send(ScreenEvent::VideoSegment(Bytes::from(rest)));
                }
                header_buf.clear();
            } else if header_buf.len() > 1024 * 1024 {
                header_buf.clear();
            }
        } else {
            let _ = state
                .screen_tx
                .send(ScreenEvent::VideoSegment(Bytes::from(buf[..n].to_vec())));
        }
    }
}

fn wait_child_timeout(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                return;
            }
        }
    }
}

pub fn run_session(state: Arc<AppState>) -> Result<()> {
    let ffmpeg = ffmpeg_path().ok_or_else(|| anyhow!("未找到 ffmpeg"))?;
    let first = screen::capture_rgb().context("初始截屏失败")?;
    if first.width == 0 || first.height == 0 {
        return Err(anyhow!("无效的屏幕尺寸"));
    }
    let in_w = first.width;
    let in_h = first.height;
    let (out_w, out_h) = output_dims(in_w, in_h);
    let caps = state
        .video_caps
        .read()
        .ok()
        .map(|guard| *guard)
        .unwrap_or_default();
    let choice = select_encoder(&ffmpeg, out_w, out_h, caps)?;

    let mut child = Command::new(&ffmpeg)
        .args(real_args(&choice, in_w, in_h, out_w, out_h))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("启动 ffmpeg 失败")?;

    let mut stdin = child.stdin.take().context("无法获取 ffmpeg 标准输入")?;
    let stdout = child.stdout.take().context("无法获取 ffmpeg 标准输出")?;
    let stderr = child.stderr.take();

    let reader_state = state.clone();
    let reader_choice = choice.clone();
    let reader_handle = std::thread::spawn(move || {
        read_webm_stream(stdout, reader_state, reader_choice, out_w, out_h);
    });

    let stderr_handle = std::thread::spawn(move || {
        if let Some(stderr) = stderr {
            use std::io::{BufRead, BufReader};
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    eprintln!("[ffmpeg] {line}");
                }
            }
        }
    });

    let mut first_frame = Some(first);
    let frame_dur = Duration::from_micros(1_000_000 / TARGET_FPS as u64);
    let mut next_frame = Instant::now();
    let mut write_error: Option<anyhow::Error> = None;

    loop {
        if !is_active(&state) {
            break;
        }
        let current_caps = state
            .video_caps
            .read()
            .ok()
            .map(|guard| *guard)
            .unwrap_or_default();
        if !current_caps.vp9 {
            break;
        }

        let now = Instant::now();
        if next_frame > now {
            std::thread::sleep(next_frame - now);
        }

        let frame = match first_frame.take() {
            Some(frame) => frame,
            None => match screen::capture_rgb() {
                Ok(frame) => frame,
                Err(err) => {
                    write_error = Some(err.context("截屏失败"));
                    break;
                }
            },
        };

        // 分辨率变化时结束本次编码会话，由外层以新尺寸重新启动
        if frame.width != in_w || frame.height != in_h {
            break;
        }

        if let Ok(mut guard) = state.screen_bounds.write() {
            *guard = Some(frame.bounds);
        }

        if let Err(err) = stdin.write_all(&frame.rgb).and_then(|_| stdin.flush()) {
            write_error = Some(anyhow!("写入 ffmpeg 失败: {err}"));
            break;
        }

        next_frame += frame_dur;
        if next_frame < Instant::now() {
            next_frame = Instant::now();
        }
    }

    drop(stdin);
    wait_child_timeout(&mut child, Duration::from_secs(2));
    let _ = reader_handle.join();
    let _ = stderr_handle.join();

    if let Ok(mut guard) = state.video_init.write() {
        *guard = None;
    }

    if let Some(err) = write_error {
        if is_active(&state) {
            return Err(err);
        }
    }
    Ok(())
}
