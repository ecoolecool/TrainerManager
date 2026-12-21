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
pub fn run_trainer(path: &str, elevate: bool) -> Result<(), String> {
    let verb = if elevate { "runas" } else { "open" };
    exec(verb, path)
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
}