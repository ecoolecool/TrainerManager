//! tm-platform：平台交互层（阶段 3）。
//!
//! 分层规则：`app → platform → core`；本 crate 独占 Win32/COM/D2D/Shell，
//! core 永远不依赖本 crate。纯逻辑（主题/封面/设备丢失策略）不依赖 Win32，
//! 可在任意平台跑单测；Win32 部分只在 Windows 编译。
pub mod theme;
pub mod cover;
pub mod device;

#[cfg(windows)]
pub mod win;