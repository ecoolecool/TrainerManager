//! Win32 / D2D / Shell / 检测 —— 全部平台相关代码集中在此。
//! 依赖方向：tm-app → tm-platform → tm-core；本模块不引用 tokio/reqwest。

#[cfg(windows)]
pub mod clipboard;
#[cfg(windows)]
pub mod detect;
#[cfg(windows)]
pub mod layout;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod render;
#[cfg(windows)]
pub mod shell;
#[cfg(windows)]
pub mod toolbar;
#[cfg(windows)]
pub mod window;