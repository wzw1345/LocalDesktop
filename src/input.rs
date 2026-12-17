use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;

use enigo::{
    Axis, Button, Coordinate, Direction, Enigo, InputResult, Key, Keyboard, Mouse, Settings,
};

use crate::state::{AppState, InputCommand, MouseButton, RemoteKey, ShortcutAction};

fn map_button(button: MouseButton) -> Button {
    match button {
        MouseButton::Left => Button::Left,
        MouseButton::Middle => Button::Middle,
        MouseButton::Right => Button::Right,
    }
}

fn map_key(key: RemoteKey) -> Key {
    match key {
        RemoteKey::Backspace => Key::Backspace,
        RemoteKey::Delete => Key::Delete,
        RemoteKey::Return => Key::Return,
        RemoteKey::Tab => Key::Tab,
        RemoteKey::Escape => Key::Escape,
        RemoteKey::LeftArrow => Key::LeftArrow,
        RemoteKey::RightArrow => Key::RightArrow,
        RemoteKey::UpArrow => Key::UpArrow,
        RemoteKey::DownArrow => Key::DownArrow,
        RemoteKey::Home => Key::Home,
        RemoteKey::End => Key::End,
        RemoteKey::PageUp => Key::PageUp,
        RemoteKey::PageDown => Key::PageDown,
        RemoteKey::Space => Key::Space,
    }
}

fn with_ctrl(enigo: &mut Enigo, key: Key) -> InputResult<()> {
    enigo.key(Key::Control, Direction::Press)?;
    let result = enigo.key(key, Direction::Click);
    let release = enigo.key(Key::Control, Direction::Release);
    result.and(release)
}

fn type_text(enigo: &mut Enigo, text: &str) -> InputResult<()> {
    let mut lines = text.split('\n');
    if let Some(first) = lines.next() {
        enigo.text(first.strip_suffix('\r').unwrap_or(first))?;
    }
    for line in lines {
        enigo.key(Key::Return, Direction::Click)?;
        let line = line.strip_suffix('\r').unwrap_or(line);
        enigo.text(line)?;
    }
    Ok(())
}

/// 独立线程执行远程鼠标与键盘事件，按需初始化 enigo（未使用时几乎不占用资源）
pub fn spawn_input_thread(state: Arc<AppState>, rx: Receiver<InputCommand>) {
    std::thread::spawn(move || {
        let mut enigo: Option<Enigo> = None;

        while let Ok(cmd) = rx.recv() {
            if enigo.is_none() {
                let mut settings = Settings::default();
                settings.linux_delay = 6;
                match Enigo::new(&settings) {
                    Ok(instance) => {
                        enigo = Some(instance);
                        state.input_state.store(1, Ordering::Relaxed);
                    }
                    Err(err) => {
                        state.input_state.store(2, Ordering::Relaxed);
                        eprintln!("[input] 初始化远程控制失败: {err}");
                        continue;
                    }
                }
            }

            let Some(enigo) = enigo.as_mut() else {
                continue;
            };

            let result = match cmd {
                InputCommand::Move { x, y } => enigo.move_mouse(x, y, Coordinate::Abs),
                InputCommand::Button {
                    button,
                    pressed,
                    x,
                    y,
                } => {
                    let direction = if pressed {
                        Direction::Press
                    } else {
                        Direction::Release
                    };
                    enigo
                        .move_mouse(x, y, Coordinate::Abs)
                        .and_then(|_| enigo.button(map_button(button), direction))
                }
                InputCommand::Click { button, x, y } => enigo
                    .move_mouse(x, y, Coordinate::Abs)
                    .and_then(|_| enigo.button(map_button(button), Direction::Click)),
                InputCommand::Scroll { delta, x, y } => enigo
                    .move_mouse(x, y, Coordinate::Abs)
                    .and_then(|_| enigo.scroll(delta, Axis::Vertical)),
                InputCommand::Text(text) => type_text(enigo, &text),
                InputCommand::Key(key) => enigo.key(map_key(key), Direction::Click),
                InputCommand::Shortcut(action) => match action {
                    ShortcutAction::Copy => with_ctrl(enigo, Key::Unicode('c')),
                    ShortcutAction::Paste => with_ctrl(enigo, Key::Unicode('v')),
                    ShortcutAction::Cut => with_ctrl(enigo, Key::Unicode('x')),
                    ShortcutAction::SelectAll => with_ctrl(enigo, Key::Unicode('a')),
                },
            };

            if let Err(err) = result {
                eprintln!("[input] 远程操作失败: {err}");
            }
        }
    });
}
