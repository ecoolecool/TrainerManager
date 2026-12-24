//! v0.9.17 剪贴板与目录选择（安装路径设置对话框：粘贴地址 / 浏览目录）。
//! C# 原版用标准 WinForms TextBox 自带 Ctrl+V；本应用全部输入框自绘，
//! 这里补上等价的剪贴板读取（CF_UNICODETEXT）与文件夹选择
//! （SHBrowseForFolderW，BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE）。
use windows::core::w;
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
};

/// CF_UNICODETEXT（windows 0.58 未导出该常量，值按 winuser.h 固定为 13）。
const CF_UNICODETEXT: u32 = 13;

/// 读取剪贴板文本（仅 CF_UNICODETEXT；空/失败 → None）。
pub fn get_text() -> Option<String> {
    unsafe {
        // hwnd 传 NULL：只读剪贴板无需属主窗口
        if OpenClipboard(None).is_err() {
            return None;
        }
        let out = (|| {
            let h: HANDLE = GetClipboardData(CF_UNICODETEXT).ok()?;
            if h.0.is_null() {
                return None;
            }
            let g = HGLOBAL(h.0 as *mut _);
            let p = GlobalLock(g);
            if p.is_null() {
                return None;
            }
            let n = GlobalSize(g) / 2; // 字节 → u16 个数
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p as *const u16, n));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        out.map(|s| s.trim_end_matches('\0').to_string())
            .filter(|s| !s.is_empty())
    }
}

/// 选择游戏安装根目录（模态；取消 → None）。
pub fn pick_folder() -> Option<String> {
    unsafe {
        let mut bi: windows::Win32::UI::Shell::BROWSEINFOW = std::mem::zeroed();
        bi.lpszTitle = w!("选择游戏安装目录（选好后自动填入文本框）");
        bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
        let pidl = SHBrowseForFolderW(&raw const bi);
        if pidl.is_null() {
            return None; // 用户取消
        }
        let mut buf = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        let s = if ok {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..n]))
        } else {
            None
        };
        CoTaskMemFree(Some(pidl as *const _));
        s.filter(|s| !s.is_empty())
    }
}