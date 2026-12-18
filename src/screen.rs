use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use axum::body::Bytes;
use image::codecs::jpeg::JpegEncoder;
use screenshots::Screen;

use crate::state::{AppState, ScreenBounds, ScreenEvent};
use crate::video;

static CAPTURE_LOCK: Mutex<()> = Mutex::new(());

pub struct CaptureResult {
    pub jpeg: Vec<u8>,
    pub bounds: ScreenBounds,
}

fn primary_screen() -> Result<Screen> {
    let screens = Screen::all().context("无法枚举显示器")?;
    if screens.is_empty() {
        return Err(anyhow!("未检测到可用显示器"));
    }
    let screen = screens
        .iter()
        .find(|s| s.display_info.is_primary)
        .unwrap_or(&screens[0]);
    Ok(*screen)
}

fn bounds_of(info: &screenshots::display_info::DisplayInfo) -> ScreenBounds {
    #[cfg(target_os = "windows")]
    {
        // Windows 下 enigo 使用逻辑坐标映射到全屏，保持与 display_info 逻辑尺寸一致
        ScreenBounds {
            x: info.x,
            y: info.y,
            width: info.width,
            height: info.height,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // Linux/Wayland 下鼠标坐标为屏幕物理像素坐标
        let scale = info.scale_factor.max(1.0);
        ScreenBounds {
            x: (info.x as f32 * scale) as i32,
            y: (info.y as f32 * scale) as i32,
            width: (info.width as f32 * scale) as u32,
            height: (info.height as f32 * scale) as u32,
        }
    }
}

pub fn screen_bounds() -> Result<ScreenBounds> {
    #[cfg(target_os = "linux")]
    {
        if let Ok((width, height)) = linux_x11::screen_size() {
            return Ok(ScreenBounds {
                x: 0,
                y: 0,
                width,
                height,
            });
        }
    }

    let screen = primary_screen()?;
    Ok(bounds_of(&screen.display_info))
}

fn encode_rgb_jpeg(
    rgb: &[u8],
    width: u32,
    height: u32,
    max_width: Option<u32>,
    quality: u8,
) -> Result<Vec<u8>> {
    let (out_w, out_h, data) = match max_width {
        Some(max_w) if width > max_w => {
            let new_h = ((height as u64 * max_w as u64) / width as u64).max(1) as u32;
            let img =
                image::RgbImage::from_raw(width, height, rgb.to_vec()).context("图像数据尺寸不匹配")?;
            let resized =
                image::imageops::resize(&img, max_w, new_h, image::imageops::FilterType::Triangle);
            (max_w, new_h, resized.into_raw())
        }
        _ => (width, height, rgb.to_vec()),
    };

    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, quality);
    encoder
        .encode(&data, out_w, out_h, image::ColorType::Rgb8)
        .context("JPEG 编码失败")?;
    Ok(jpeg)
}

/// 截取主屏幕并返回原始 RGB 数据
pub struct CaptureFrame {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub bounds: ScreenBounds,
}

pub fn capture_rgb() -> Result<CaptureFrame> {
    let _guard = CAPTURE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    #[cfg(target_os = "linux")]
    {
        match linux_x11::capture() {
            Ok(frame) => {
                return Ok(CaptureFrame {
                    rgb: frame.rgb,
                    width: frame.width,
                    height: frame.height,
                    bounds: ScreenBounds {
                        x: 0,
                        y: 0,
                        width: frame.width,
                        height: frame.height,
                    },
                });
            }
            Err(err) => {
                eprintln!("[screen] X11 截屏失败，尝试其他方式: {err:#}");
            }
        }
    }

    let screen = primary_screen()?;
    let bounds = bounds_of(&screen.display_info);
    let image = screen.capture().context("截取屏幕失败")?;
    let (width, height) = image.dimensions();
    let rgb = image::DynamicImage::ImageRgba8(image).to_rgb8();

    Ok(CaptureFrame {
        rgb: rgb.into_raw(),
        width,
        height,
        bounds,
    })
}

/// 截取屏幕并编码为 JPEG。`max_width` 用于屏幕共享时降低分辨率。
pub fn capture_jpeg(max_width: Option<u32>, quality: u8) -> Result<CaptureResult> {
    let frame = capture_rgb()?;
    let jpeg = encode_rgb_jpeg(
        &frame.rgb,
        frame.width,
        frame.height,
        max_width,
        quality,
    )?;
    Ok(CaptureResult {
        jpeg,
        bounds: frame.bounds,
    })
}

fn clear_video_init(state: &AppState) {
    if let Ok(mut guard) = state.video_init.write() {
        *guard = None;
    }
}

/// 屏幕共享推流循环：只有“共享开启”且“至少有一个网页订阅”时才会截屏，空闲时几乎零开销
pub async fn stream_loop(state: Arc<AppState>) {
    if video::ffmpeg_path().is_none() {
        eprintln!("[screen] 未找到 ffmpeg，屏幕共享回退到 JPEG 模式");
        jpeg_stream_loop(&state, false).await;
        return;
    }

    loop {
        let active = state
            .share_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
            && state.screen_tx.receiver_count() > 0;

        if !active {
            clear_video_init(&state);
            state
                .force_jpeg
                .store(false, std::sync::atomic::Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }

        if state
            .force_jpeg
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            clear_video_init(&state);
            jpeg_stream_loop(&state, true).await;
            continue;
        }

        let session_state = state.clone();
        let result = tokio::task::spawn_blocking(move || video::run_session(session_state)).await;

        match result {
            Ok(Ok(())) => {
                clear_video_init(&state);
            }
            Ok(Err(err)) => {
                let msg = format!("{err:#}");
                eprintln!("[video] 视频编码失败，回退 JPEG 模式: {msg}");
                clear_video_init(&state);
                state
                    .force_jpeg
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = state.screen_tx.send(ScreenEvent::Error(msg));
                jpeg_stream_loop(&state, true).await;
            }
            Err(err) => {
                let msg = format!("视频编码任务异常: {err}");
                eprintln!("[video] {msg}");
                clear_video_init(&state);
                state
                    .force_jpeg
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = state.screen_tx.send(ScreenEvent::Error(msg));
                jpeg_stream_loop(&state, true).await;
            }
        }
    }
}

/// JPEG 回退推流循环；`require_force` 为 true 时，浏览器重新支持视频后可退出回退
async fn jpeg_stream_loop(state: &Arc<AppState>, require_force: bool) {
    let mut last_error: Option<String> = None;

    loop {
        let active = state
            .share_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
            && state.screen_tx.receiver_count() > 0;

        if !active {
            clear_video_init(state);
            if require_force {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }

        if require_force
            && !state
                .force_jpeg
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }

        let result = tokio::task::spawn_blocking(|| capture_jpeg(Some(1600), 62)).await;

        match result {
            Ok(Ok(capture)) => {
                if let Ok(mut guard) = state.screen_bounds.write() {
                    *guard = Some(capture.bounds);
                }
                last_error = None;
                let _ = state
                    .screen_tx
                    .send(ScreenEvent::Frame(Bytes::from(capture.jpeg)));
            }
            Ok(Err(err)) => {
                let msg = format!("{err:#}");
                if last_error.as_deref() != Some(msg.as_str()) {
                    eprintln!("[screen] 截屏失败: {msg}");
                    last_error = Some(msg.clone());
                }
                let _ = state.screen_tx.send(ScreenEvent::Error(msg));
                tokio::time::sleep(Duration::from_millis(1000)).await;
                continue;
            }
            Err(err) => {
                let msg = format!("截屏任务异常: {err}");
                eprintln!("[screen] {msg}");
                let _ = state.screen_tx.send(ScreenEvent::Error(msg));
                tokio::time::sleep(Duration::from_millis(1000)).await;
                continue;
            }
        }

        // 目标约 5 FPS，兼顾流畅度与带宽/CPU 占用
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(target_os = "linux")]
mod linux_x11 {
    use std::os::raw::{c_char, c_int, c_uint};

    use anyhow::{Result, anyhow};
    use x11_dl::xlib::{self, Xlib};
    use x11_dl::xshm::{XShmSegmentInfo, Xext};

    pub struct Frame {
        pub rgb: Vec<u8>,
        pub width: u32,
        pub height: u32,
    }

    unsafe extern "C" fn ignore_x_error(
        _display: *mut xlib::Display,
        _event: *mut xlib::XErrorEvent,
    ) -> c_int {
        0
    }

    fn open_display(xlib: &Xlib) -> Result<*mut xlib::Display> {
        let display = unsafe { (xlib.XOpenDisplay)(std::ptr::null()) };
        if display.is_null() {
            return Err(anyhow!(
                "无法连接 X11 显示（DISPLAY={}）",
                std::env::var("DISPLAY").unwrap_or_else(|_| "未设置".to_string())
            ));
        }
        Ok(display)
    }

    pub fn screen_size() -> Result<(u32, u32)> {
        let xlib = Xlib::open().map_err(|e| anyhow!("无法加载 libX11: {e}"))?;
        let display = open_display(&xlib)?;
        let size = unsafe {
            let screen = (xlib.XDefaultScreen)(display);
            let width = (xlib.XDisplayWidth)(display, screen);
            let height = (xlib.XDisplayHeight)(display, screen);
            (xlib.XCloseDisplay)(display);
            (width, height)
        };
        if size.0 <= 0 || size.1 <= 0 {
            return Err(anyhow!("无效的屏幕尺寸: {}x{}", size.0, size.1));
        }
        Ok((size.0 as u32, size.1 as u32))
    }

    pub fn capture() -> Result<Frame> {
        let xlib = Xlib::open().map_err(|e| anyhow!("无法加载 libX11: {e}"))?;
        let xext = Xext::open().map_err(|e| anyhow!("无法加载 libXext: {e}"))?;
        let display = open_display(&xlib)?;

        let result = capture_with_display(&xlib, &xext, display);
        unsafe {
            (xlib.XCloseDisplay)(display);
        }
        result
    }

    fn capture_with_display(
        xlib: &Xlib,
        xext: &Xext,
        display: *mut xlib::Display,
    ) -> Result<Frame> {
        unsafe {
            let screen = (xlib.XDefaultScreen)(display);
            let root = (xlib.XDefaultRootWindow)(display);
            let width = (xlib.XDisplayWidth)(display, screen);
            let height = (xlib.XDisplayHeight)(display, screen);
            if width <= 0 || height <= 0 {
                return Err(anyhow!("显示器尺寸无效: {width}x{height}"));
            }
            let visual = (xlib.XDefaultVisual)(display, screen);
            let depth = (xlib.XDefaultDepth)(display, screen) as c_uint;

            if (xext.XShmQueryExtension)(display) == 0 {
                return Err(anyhow!("X 服务器不支持 MIT-SHM 扩展"));
            }

            let mut shm_info: XShmSegmentInfo = std::mem::zeroed();
            let image = (xext.XShmCreateImage)(
                display,
                visual,
                depth,
                xlib::ZPixmap,
                std::ptr::null_mut(),
                &mut shm_info,
                width as c_uint,
                height as c_uint,
            );
            if image.is_null() {
                return Err(anyhow!("XShmCreateImage 失败"));
            }

            let size = (*image).bytes_per_line as usize * (*image).height as usize;
            let shmid = libc::shmget(libc::IPC_PRIVATE, size, libc::IPC_CREAT | 0o600);
            if shmid < 0 {
                (xlib.XDestroyImage)(image);
                return Err(anyhow!("shmget 失败"));
            }

            let addr = libc::shmat(shmid, std::ptr::null(), 0);
            if addr == (-1isize) as *mut libc::c_void {
                libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
                (xlib.XDestroyImage)(image);
                return Err(anyhow!("shmat 失败"));
            }

            (*image).data = addr as *mut c_char;
            shm_info.shmid = shmid;
            shm_info.shmaddr = addr as *mut c_char;
            shm_info.readOnly = 0;

            if (xext.XShmAttach)(display, &mut shm_info) == 0 {
                libc::shmdt(addr);
                libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
                (xlib.XDestroyImage)(image);
                return Err(anyhow!("XShmAttach 失败"));
            }

            // 标记段在分离后自动释放
            libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());

            let old_handler = (xlib.XSetErrorHandler)(Some(ignore_x_error));
            let ok = (xext.XShmGetImage)(display, root, image, 0, 0, !0u32 as c_uint);
            (xlib.XSetErrorHandler)(old_handler);

            let result = if ok == 0 {
                Err(anyhow!("XShmGetImage 失败"))
            } else {
                convert_image(&*image)
            };

            (xext.XShmDetach)(display, &mut shm_info);
            libc::shmdt(addr);
            (xlib.XDestroyImage)(image);

            result
        }
    }

    fn convert_image(image: &xlib::XImage) -> Result<Frame> {
        let width = image.width as usize;
        let height = image.height as usize;
        if width == 0 || height == 0 {
            return Err(anyhow!("无效的屏幕图像尺寸"));
        }
        let bpp = image.bits_per_pixel;
        let bytes_per_pixel = (bpp / 8) as usize;
        if bytes_per_pixel != 3 && bytes_per_pixel != 4 {
            return Err(anyhow!("不支持的屏幕色深: {bpp} bpp"));
        }

        let stride = image.bytes_per_line as usize;
        let data = unsafe { std::slice::from_raw_parts(image.data as *const u8, stride * height) };
        let mut rgb = vec![0u8; width * height * 3];

        let red_mask = image.red_mask as u32;
        let green_mask = image.green_mask as u32;
        let blue_mask = image.blue_mask as u32;
        let little_endian = image.byte_order == xlib::LSBFirst;

        // 常见格式快速路径：32 位小端 BGRA
        let is_bgra = bytes_per_pixel == 4
            && little_endian
            && red_mask == 0x00FF_0000
            && green_mask == 0x0000_FF00
            && blue_mask == 0x0000_00FF;
        if is_bgra {
            for y in 0..height {
                let row = &data[y * stride..y * stride + width * 4];
                let out_row = &mut rgb[y * width * 3..(y + 1) * width * 3];
                for x in 0..width {
                    let i = x * 4;
                    let o = x * 3;
                    out_row[o] = row[i + 2];
                    out_row[o + 1] = row[i + 1];
                    out_row[o + 2] = row[i];
                }
            }
            return Ok(Frame {
                rgb,
                width: width as u32,
                height: height as u32,
            });
        }

        let channel = |mask: u32| -> (u32, u32) {
            if mask == 0 {
                (0, 0)
            } else {
                let shift = mask.trailing_zeros();
                (shift, mask >> shift)
            }
        };
        let (r_shift, r_max) = channel(red_mask);
        let (g_shift, g_max) = channel(green_mask);
        let (b_shift, b_max) = channel(blue_mask);
        let extract = |pixel: u32, shift: u32, max: u32| -> u8 {
            if max == 0 {
                0
            } else {
                let value = (pixel >> shift) & max;
                ((value as u64 * 255 + (max as u64 / 2)) / max as u64) as u8
            }
        };

        for y in 0..height {
            let row = &data[y * stride..y * stride + width * bytes_per_pixel];
            for x in 0..width {
                let idx = x * bytes_per_pixel;
                let pixel = if little_endian {
                    if bytes_per_pixel == 4 {
                        u32::from_le_bytes([row[idx], row[idx + 1], row[idx + 2], row[idx + 3]])
                    } else {
                        (row[idx] as u32)
                            | ((row[idx + 1] as u32) << 8)
                            | ((row[idx + 2] as u32) << 16)
                    }
                } else if bytes_per_pixel == 4 {
                    u32::from_be_bytes([row[idx], row[idx + 1], row[idx + 2], row[idx + 3]])
                } else {
                    ((row[idx] as u32) << 16)
                        | ((row[idx + 1] as u32) << 8)
                        | (row[idx + 2] as u32)
                };
                let out = (y * width + x) * 3;
                rgb[out] = extract(pixel, r_shift, r_max);
                rgb[out + 1] = extract(pixel, g_shift, g_max);
                rgb[out + 2] = extract(pixel, b_shift, b_max);
            }
        }

        Ok(Frame {
            rgb,
            width: width as u32,
            height: height as u32,
        })
    }
}
