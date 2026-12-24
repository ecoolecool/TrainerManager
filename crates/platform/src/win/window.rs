//! Win32 主窗口骨架：注册类 → 创建窗口 → 暗色标题栏 → 消息泵。
//! 渲染在 WM_PAINT 中读取 Gfx 内保存的不可变快照（契约 §4：主线程泵、渲染只读快照）。
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, HINSTANCE, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
// MARGINS 在 windows 0.58 挂在 UI::Controls 下（DwmExtendFrameIntoClientArea 同因该 feature 才导出）
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, UpdateWindow};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Input::Ime::{ImmAssociateContext, HIMC};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE,
    VK_CONTROL,
};

use super::render::{FrameSnapshot, Gfx};
use super::toolbar::{winbtn_hit, ToolbarLayout, TOOLBAR_H};

/// 用户输入事件（逻辑像素坐标；已按 DPI scale 换算）。
/// UI 线程回调内处理，必须非阻塞（契约 §4）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    /// 左键按下（含客户区逻辑宽高，供工具栏布局重算）。
    Click { x: f32, y: f32, client_w: f32, client_h: f32 },
    /// 左键松开（滚动条 thumb 拖拽结束；C# DarkVScroll.OnMouseUp）。
    Up { x: f32, y: f32 },
    /// 左键双击（C# 双击游戏 → FLiNG 页；双击文件行 → 运行）。
    DblClick { x: f32, y: f32 },
    /// 鼠标移动（逻辑像素坐标；悬停高亮，仅移动时回调）。
    Move { x: f32, y: f32, client_w: f32, client_h: f32 },
    /// 鼠标离开客户区（TrackMouseEvent；清除悬停高亮）。
    Leave,
    /// 滚轮（逻辑像素：+ 向下滚一屏量、- 向上；x/y 决定作用于左列表还是内容区）。
    Scroll {
        x: f32,
        y: f32,
        dy: f32,
        client_w: f32,
        client_h: f32,
    },
    /// WM_CHAR 字符（BMP；组合键/控制字符不转发）。
    Char(char),
    /// WM_KEYDOWN 虚拟键码（含 F5；工具栏的退格/Esc/回车也走这里）。
    Key(u32),
    /// 右键抬起（C# lstGames ContextMenuStrip；含客户区逻辑宽高）。
    RCtx { x: f32, y: f32, client_w: f32, client_h: f32 },
}

/// 窗口状态：渲染器 + 可选的帧轮询回调（UI 线程内执行，必须非阻塞）。
struct WinState {
    gfx: Gfx,
    poll: Box<dyn FnMut() -> Option<FrameSnapshot>>,
    /// 输入回调（UI 线程执行；工具栏交互 + F5 刷新）。
    on_input: Box<dyn FnMut(InputEvent)>,
    /// v0.9.0 工具栏空白拖拽移窗：Some(按下时光标屏幕坐标, 按下时窗口原点)。
    drag: Option<(i32, i32, i32, i32)>,
    /// v0.9.7 上次"输入驱动推帧"时刻（节流用）。
    last_push: std::time::Instant,
}

impl WinState {
    /// v0.9.7 输入事件后立即取新帧并重绘（节流：最快约 60fps）。
    /// WM_TIMER 的 200ms poll 只是后台事件的兜底；此前滚轮/点击的可见
    /// 更新要等下一次 poll，快速滚动时画面滞后 1~2 秒，观感"缓慢卡顿"。
    fn push_frame(&mut self) {
        if self.last_push.elapsed() < std::time::Duration::from_millis(16) {
            return;
        }
        self.last_push = std::time::Instant::now();
        if let Some(frame) = (self.poll)() {
            self.gfx.set_frame(frame); // set_frame 内部会 InvalidateRect
        }
    }
}

const TIMER_POLL: usize = 1;
const POLL_INTERVAL_MS: u32 = 200;
// windows 0.58 只在 UI::Controls 导出该消息号，这里本地定义避免多开 feature
const WM_MOUSELEAVE: u32 = 0x02A3;
// v0.9.0 自绘 chrome 用到的常量（本地定义，避免依赖 glob 导出的类型差异）
const WM_NCCALCSIZE_LOCAL: u32 = 0x0083;
const WM_GETMINMAXINFO_LOCAL: u32 = 0x0024;
const SC_MINIMIZE_LOCAL: u32 = 0xF020;
const SC_MAXIMIZE_LOCAL: u32 = 0xF030;
const SC_RESTORE_LOCAL: u32 = 0xF120;
const SC_CLOSE_LOCAL: u32 = 0xF060;
// v0.9.15 禁用输入法关联用（本地定义消息号）
const WM_ACTIVATE_LOCAL: u32 = 0x0006;

/// v0.9.15 断开输入法（IME）与本窗口的关联。中文输入法激活时会把按键
/// 吞进组字流程（应用只收到 VK_PROCESSKEY=229，没有 WM_CHAR），导致
/// 路径/搜索框"打字无反应"，个别 IME 还会发出不可见控制字符（如 0x10）
/// 被当普通字符插入。本应用所有输入框均为 ASCII（路径/英文游戏名），
/// 禁用 IME 后按键直达 WM_CHAR。系统会在激活时重新关联，故 WM_ACTIVATE
/// 与创建后各断一次。
unsafe fn disable_ime(hwnd: HWND) {
    let _ = ImmAssociateContext(hwnd, HIMC(std::ptr::null_mut()));
}

/// v0.9.17 Ctrl 是否按住（安装路径对话框 Ctrl+V 粘贴判定；
/// GetKeyState 高位 = 按键当前处于按下态）。
pub fn ctrl_held() -> bool {
    unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1), // 背景全由 D2D 画，避免闪烁
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let st = &mut *(ptr as *mut WinState);
                // 设备丢失由 render 内部处理（重建资源）；Fatal 仅记录不崩溃
                let _ = st.gfx.render();
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_TIMER => {
            if wp.0 == TIMER_POLL {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if ptr != 0 {
                    let st = &mut *(ptr as *mut WinState);
                    if let Some(frame) = (st.poll)() {
                        st.gfx.set_frame(frame);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                // 手工拆 lParam（GET_X_LPARAM 宏需要未启用的 feature）
                let x = (lp.0 as u16) as i16 as f32;
                let y = ((lp.0 >> 16) as u16) as i16 as f32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let cw = (rc.right - rc.left) as f32;
                let st = &mut *(ptr as *mut WinState);
                let s = st.gfx.scale();
                // v0.9.0 窗口按钮（右上 最小化/最大化/关闭）：平台层直接处理，不转发 app
                if let Some(kind) = winbtn_hit(x / s, y / s, cw / s) {
                    let cmd = match kind {
                        0 => SC_MINIMIZE_LOCAL,
                        1 => {
                            if IsZoomed(hwnd).as_bool() {
                                SC_RESTORE_LOCAL
                            } else {
                                SC_MAXIMIZE_LOCAL
                            }
                        }
                        _ => SC_CLOSE_LOCAL,
                    };
                    let _ = SendMessageW(hwnd, WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
                    return LRESULT(0);
                }
                let ev = InputEvent::Click {
                    x: x / s,
                    y: y / s,
                    client_w: cw / s,
                    client_h: (rc.bottom - rc.top) as f32 / s,
                };
                (st.on_input)(ev);
                // v0.9.0 工具栏空白处 = 拖动窗口（等效原生标题栏；控件与窗口按钮不触发）。
                // 手动拖移：记录光标/窗口原点，WM_MOUSEMOVE 里 SetWindowPos 跟随
                // （系统 WM_NCLBUTTONDOWN/HTCAPTION 循环在 WM_LBUTTONDOWN 内发送不可靠）。
                if y < TOOLBAR_H * s && ToolbarLayout::compute(cw / s).hit(x / s, y / s, false).is_none() {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wr);
                    st.drag = Some((pt.x, pt.y, wr.left, wr.top));
                    let _ = SetCapture(hwnd);
                    return LRESULT(0);
                }
                // 捕获鼠标：thumb 拖出窗口边界也能继续收到 Move/Up（C# Capture = true）
                let _ = SetCapture(hwnd);
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let _ = ReleaseCapture();
                let x = (lp.0 as u16) as i16 as f32;
                let y = ((lp.0 >> 16) as u16) as i16 as f32;
                let st = &mut *(ptr as *mut WinState);
                st.drag = None;
                let s = st.gfx.scale();
                (st.on_input)(InputEvent::Up { x: x / s, y: y / s });
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let x = (lp.0 as u16) as i16 as f32;
                let y = ((lp.0 >> 16) as u16) as i16 as f32;
                let st = &mut *(ptr as *mut WinState);
                let s = st.gfx.scale();
                (st.on_input)(InputEvent::DblClick { x: x / s, y: y / s });
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                // HIWORD(wParam) = WHEEL_DELTA(120)/格；v0.9.7 每格滚 80 逻辑像素
                // （原 40px 不足一行 58px，快速滚动观感"缓慢"）
                let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let st = &mut *(ptr as *mut WinState);
                let s = st.gfx.scale();
                // v0.9.8 命中坐标优先取实时光标位置：某些环境（触控板驱动/钩子
                // 软件/多屏混合 DPI）lParam 坐标可能与光标实际位置不符，导致
                // "滚左侧列表却滚动右侧"。光标在客户区内则以它为准，否则回退 lParam。
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut sp = pt;
                let _ = ScreenToClient(hwnd, &mut sp);
                let in_client =
                    sp.x >= 0 && sp.y >= 0 && sp.x < rc.right && sp.y < rc.bottom;
                let (px, py) = if in_client {
                    (sp.x as f32, sp.y as f32)
                } else {
                    (
                        (lp.0 as u16) as i16 as f32,
                        ((lp.0 >> 16) as u16) as i16 as f32,
                    )
                };
                (st.on_input)(InputEvent::Scroll {
                    x: px / s,
                    y: py / s,
                    dy: -(delta as f32 / 120.0) * 80.0,
                    client_w: (rc.right - rc.left) as f32 / s,
                    client_h: (rc.bottom - rc.top) as f32 / s,
                });
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let x = (lp.0 as u16) as i16 as f32;
                let y = ((lp.0 >> 16) as u16) as i16 as f32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                // 跟踪鼠标离开（重复调用幂等）
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(std::ptr::addr_of_mut!(tme));
                let st = &mut *(ptr as *mut WinState);
                let s = st.gfx.scale();
                // v0.9.0 工具栏拖移：窗口跟随光标（起点在 WM_LBUTTONDOWN 记录）
                if let Some((sx0, sy0, wx0, wy0)) = st.drag {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let nx = wx0 + pt.x - sx0;
                    let ny = wy0 + pt.y - sy0;
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                (st.on_input)(InputEvent::Move {
                    x: x / s,
                    y: y / s,
                    client_w: (rc.right - rc.left) as f32 / s,
                    client_h: (rc.bottom - rc.top) as f32 / s,
                });
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let st = &mut *(ptr as *mut WinState);
                (st.on_input)(InputEvent::Leave);
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_CHAR => {
            // v0.9.15 只转发可打印字符：控制符（<0x20，含 IME 偶发发出的
            // 0x10 之类）会被文本框当普通字符插入成不可见垃圾；回车/退格
            // 等编辑键已由 WM_KEYDOWN 分支处理。
            // v0.9.26 Ctrl 按住时一律不转发：个别输入法/键盘布局下 Ctrl+V
            // 除 WM_KEYDOWN 外还会补发一个 0x20 空格 WM_CHAR，导致粘贴内容
            // 尾部多出一个空格（Ctrl 组合键本就不该产生文本）。
            if let Some(ch) = char::from_u32(wp.0 as u32) {
                if ch >= '\x20' && !ctrl_held() {
                    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                    if ptr != 0 {
                        let st = &mut *(ptr as *mut WinState);
                        (st.on_input)(InputEvent::Char(ch));
                        st.push_frame();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let st = &mut *(ptr as *mut WinState);
                (st.on_input)(InputEvent::Key(wp.0 as u32));
                st.push_frame();
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            // 右键抬起 → 上下文菜单（C# lstGames.ContextMenuStrip）
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let x = (lp.0 as u16) as i16 as f32;
                let y = ((lp.0 >> 16) as u16) as i16 as f32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let st = &mut *(ptr as *mut WinState);
                let s = st.gfx.scale();
                (st.on_input)(InputEvent::RCtx {
                    x: x / s,
                    y: y / s,
                    client_w: (rc.right - rc.left) as f32 / s,
                    client_h: (rc.bottom - rc.top) as f32 / s,
                });
                st.push_frame();
            }
            LRESULT(0)
        }
        // v0.9.8 PerMonitorV2：DPI 变化（窗口拖到不同缩放的屏幕 / 用户改系统缩放）
        // → 按 lParam 建议矩形重排窗口；scale 已由 gfx.scale() 实时查询，封面缓存
        // 以物理像素为键自然区分，无需手动清理。
        0x02E0 => {
            let sr = lp.0 as *const RECT;
            if !sr.is_null() {
                let r = unsafe { *sr };
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER,
                );
            }
            LRESULT(0)
        }
        // v0.9.0 自绘 chrome：客户区 = 整个窗口（去原生标题栏；顶栏按钮由渲染层画、
        // 本消息循环处理点击；边缘缩放手势仍走 DefWindowProc 默认判定）
        WM_NCCALCSIZE_LOCAL => {
            if wp.0 != 0 {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_GETMINMAXINFO_LOCAL => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = 1024;
            mmi.ptMinTrackSize.y = 640;
            LRESULT(0)
        }
        // v0.9.0 边缘缩放：客户区=整窗后系统不再发 WM_NCLBUTTONDOWN，
        // 自判 6px 边缘返回 HT* 码（右上角窗口按钮区除外；最大化时不缩放）
        WM_NCHITTEST => {
            if !IsZoomed(hwnd).as_bool() {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let x = pt.x - wr.left;
                let y = pt.y - wr.top;
                let w = wr.right - wr.left;
                let h = wr.bottom - wr.top;
                const EDGE: i32 = 6;
                let left = x < EDGE;
                let right = x >= w - EDGE;
                let top = y < EDGE;
                let bottom = y >= h - EDGE;
                let btn_zone = top && x >= w - 140; // 窗口按钮区不抢命中
                let code = if btn_zone {
                    0
                } else {
                    match (left, right, top, bottom) {
                        (true, _, true, _) => 13, // HTTOPLEFT
                        (true, _, _, true) => 16, // HTBOTTOMLEFT
                        (_, true, true, _) => 14, // HTTOPRIGHT
                        (_, true, _, true) => 17, // HTBOTTOMRIGHT
                        (true, _, _, _) => 10,    // HTLEFT
                        (_, true, _, _) => 11,    // HTRIGHT
                        (_, _, true, _) => 12,    // HTTOP
                        (_, _, _, true) => 15,    // HTBOTTOM
                        _ => 0,
                    }
                };
                if code != 0 {
                    return LRESULT(code as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_POLL);
            PostQuitMessage(0);
            LRESULT(0)
        }
        // v0.9.15 激活后断开 IME 关联（系统默认处理会重新挂上中文输入法，
        // 见 disable_ime 注释）
        WM_ACTIVATE_LOCAL => {
            let r = DefWindowProcW(hwnd, msg, wp, lp);
            if wp.0 != 0 {
                disable_ime(hwnd);
            }
            r
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 创建并运行主窗口（无后台刷新），阻塞到窗口关闭。
pub fn run(initial: FrameSnapshot, dark_title: bool) -> Result<(), String> {
    run_live(initial, dark_title, true, || None, |_| {})
}

/// 带实时刷新的主窗口：`poll` 在 UI 线程由 WM_TIMER 周期调用（200ms），
/// 返回 Some(帧) 时替换快照并重绘。poll 必须非阻塞（契约 §4：网络等
/// 慢操作在别的线程做，这里只取现成结果）。
/// `on_input` 在 UI 线程收到鼠标/键盘输入时调用（工具栏交互、F5 刷新；
/// 里面要起工作线程，别做慢操作）。`visible=false` 时窗口创建后不显示
/// （serve 后台服务模式的隐藏 GUI；消息泵与定时器照常运转）。
pub fn run_live(
    initial: FrameSnapshot,
    dark_title: bool,
    visible: bool,
    poll: impl FnMut() -> Option<FrameSnapshot> + 'static,
    on_input: impl FnMut(InputEvent) + 'static,
) -> Result<(), String> {
    unsafe {
        // STA：与 WebView2 / Shell 兼容；已初始化或模式冲突（RPC_E_CHANGED_MODE）容忍
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let code = hr.0 as u32;
        if code != 0 && code != 1 && code != 0x8001_0106 {
            return Err(format!("CoInitializeEx 失败: {:#X}", hr.0));
        }

        let hinst = HINSTANCE(
            GetModuleHandleW(None)
                .map_err(|e| format!("GetModuleHandleW: {e}"))?
                .0,
        );
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("TrainerManager.Main"),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("TrainerManager.Main"),
            w!("Trainer Manager"),
            WINDOW_STYLE::default(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1120,
            760,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        if dark_title {
            let on = BOOL::from(true);
            // 老系统（<Win10 20H1）属性号不同，失败忽略即可
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &on as *const _ as *const _,
                size_of::<BOOL>() as u32,
            );
        }
        // v0.9.0 自绘 chrome：DWM 边框延伸到客户区（保留窗口边框与阴影；
        // 配合 WM_NCCALCSIZE=0 去掉原生标题栏，顶栏由 app 自绘）
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let gfx = Gfx::new(hwnd, initial).map_err(|e| e.to_string())?;
        let state = WinState {
            gfx,
            poll: Box::new(poll),
            on_input: Box::new(on_input),
            drag: None,
            last_push: std::time::Instant::now(),
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(state)) as isize);

        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
        let _ = UpdateWindow(hwnd);
        // v0.9.15 创建后立即断开 IME 关联（窗口未激活时也要保证打字直达）
        disable_ime(hwnd);
        // v0.9.0 强制重算非客户区：创建期的 WM_NCCALCSIZE 未走自定义判定
        // （实测客户区仍是标准值），FRAMECHANGED 让系统重发一次 → 客户区=整窗
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let _ = SetTimer(hwnd, TIMER_POLL, POLL_INTERVAL_MS, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

/// 供 Phase 4 复用：把窄字符串转 HSTRING（保持单一转换入口）。
pub fn to_wide(s: &str) -> windows::core::HSTRING {
    windows::core::HSTRING::from(s)
}