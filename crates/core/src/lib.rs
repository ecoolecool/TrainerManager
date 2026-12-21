//! tm-core：修改器管理器核心逻辑层。
//!
//! 硬性约束（契约 §4.2）：本 crate 严禁依赖 Win32/UI/WebView2；
//! 网络、注册表、文件扫描原始数据均由上层以纯数据（`ScanSnapshot` 等）或
//! trait（`plugin_api::Fetcher`）注入。
//!
//! 行为对齐 C# `TrainerManager.cs` v5.33，行号映射见 `docs/PHASE1.md` §2。

pub mod config;
pub mod detect;
pub mod fling;
pub mod game_names;
pub mod marks;
pub mod matching;
pub mod model;
pub mod naming;
pub mod plugin_api;
pub mod portable;
pub mod steam;
pub mod view;

pub use model::{BadgeKind, FlingFile, FlingInfo, Platform, ScanSnapshot, TrainerEntry, UNSORTED};