//! Shell 操作：打开文件夹、启动训练器（仅此处经 runas 提权，主进程永不提权）、
//! 白名单 URL 打开（复用 tm-core 的 pf.* 白名单逻辑，https-only）、
//! 文件夹选择对话框（C# ChangeDir 的 FolderBrowserDialog → SHBrowseForFolderW）。
use std::sync::Mutex;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;

fn exec(verb: &str, target: &str) -> Result<(), String> {
    let v = HSTRING::from(verb);
    let t = HSTRING::from(target);
    let empty = HSTRING::new();
    let rc = unsafe {
        ShellExecuteW(
            None,
            &v,
            &t,
            &empty,
            &empty,
            SW_SHOW,
        )
    };
    if rc.0 as isize <= 32 {
        Err(format!("ShellExecuteW({verb}) 失败: code {}", rc.0 as isize))
    } else {
        Ok(())
    }
}

/// 打开 URL —— 仅允许 tm-core 白名单（flingtrainer.com / steampowered.com，https）。
pub fn open_url(url: &str) -> Result<(), String> {
    if !tm_core::plugin_api::is_whitelisted_url(url) {
        return Err(format!("URL 不在白名单内: {url}"));
    }
    exec("open", url)
}

/// 在资源管理器中打开文件夹。
pub fn open_folder(path: &str) -> Result<(), String> {
    exec("explore", path)
}

/// 在资源管理器中定位并选中文件（C# OpenFolder 4095：explorer.exe /select,"path"）。
pub fn select_in_explorer(path: &str) -> Result<(), String> {
    let v = HSTRING::from("open");
    let t = HSTRING::from("explorer.exe");
    let a = HSTRING::from(format!("/select,\"{path}\""));
    let empty = HSTRING::new();
    let rc = unsafe {
        ShellExecuteW(None, &v, &t, &a, &empty, SW_SHOW)
    };
    if rc.0 as isize <= 32 {
        Err(format!("ShellExecuteW(/select) 失败: code {}", rc.0 as isize))
    } else {
        Ok(())
    }
}

/// 启动训练器。elevate=true 时经 runas 动词触发 UAC（唯一提权路径）。
///
/// v0.9.4（对齐 C# `Process.Start` 4083-4087）：
/// - 非提权路径直接 CreateProcessW（工作目录 = 修改器所在目录，C# 4084），
///   立即返回、绝不弹 Shell 对话框——修"点运行后管理器未响应、修改器未启动"：
///   原先在 UI 线程同步 ShellExecuteW，一旦系统要弹"打开方式"/错误对话框
///   或等待 Shell 解析，UI 消息泵即被卡死（标题栏出现"未响应"）。
/// - runas 仍须走 Shell 动词，但 ShellExecuteW 会阻塞到 UAC 同意框出结果，
///   故移到工作线程执行；失败消息由该线程用独立消息框提示（UI 不受影响）。
///
/// v0.9.5：CreateProcessW 不会像 ShellExecute("open") 那样按 exe 的
/// requestedExecutionLevel 自动提权——目标要求管理员时直接报
/// ERROR_ELEVATION_REQUIRED(740/0x800702E4)。检测到该错误码时自动回退
/// runas 路径（对齐 C# UseShellExecute=true 的自动 UAC 行为）。
pub fn run_trainer(path: &str, elevate: bool) -> Result<(), String> {
    if elevate {
        spawn_runas(path);
        return Ok(());
    }
    match create_process(path) {
        Ok(()) => Ok(()),
        // 740 = ERROR_ELEVATION_REQUIRED：exe 自带 requireAdministrator，
        // 回退 runas 让 Shell 弹 UAC（与 C# ShellExecute 行为一致）。
        Err(e) if e.to_lowercase().contains("0x800702e4") || e.contains("(740)") => {
            spawn_runas(path);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 经 Shell runas 动词启动（工作线程执行：ShellExecuteW 会阻塞到 UAC 出结果，
/// 不能占用 UI 线程；失败由该线程弹独立消息框）。
fn spawn_runas(path: &str) {
    let p = path.to_string();
    std::thread::spawn(move || {
        if let Err(e) = exec("runas", &p) {
            use windows::Win32::UI::WindowsAndMessaging::{
                MessageBoxW, MB_ICONWARNING, MB_OK,
            };
            let text: Vec<u16> =
                format!("无法运行:\r\n{e}").encode_utf16().chain(std::iter::once(0)).collect();
            let cap: Vec<u16> = "修改器管理器".encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                MessageBoxW(
                    None,
                    windows::core::PCWSTR(text.as_ptr()),
                    windows::core::PCWSTR(cap.as_ptr()),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    });
}

/// 直接创建进程启动修改器（不经 Shell，无对话框、无阻塞）。
fn create_process(path: &str) -> Result<(), String> {
    use std::iter::once;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    if !std::path::Path::new(path).exists() {
        return Err(format!("文件不存在:\r\n{path}"));
    }
    // 工作目录 = 修改器所在目录（C# psi.WorkingDirectory = Path.GetDirectoryName）。
    let dir = std::path::Path::new(path)
        .parent()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_default();

    let mut program: Vec<u16> = path.encode_utf16().chain(once(0)).collect();
    let cwd: Vec<u16> = dir.encode_utf16().chain(once(0)).collect();
    let mut si = STARTUPINFOW::default();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi = PROCESS_INFORMATION::default();
    // program/cwd 缓冲必须在调用期间存活（CreateProcessW 可能原地改写命令行缓冲）。
    let r = unsafe {
        CreateProcessW(
            windows::core::PCWSTR(program.as_ptr()),
            windows::core::PWSTR(program.as_mut_ptr()),
            None,
            None,
            false,
            Default::default(),
            None,
            windows::core::PCWSTR(cwd.as_ptr()),
            &si,
            &mut pi,
        )
    };
    if let Err(e) = r {
        return Err(format!("启动失败: {e}"));
    }
    unsafe {
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
    }
    Ok(())
}

// ── 文件夹选择对话框（C# ChangeDir 1300 附近：FolderBrowserDialog，
//    Description="选择修改器所在文件夹"，SelectedPath=rootPath）──
// 底层用经典 SHBrowseForFolderW（FolderBrowserDialog 本身就是它的封装）。

thread_local! {
    /// 回调初始化时预设的初始路径（UTF-16，含终止零）；仅 UI 线程使用。
    static PICK_INITIAL: Mutex<Option<Vec<u16>>> = Mutex::new(None);
}

/// 弹出文件夹选择对话框；用户取消返回 None。initial 为初始目录（存在则展开定位）。
pub fn pick_folder(title: &str, initial: Option<&str>) -> Option<String> {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BFFM_INITIALIZED, BFFM_SETSELECTIONW,
        BIF_RETURNONLYFSDIRS,
    };
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};

    // UI 线程可能未初始化 COM（对话框内部依赖 OLE）；重复调用无害。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    PICK_INITIAL.with(|cell| {
        *cell.lock().unwrap_or_else(|e| e.into_inner()) = initial.map(|s| {
            s.encode_utf16().chain(std::iter::once(0u16)).collect::<Vec<u16>>()
        });
    });

    unsafe extern "system" fn cb(hwnd: HWND, msg: u32, _lp: LPARAM, _l: LPARAM) -> i32 {
        if msg == BFFM_INITIALIZED {
            PICK_INITIAL.with(|cell| {
                if let Some(path) =
                    cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                {
                    // 预置初始目录（wParam=1 表示 lParam 是路径字符串而非 PIDL）
                    SendMessageW(
                        hwnd,
                        BFFM_SETSELECTIONW,
                        WPARAM(1),
                        LPARAM(path.as_ptr() as isize),
                    );
                }
            });
        }
        0
    }

    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0u16)).collect();
    let mut bi = windows::Win32::UI::Shell::BROWSEINFOW::default();
    bi.lpszTitle = PCWSTR(title_w.as_ptr());
    bi.ulFlags = BIF_RETURNONLYFSDIRS;
    bi.lpfn = Some(cb);

    unsafe {
        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut buf);
        CoTaskMemFree(Some(pidl.cast()));
        if !ok.as_bool() {
            return None;
        }
        let s = String::from_utf16_lossy(&buf);
        let end = s.find('\0').unwrap_or(s.len());
        let path = s[..end].to_string();
        if path.is_empty() {
            None
        } else {
            Some(path)
        }
    }
}

#[cfg(test)]
mod tests {
    // 白名单判定在 tm-core 已测；此处仅验证 URL 拒绝路径不 panic、不触 Shell。
    use super::*;

    #[test]
    fn non_whitelisted_url_rejected() {
        let r = open_url("http://evil.example.com/x");
        assert!(r.is_err());
        let r = open_url("https://evil.example.com");
        assert!(r.is_err());
    }

    /// 真机手动验证（cargo test -- --ignored）：CreateProcessW 直启路径必须
    /// 立即返回 Ok，且目标进程真的被拉起来（进程快照内可见）。目标 = GUI 型
    /// 替身 target\rundir\TestGame\GuiHolder.exe（skeleton 副本，不秒退）。
    #[test]
    #[ignore]
    fn run_trainer_launches_exe_directly() {
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            CREATE_TOOLHELP_SNAPSHOT_FLAGS,
        };

        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            r"\..\..\target\rundir\TestGame\GuiHolder.exe"
        );
        let t0 = Instant::now();
        let r = run_trainer(p, false);
        let elapsed = t0.elapsed();
        assert!(r.is_ok(), "run_trainer 失败: {r:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "run_trainer 阻塞过久: {elapsed:?}（必须立即返回）"
        );

        // 进程快照里必须能找到 GuiHolder.exe
        let mut found = false;
        unsafe {
            let snap = CreateToolhelp32Snapshot(CREATE_TOOLHELP_SNAPSHOT_FLAGS(2), 0); // TH32CS_SNAPPROCESS
            if let Ok(snap) = snap {
                let mut pe: PROCESSENTRY32W = std::mem::zeroed();
                pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if Process32FirstW(snap, &mut pe).is_ok() {
                    loop {
                        let name = String::from_utf16_lossy(&pe.szExeFile)
                            .trim_end_matches('\0')
                            .to_string();
                        if name == "GuiHolder.exe" {
                            found = true;
                            break;
                        }
                        if Process32NextW(snap, &mut pe).is_err() {
                            break;
                        }
                    }
                }
                let _ = CloseHandle(snap);
            }
        }
        assert!(found, "GuiHolder.exe 未被启动（进程快照不可见）");
    }
}