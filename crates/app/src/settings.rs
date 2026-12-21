//! 设置页（WebView2，`--settings` 独立窗口模式）。
//!
//! 便携绿色约束：
//! - WebView2 用户数据目录固定为 `cache/webview2_<hash>`（portable.webview_dir），
//!   绝不落到系统目录之外的位置，也绝不静默安装运行时；
//! - 运行时缺失时弹 MessageBox 提示后退出；
//! - 页面每次启动重新生成到 `data/settings.html`，file:// 加载。
//!
//! JS↔宿主桥：页面 postMessage JSON `{id, api, payload}`，宿主经
//! `host::dispatch(Tier::Settings)` 分发后 `PostWebMessageAsJson` 回
//! `{id, ok, data|error}`。`__pickFolder` 为设置页专用的文件夹选择扩展
//! （不进 pf 契约，仅 Settings 层级可用）。
//!
//! 线程模型：本模块独占一个 STA 线程（消息泵 + WebView2 回调同线程），
//! 与主窗口互不干扰。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use serde_json::{json, Value};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OPEN_FILENAME_FLAGS, OPENFILENAMEW};
use windows::Win32::UI::Shell::{BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BIF_VALIDATE};
use windows::Win32::UI::WindowsAndMessaging::*;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    CoreWebView2EnvironmentOptions, WebMessageReceivedEventHandler,
};

use crate::host::{self, HostCtx};
use tm_core::plugin_api::{PfApi, Tier};
use tm_core::portable::Portable;

const CLASS_NAME: PCWSTR = w!("TrainerManager.Settings");

/// 取走 COM 分配的 PWSTR 字符串并释放（TryGetWebMessageAsString 出参）。
unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.0.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.0.add(len) != 0 {
        len += 1;
    }
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len));
    CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
    s
}

thread_local! {
    /// WM_SIZE 回调里取 controller 同步客户区。
    static CTRL: RefCell<Option<ICoreWebView2Controller>> = RefCell::new(None);
}

/// UTF-16 + NUL 结尾（WebView2/Win32 字符串参数通用）。
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            let mut rc = RECT::default();
            if GetClientRect(hwnd, &mut rc).is_ok() {
                CTRL.with(|c| {
                    if let Some(ctrl) = c.borrow().as_ref() {
                        let _ = ctrl.SetBounds(rc);
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 文件夹选择对话框（BIF_RETURNONLYFSDIRS）。取消返回 None。
fn pick_folder(hwnd: HWND) -> Option<String> {
    let mut buf = vec![0u16; 512];
    let title = wide("选择文件夹");
    let mut of = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR::from_raw(title.as_ptr()),
        Flags: OPEN_FILENAME_FLAGS(BIF_RETURNONLYFSDIRS | BIF_VALIDATE | BIF_NEWDIALOGSTYLE),
        ..Default::default()
    };
    let ok = unsafe { GetOpenFileNameW(&mut of) }.as_bool();
    if !ok {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 桥协议处理：`__pickFolder` 本地扩展 + 其余走 pf 分发（Settings 层级）。
fn handle_message(host: &HostCtx, hwnd: HWND, req: &Value) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let api = req.get("api").and_then(|v| v.as_str()).unwrap_or("");
    let payload = req.get("payload").cloned().unwrap_or(json!({}));
    if api == "__pickFolder" {
        let path = pick_folder(hwnd);
        return json!({ "id": id, "ok": true, "data": { "path": path } });
    }
    let api_enum: PfApi = match serde_json::from_str(&format!("\"{api}\"")) {
        Ok(a) => a,
        Err(_) => {
            return json!({
                "id": id, "ok": false,
                "error": { "code": "bad_api", "message": format!("未知方法: {api}") },
            })
        }
    };
    match host::dispatch(host, api_enum, Tier::Settings, &payload) {
        Ok(data) => json!({ "id": id, "ok": true, "data": data }),
        Err(e) => json!({
            "id": id, "ok": false,
            "error": { "code": e.code, "message": e.message },
        }),
    }
}

/// 启动设置窗口并运行消息循环，直到窗口关闭。
pub fn run(host: HostCtx) -> Result<(), String> {
    unsafe {
        // 本模式独占线程/主线程均未初始化 COM；S_FALSE（已初始化）同样放行。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let hinst = HINSTANCE(GetModuleHandleW(None).map_err(|e| e.to_string())?.0);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            w!("设置 · Trainer Manager"),
            WINDOW_STYLE(0x00CF_0000), // WS_OVERLAPPEDWINDOW
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            980,
            720,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        // WebView2 用户数据目录（便携：exe 旁 cache/webview2_<hash>）
        let portable = Portable::from_exe_dir();
        let wv_dir = portable.webview_dir();
        std::fs::create_dir_all(&wv_dir).map_err(|e| format!("创建 WebView2 数据目录失败: {e}"))?;
        let folder = wide(&wv_dir.to_string_lossy());

        let opts = CoreWebView2EnvironmentOptions::default();
        let opts_iface: ICoreWebView2EnvironmentOptions = opts.into();

        // 创建环境（wait_for_async_operation 内部泵消息直到回调）
        let env_out: Rc<RefCell<Option<ICoreWebView2Environment>>> = Rc::new(RefCell::new(None));
        let e2 = Rc::clone(&env_out);
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                let p = PCWSTR::from_raw(folder.as_ptr());
                CreateCoreWebView2EnvironmentWithOptions(
                    None,
                    Some(&p),
                    Some(&opts_iface),
                    &handler,
                )
                .map_err(Into::into)
            }),
            Box::new(move |hr, env| {
                *e2.borrow_mut() = env;
                hr.map(|_| ())
            }),
        )
        .map_err(|e| format!("WebView2 环境创建失败: {e}"))?;
        let env = env_out.borrow_mut().take().ok_or("WebView2 环境为空")?;

        // 创建 controller 并挂到宿主窗口
        let ctrl_out: Rc<RefCell<Option<ICoreWebView2Controller>>> = Rc::new(RefCell::new(None));
        let c2 = Rc::clone(&ctrl_out);
        let env2 = env.clone();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                env2.CreateCoreWebView2Controller(hwnd, &handler)
                    .map_err(Into::into)
            }),
            Box::new(move |hr, ctrl| {
                *c2.borrow_mut() = ctrl;
                hr.map(|_| ())
            }),
        )
        .map_err(|e| format!("WebView2 控制器创建失败: {e}"))?;
        let ctrl = ctrl_out.borrow_mut().take().ok_or("WebView2 控制器为空")?;
        CTRL.with(|c| *c.borrow_mut() = Some(ctrl.clone()));

        let core: ICoreWebView2 = ctrl.CoreWebView2().map_err(|e| format!("CoreWebView2: {e}"))?;

        // 设置页 HTML：每次启动重新生成（data/settings.html），file:// 加载
        let html_path = host.data_dir.join("settings.html");
        if let Some(parent) = html_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&html_path, SETTINGS_HTML)
            .map_err(|e| format!("写入 settings.html 失败: {e}"))?;
        let url = format!(
            "file:///{}",
            html_path.to_string_lossy().replace('\\', "/")
        );

        // JS↔宿主消息桥
        let host = Arc::new(host);
        let host2 = Arc::clone(&host);
        let core2 = core.clone();
        let msg_handler = WebMessageReceivedEventHandler::create(Box::new(
            move |_sender: Option<ICoreWebView2>,
                  args: Option<ICoreWebView2WebMessageReceivedEventArgs>| {
                let Some(args) = args else { return Ok(()) };
                let mut pw = PWSTR::null();
                args.TryGetWebMessageAsString(&mut pw)?;
                let msg = take_pwstr(pw);
                let req: Value =
                    serde_json::from_str(&msg).unwrap_or_else(|_| json!({ "api": "?" }));
                let resp = handle_message(&host2, hwnd, &req);
                let wjs = wide(&resp.to_string());
                let _ = core2.PostWebMessageAsJson(PCWSTR::from_raw(wjs.as_ptr()));
                Ok(())
            },
        ));
        let mut token = 0i64;
        core.add_WebMessageReceived(&msg_handler, &mut token)
            .map_err(|e| format!("注册消息桥失败: {e}"))?;

        let u = wide(&url);
        core.Navigate(PCWSTR::from_raw(u.as_ptr()))
            .map_err(|e| format!("导航失败: {e}"))?;

        // 初始 bounds + 显示
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_ok() {
            let _ = ctrl.SetBounds(rc);
        }
        let _ = ctrl.SetIsVisible(true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);

        // 消息循环（WebView2 回调经 PostMessage 落在本线程）
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

/// 运行时缺失/创建失败时的兜底提示。
pub fn show_error(err: &str) {
    unsafe {
        let _ = MessageBoxW(
            None,
            &windows::core::HSTRING::from(format!(
                "设置页无法启动：{err}\n\n本程序为绿色便携版，不会自动安装 WebView2 运行时。\n如需使用设置页，请安装 Microsoft Edge WebView2 Runtime 后重试。"
            )),
            &windows::core::HSTRING::from("Trainer Manager"),
            MB_OK | MB_ICONWARNING,
        );
    }
}

/// 内嵌设置页（每次启动写入 data/settings.html）。
/// 中文为主、英文小字对照；主题跟随配置（System 时按系统偏好）。
const SETTINGS_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>设置 · Trainer Manager</title>
<style>
  :root {
    --bg: #f5f6f8; --card: #ffffff; --fg: #1c1e21; --sub: #6b7280;
    --line: #e5e7eb; --accent: #2563eb; --accent-fg: #ffffff;
    --danger: #dc2626; --ok: #16a34a;
  }
  [data-theme="dark"] {
    --bg: #17181c; --card: #212227; --fg: #e8eaed; --sub: #9aa0a6;
    --line: #33353b; --accent: #3b82f6; --accent-fg: #ffffff;
    --danger: #f87171; --ok: #4ade80;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0; padding: 24px; background: var(--bg); color: var(--fg);
    font: 14px/1.6 "Microsoft Ya UI", "Segoe UI", system-ui, sans-serif;
  }
  h1 { font-size: 20px; margin: 0 0 4px; }
  h1 .en { font-size: 12px; color: var(--sub); font-weight: normal; margin-left: 8px; }
  .card {
    background: var(--card); border: 1px solid var(--line); border-radius: 10px;
    padding: 16px 18px; margin-bottom: 16px; max-width: 860px;
  }
  .card h2 { font-size: 15px; margin: 0 0 2px; }
  .card h2 .en { font-size: 11px; color: var(--sub); font-weight: normal; margin-left: 6px; }
  .hint { color: var(--sub); font-size: 12px; margin: 0 0 10px; }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  input[type="text"] {
    flex: 1; min-width: 320px; padding: 7px 10px; border-radius: 6px;
    border: 1px solid var(--line); background: var(--bg); color: var(--fg);
    font: inherit;
  }
  button, select {
    padding: 7px 14px; border-radius: 6px; border: 1px solid var(--line);
    background: var(--card); color: var(--fg); font: inherit; cursor: pointer;
  }
  button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-fg); }
  button.danger { color: var(--danger); }
  button:hover { filter: brightness(1.08); }
  ul#dirsList { list-style: none; margin: 8px 0; padding: 0; }
  ul#dirsList li {
    display: flex; align-items: center; gap: 8px; padding: 6px 8px;
    border: 1px solid var(--line); border-radius: 6px; margin-bottom: 6px;
  }
  ul#dirsList li .path { flex: 1; word-break: break-all; font-size: 13px; }
  ul#dirsList li button { padding: 3px 10px; font-size: 12px; }
  .kv { display: grid; grid-template-columns: 120px 1fr; gap: 4px 12px; font-size: 13px; }
  .kv .k { color: var(--sub); }
  #toast {
    position: fixed; left: 50%; bottom: 28px; transform: translateX(-50%);
    background: var(--fg); color: var(--bg); padding: 8px 18px; border-radius: 8px;
    font-size: 13px; opacity: 0; pointer-events: none; transition: opacity .25s;
  }
  #toast.show { opacity: 1; }
  #toast.err { background: var(--danger); color: #fff; }
</style>
</head>
<body>
<h1>设置<span class="en">Settings</span></h1>

<div class="card">
  <h2>修改器目录<span class="en">Trainer Directory</span></h2>
  <p class="hint">存放各游戏修改器文件夹的根目录（对应 data/config.json 的 trainer_dir）。</p>
  <div class="row">
    <input type="text" id="trainerDir" placeholder="未设置">
    <button id="btnTrainerBrowse">浏览…</button>
    <button class="primary" id="btnTrainerSave">保存</button>
  </div>
</div>

<div class="card">
  <h2>安装路径<span class="en">Install Paths</span></h2>
  <p class="hint">游戏安装目录候选列表（对应 GamePaths.txt / install_dirs），用于平台检测。</p>
  <ul id="dirsList"></ul>
  <div class="row">
    <button id="btnDirAdd">添加…</button>
    <button class="primary" id="btnDirsSave">保存</button>
  </div>
</div>

<div class="card">
  <h2>外观<span class="en">Appearance</span></h2>
  <div class="row">
    <span>主题 Theme</span>
    <select id="themeSel">
      <option value="System">跟随系统 System</option>
      <option value="Light">浅色 Light</option>
      <option value="Dark">深色 Dark</option>
    </select>
  </div>
</div>

<div class="card">
  <h2>关于<span class="en">About</span></h2>
  <div class="kv">
    <span class="k">版本 Version</span><span id="kvVersion">-</span>
    <span class="k">便携根目录 Root</span><span id="kvRoot">-</span>
    <span class="k">可写性 Writable</span><span id="kvWritable">-</span>
    <span class="k">插件 Plugins</span><span id="kvPlugins">-</span>
  </div>
</div>

<div id="toast"></div>

<script>
"use strict";
let seq = 0;
const pending = new Map();

function call(api, payload) {
  return new Promise(resolve => {
    const id = ++seq;
    pending.set(id, resolve);
    window.chrome.webview.postMessage(JSON.stringify({ id, api, payload: payload || {} }));
  });
}

window.chrome.webview.addEventListener("message", ev => {
  const m = typeof ev.data === "string" ? JSON.parse(ev.data) : ev.data;
  if (!m || m.id === undefined) return;
  const cb = pending.get(m.id);
  if (cb) { pending.delete(m.id); cb(m); }
});

let toastTimer = null;
function toast(msg, isErr) {
  const el = document.getElementById("toast");
  el.textContent = msg;
  el.className = isErr ? "show err" : "show";
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.className = ""; }, 2200);
}

function applyTheme(t) {
  let dark = t === "Dark";
  if (t === "System" || !t) {
    dark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  }
  document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
}

let installDirs = [];

function renderDirs() {
  const ul = document.getElementById("dirsList");
  ul.innerHTML = "";
  installDirs.forEach((d, i) => {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.className = "path";
    span.textContent = d;
    const btn = document.createElement("button");
    btn.className = "danger";
    btn.textContent = "移除";
    btn.onclick = () => { installDirs.splice(i, 1); renderDirs(); };
    li.appendChild(span);
    li.appendChild(btn);
    ul.appendChild(li);
  });
}

async function pickFolder() {
  const r = await call("__pickFolder");
  if (r.ok && r.data && r.data.path) return r.data.path;
  return null;
}

async function main() {
  const [info, conf, dirs] = await Promise.all([
    call("HostInfo"), call("ConfigGet"), call("DirsGet"),
  ]);
  if (info.ok) {
    document.getElementById("kvVersion").textContent = info.data.version || "-";
    document.getElementById("kvRoot").textContent = info.data.root || "-";
    document.getElementById("kvWritable").textContent = info.data.writable ? "可写 writable" : "只读 readonly";
    applyTheme(info.data.theme);
  }
  if (conf.ok) {
    document.getElementById("themeSel").value = conf.data.theme || "System";
  }
  if (dirs.ok) {
    document.getElementById("trainerDir").value = dirs.data.trainer_dir || "";
    installDirs = dirs.data.install_dirs || [];
    renderDirs();
  }
  const pl = await call("PluginList");
  if (pl.ok) {
    const n = (pl.data.plugins || []).length;
    document.getElementById("kvPlugins").textContent = n === 0 ? "无 none" : n + " 个";
  }
}

document.getElementById("btnTrainerBrowse").onclick = async () => {
  const p = await pickFolder();
  if (p) document.getElementById("trainerDir").value = p;
};
document.getElementById("btnTrainerSave").onclick = async () => {
  const v = document.getElementById("trainerDir").value.trim();
  if (!v) { toast("请先选择修改器目录", true); return; }
  const r = await call("DirsSet", { trainer_dir: v });
  toast(r.ok ? "已保存 Saved" : ("保存失败: " + (r.error ? r.error.message : "?")), !r.ok);
};
document.getElementById("btnDirAdd").onclick = async () => {
  const p = await pickFolder();
  if (p && !installDirs.includes(p)) { installDirs.push(p); renderDirs(); }
};
document.getElementById("btnDirsSave").onclick = async () => {
  const r = await call("DirsSet", { install_dirs: installDirs });
  toast(r.ok ? "已保存 Saved" : ("保存失败: " + (r.error ? r.error.message : "?")), !r.ok);
};
document.getElementById("themeSel").onchange = async (ev) => {
  const t = ev.target.value;
  const r = await call("ConfigSet", { theme: t });
  toast(r.ok ? "已保存 Saved" : ("保存失败: " + (r.error ? r.error.message : "?")), !r.ok);
  applyTheme(t);
};

main();
</script>
</body>
</html>
"#;