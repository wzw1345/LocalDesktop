/// Windows 权限提升支持。
///
/// Windows 的任务管理器等系统窗口以管理员权限运行，普通权限进程发送的
/// 鼠标/键盘事件会被 UIPI（用户界面特权隔离）拦截。因此启动时尝试以
/// 管理员身份重新拉起自身；用户拒绝 UAC 时仍以普通权限继续运行。
#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn is_elevated() -> bool {
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elevation: TOKEN_ELEVATION = std::mem::zeroed();
            let mut returned = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                &mut elevation as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            );
            CloseHandle(token);
            ok != 0 && elevation.TokenIsElevated != 0
        }
    }

    fn quote_arg(arg: &OsStr) -> String {
        let value = arg.to_string_lossy();
        if value.is_empty() {
            return "\"\"".to_string();
        }
        if !value.contains([' ', '\t', '"']) {
            return value.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for ch in value.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    if backslashes > 0 {
                        out.push_str(&"\\".repeat(backslashes));
                        backslashes = 0;
                    }
                    out.push(ch);
                }
            }
        }
        if backslashes > 0 {
            out.push_str(&"\\".repeat(backslashes * 2));
        }
        out.push('"');
        out
    }

    pub fn relaunch_elevated() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|err| format!("无法获取程序路径: {err}"))?;

        let mut params: Vec<String> = Vec::new();
        for arg in std::env::args_os().skip(1) {
            if arg.to_string_lossy() == "--no-elevate" {
                continue;
            }
            params.push(quote_arg(&arg));
        }
        params.push("--no-elevate".to_string());
        let params = params.join(" ");

        let operation = wide(OsStr::new("runas"));
        let file = wide(exe.as_os_str());
        let params_w = wide(OsStr::new(&params));

        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                params_w.as_ptr(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(format!("管理员权限请求失败或已取消（错误码 {code}）"))
        }
    }
}

/// Windows 下若未提权则尝试以管理员身份重新启动；成功拉起新进程后当前进程退出
pub fn ensure_elevated() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        if imp::is_elevated() {
            return Some(true);
        }

        let skip = std::env::args_os()
            .any(|arg| arg.to_string_lossy() == "--no-elevate")
            || std::env::var_os("LOCALDESKTOP_NO_ELEVATE").is_some();
        if skip {
            return Some(false);
        }

        println!("正在请求管理员权限（用于控制任务管理器等管理员窗口）...");
        match imp::relaunch_elevated() {
            Ok(()) => {
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!(
                    "[elevate] {err}；将以普通权限继续运行，可能无法控制任务管理器等管理员窗口。"
                );
                Some(false)
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}
