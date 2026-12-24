//! Phase 3 骨架可执行体：双视图演示（封面图标墙 + 列表），验证
//! 窗口/D2D/清单嵌入/设备丢失恢复链路。Phase 4 由 tm-app 取代。
use tm_platform::theme::Palette;
use tm_platform::win::render::{FrameSnapshot, TileItem, ViewMode};
use tm_platform::win::window;
use tm_core::model::{BadgeKind, Platform};
use tm_core::config::Theme;

fn demo_frame(mode: ViewMode) -> FrameSnapshot {
    let items = vec![
        TileItem { title: "Hollow Knight".into(), subtitle: Some("Steam".into()), installed: true, platform: Some(Platform::Steam), badge: Some(BadgeKind::New), cover: None, tip: None },
        TileItem { title: "空洞骑士".into(), subtitle: Some("Steam".into()), installed: true, platform: Some(Platform::Epic), badge: None, cover: None, tip: None },
        TileItem { title: "Elden Ring".into(), subtitle: Some("Steam".into()), installed: false, platform: None, badge: Some(BadgeKind::Upd), cover: None, tip: Some("FLiNG 有新版本 2026-07-01".into()) },
        TileItem { title: "Control".into(), subtitle: Some("Epic".into()), installed: true, platform: Some(Platform::Pc), badge: None, cover: None, tip: None },
        TileItem { title: "Cyberpunk 2077".into(), subtitle: Some("GOG".into()), installed: false, platform: None, badge: None, cover: None, tip: None },
        TileItem { title: "Stardew Valley".into(), subtitle: Some("Steam".into()), installed: true, platform: Some(Platform::Steam), badge: None, cover: None, tip: None },
    ];
    FrameSnapshot {
        mode,
        items,
        palette: Palette::resolve(Theme::System, true),
        selected: Some(0),
        toolbar: None,
        left: None,
        rightbar: None,
        list: None,
        status: None,
        scroll: tm_platform::win::render::ScrollFrame::default(),
        mouse: None,
        sb_drag: None,
        ctx_menu: None,
        tb_menu: None,
        fling: None,
        modal: None,
        input: None,
        progress: None,
        paths: None,
    }
}

fn main() {
    if let Err(e) = window::run(demo_frame(ViewMode::Tiles), true) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}