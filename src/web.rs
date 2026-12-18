use std::sync::Arc;
use std::collections::HashMap;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use crate::screen;
use crate::state::{
    AppState, FeatureFlags, InputCommand, MouseButton, RemoteKey, ScreenEvent, ShortcutAction,
    StatusResponse, VideoCaps, VideoInit,
};

const INDEX_HTML: &str = include_str!("../static/index.html");
const LICENSE_TEXT: &str = include_str!("../LICENSE");
const THIRD_PARTY_LICENSES_TEXT: &str = include_str!("../THIRD_PARTY_LICENSES.txt");

fn build_status(state: &AppState) -> StatusResponse {
    let screen = state.screen_bounds.read().ok().and_then(|guard| *guard);
    StatusResponse {
        port: state.port,
        platform: std::env::consts::OS,
        addresses: state.addresses.clone(),
        features: FeatureFlags {
            system: state.system_enabled.load(Ordering::Relaxed),
            processes: state.processes_enabled.load(Ordering::Relaxed),
            share: state.share_enabled.load(Ordering::Relaxed),
        },
        screen,
        mouse_available: match state.input_state.load(Ordering::Relaxed) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        },
        elevated: state.elevated,
    }
}

pub async fn index() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(INDEX_HTML))
        .unwrap()
}

pub async fn license() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(LICENSE_TEXT))
        .unwrap()
}

pub async fn third_party_licenses() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(THIRD_PARTY_LICENSES_TEXT))
        .unwrap()
}

pub async fn favicon() -> StatusCode {
    StatusCode::NO_CONTENT
}

pub async fn get_status(State(state): State<Arc<AppState>>) -> Response {
    Json(build_status(&state)).into_response()
}

#[derive(Deserialize)]
pub struct FeatureToggle {
    pub enabled: bool,
}

pub async fn set_feature(
    Path(feature): Path<String>,
    State(state): State<Arc<AppState>>,
    Json(body): Json<FeatureToggle>,
) -> Response {
    let enabled = body.enabled;
    match feature.as_str() {
        "system" => {
            state.system_enabled.store(enabled, Ordering::Relaxed);
            if !enabled {
                if let Ok(mut guard) = state.system.write() {
                    *guard = None;
                }
            }
        }
        "processes" => {
            state.processes_enabled.store(enabled, Ordering::Relaxed);
            if !enabled {
                if let Ok(mut guard) = state.processes.write() {
                    *guard = None;
                }
            }
        }
        "share" => {
            state.share_enabled.store(enabled, Ordering::Relaxed);
            if !enabled {
                state.force_jpeg.store(false, Ordering::Relaxed);
            }
        }
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("未知功能: {feature}") })),
            )
                .into_response();
        }
    }
    Json(build_status(&state)).into_response()
}

pub async fn get_system(State(state): State<Arc<AppState>>) -> Response {
    let data = state.system.read().ok().and_then(|guard| guard.clone());
    Json(data).into_response()
}

pub async fn get_processes(State(state): State<Arc<AppState>>) -> Response {
    let data = state.processes.read().ok().and_then(|guard| guard.clone());
    Json(data).into_response()
}

pub async fn get_screenshot(State(state): State<Arc<AppState>>) -> Response {
    let result = tokio::task::spawn_blocking(|| screen::capture_jpeg(None, 82)).await;
    match result {
        Ok(Ok(capture)) => {
            if let Ok(mut guard) = state.screen_bounds.write() {
                *guard = Some(capture.bounds);
            }
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "image/jpeg")
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(capture.jpeg))
                .unwrap()
        }
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{err:#}") })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("截屏任务异常: {err}") })),
        )
            .into_response(),
    }
}

pub async fn ws_screen(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caps = VideoCaps {
        vp9: query.get("vp9").map(|v| v != "0").unwrap_or(true),
    };
    if let Ok(mut guard) = state.video_caps.write() {
        *guard = caps;
    }
    if caps.vp9 {
        // 没有其他在线客户端时，允许重新尝试视频模式
        if state.screen_tx.receiver_count() == 0 {
            state.force_jpeg.store(false, Ordering::Relaxed);
        }
    } else {
        state.force_jpeg.store(true, Ordering::Relaxed);
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

fn video_init_text(init: &VideoInit) -> String {
    json!({
        "type": "video-init",
        "codec": init.codec,
        "mime": init.mime,
        "encoder": init.encoder,
        "hardware": init.hardware,
        "width": init.width,
        "height": init.height,
    })
    .to_string()
}

fn tagged_binary(tag: u8, bytes: &[u8]) -> Message {
    let mut buf = Vec::with_capacity(1 + bytes.len());
    buf.push(tag);
    buf.extend_from_slice(bytes);
    Message::Binary(buf.into())
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.screen_tx.subscribe();

    let info = json!({
        "type": "info",
        "screen": state.screen_bounds.read().ok().and_then(|guard| *guard),
        "features": {
            "share": state.share_enabled.load(Ordering::Relaxed),
        }
    });
    if sender
        .send(Message::Text(info.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    if state.force_jpeg.load(Ordering::Relaxed) {
        let fallback = json!({
            "type": "video-fallback",
            "message": "当前浏览器不支持 VP9 视频解码，已自动切换为 JPEG 画面模式"
        })
        .to_string();
        if sender.send(Message::Text(fallback.into())).await.is_err() {
            return;
        }
    }

    // 新连接若已有视频流，立即补发初始化信息与初始化段（仅当当前浏览器支持该编码）
    let caps = state
        .video_caps
        .read()
        .ok()
        .map(|guard| *guard)
        .unwrap_or_default();
    let cached_init = if state.force_jpeg.load(Ordering::Relaxed) {
        None
    } else {
        state
            .video_init
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .filter(|init| init.codec == "vp9" && caps.vp9)
    };
    if let Some(init) = cached_init {
        if sender
            .send(Message::Text(video_init_text(&init).into()))
            .await
            .is_err()
        {
            return;
        }
        if sender
            .send(tagged_binary(0x01, &init.init))
            .await
            .is_err()
        {
            return;
        }
    }

    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Ok(ScreenEvent::Frame(bytes)) => {
                        if sender.send(tagged_binary(0x00, &bytes)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ScreenEvent::VideoInit(init)) => {
                        if sender.send(Message::Text(video_init_text(&init).into())).await.is_err() {
                            break;
                        }
                        if sender.send(tagged_binary(0x01, &init.init)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ScreenEvent::VideoSegment(bytes)) => {
                        if sender.send(tagged_binary(0x02, &bytes)).await.is_err() {
                            break;
                        }
                    }
                    Ok(ScreenEvent::Error(message)) => {
                        let text = json!({ "type": "error", "message": message }).to_string();
                        if sender.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => handle_client_message(&state, text.as_str()),
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct ClientMessage {
    #[serde(rename = "type")]
    kind: String,
    action: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    button: Option<String>,
    #[serde(rename = "deltaY")]
    delta_y: Option<f64>,
    text: Option<String>,
    key: Option<String>,
    name: Option<String>,
}

fn map_coords(state: &AppState, nx: f64, ny: f64) -> Option<(i32, i32)> {
    let guard = state.screen_bounds.read().ok()?;
    let bounds = (*guard)?;
    if bounds.width == 0 || bounds.height == 0 {
        return None;
    }
    let nx = nx.clamp(0.0, 1.0);
    let ny = ny.clamp(0.0, 1.0);
    let x = bounds.x as f64 + nx * (bounds.width.saturating_sub(1)) as f64;
    let y = bounds.y as f64 + ny * (bounds.height.saturating_sub(1)) as f64;
    Some((x.round() as i32, y.round() as i32))
}

fn parse_remote_key(name: &str) -> Option<RemoteKey> {
    Some(match name {
        "Backspace" => RemoteKey::Backspace,
        "Delete" => RemoteKey::Delete,
        "Enter" | "Return" => RemoteKey::Return,
        "Tab" => RemoteKey::Tab,
        "Escape" | "Esc" => RemoteKey::Escape,
        "ArrowLeft" | "Left" => RemoteKey::LeftArrow,
        "ArrowRight" | "Right" => RemoteKey::RightArrow,
        "ArrowUp" | "Up" => RemoteKey::UpArrow,
        "ArrowDown" | "Down" => RemoteKey::DownArrow,
        "Home" => RemoteKey::Home,
        "End" => RemoteKey::End,
        "PageUp" => RemoteKey::PageUp,
        "PageDown" => RemoteKey::PageDown,
        "Space" => RemoteKey::Space,
        _ => return None,
    })
}

fn handle_client_message(state: &AppState, text: &str) {
    let Ok(msg) = serde_json::from_str::<ClientMessage>(text) else {
        return;
    };

    match msg.kind.as_str() {
        "mouse" => handle_mouse_message(state, &msg),
        "text" => {
            if !state.share_enabled.load(Ordering::Relaxed) {
                return;
            }
            let Some(text) = msg.text else {
                return;
            };
            if text.is_empty() {
                return;
            }
            // 限制单次发送长度，避免异常长文本占用输入线程
            let limited: String = text.chars().take(4096).collect();
            let _ = state.input_tx.send(InputCommand::Text(limited));
        }
        "key" => {
            if !state.share_enabled.load(Ordering::Relaxed) {
                return;
            }
            let Some(key) = msg.key.as_deref().and_then(parse_remote_key) else {
                return;
            };
            let _ = state.input_tx.send(InputCommand::Key(key));
        }
        "shortcut" => {
            if !state.share_enabled.load(Ordering::Relaxed) {
                return;
            }
            let action = match msg.name.as_deref() {
                Some("copy") => ShortcutAction::Copy,
                Some("paste") => ShortcutAction::Paste,
                Some("cut") => ShortcutAction::Cut,
                Some("select_all") => ShortcutAction::SelectAll,
                _ => return,
            };
            let _ = state.input_tx.send(InputCommand::Shortcut(action));
        }
        "video-unsupported" => {
            state.force_jpeg.store(true, Ordering::Relaxed);
        }
        _ => {}
    }
}

fn handle_mouse_message(state: &AppState, msg: &ClientMessage) {
    if !state.share_enabled.load(Ordering::Relaxed) {
        return;
    }

    let action = msg.action.as_deref().unwrap_or("");
    let Some((x, y)) = map_coords(state, msg.x.unwrap_or(0.5), msg.y.unwrap_or(0.5)) else {
        return;
    };

    let button = match msg.button.as_deref().unwrap_or("left") {
        "right" => MouseButton::Right,
        "middle" => MouseButton::Middle,
        _ => MouseButton::Left,
    };

    let command = match action {
        "move" => InputCommand::Move { x, y },
        "down" => InputCommand::Button {
            button,
            pressed: true,
            x,
            y,
        },
        "up" => InputCommand::Button {
            button,
            pressed: false,
            x,
            y,
        },
        "click" => InputCommand::Click { button, x, y },
        "scroll" => {
            let dy = msg.delta_y.unwrap_or(0.0);
            if dy == 0.0 {
                return;
            }
            let lines = (dy.abs() / 100.0).round().max(1.0) as i32;
            let delta = if dy > 0.0 { lines } else { -lines };
            InputCommand::Scroll { delta, x, y }
        }
        _ => return,
    };

    let _ = state.input_tx.send(command);
}
