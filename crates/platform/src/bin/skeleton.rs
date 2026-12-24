//! Phase 3 骨架可执行体：双视图演示（封面图标墙 + 列表），验证
//! 窗口/D2D/清单嵌入/设备丢失恢复链路。Phase 4 由 tm-app 取代。
use tm_platform::theme::Palette;
use tm_platform::win::render::{FrameSnapshot, GameItem, TileItem, ViewMode};
use tm_platform::win::window;
use tm_core::model::{BadgeKind, Platform};
use tm_core::config::Theme;

fn demo_frame(mode: ViewMode) -> FrameSnapshot {
    let items = vec![
        TileItem { title: "Hollow Knight".into(), subtitle: Some("Steam".into()), installed: true, platform: Some(Platform::Steam), badge: Some(BadgeKind::Fling), cover: None, tip: None },
        TileItem { title: "空洞骑士".into(), subtitle: Some("Steam".into()), installed: true, platform: Some(Platform::Epic), badge: None, cover: None, tip: None },
        TileItem { title: "Elden Ring".into(), subtitle: Some("Steam".into()), installed: false, platform: None, badge: Some(BadgeKind::Upd), cover: None, tip: Some("FLiNG 有新版本 2026-07-01".into()) },
        TileItem { title: "Control".into(), subtitle: Some("Epic".into()), installed: true, platform: Some(Platform::Pc), badge: None, cover: None, tip: None },
        TileItem { title: "Cyberpunk 2077".into(), subtitle: Some("GOG".into()), installed: false, platform: None, badge: None, cover: None, tip: None },
        TileItem { title: "Stardew Valley".into(), subtitle: Some("Steam".into()), installed: true, platform: Some(Platform::Steam), badge: None, cover: None, tip: None },
    ];
    // v0.9.16 徽章同步演示：左列表 绿"新增"/红"有新版本"/平台标记 三种行。
    let left = Some(tm_platform::win::render::LeftFrame {
        header: "游戏列表 (3)".into(),
        items: vec![
            GameItem { title: "心灵杀手2".into(), cn: Some("Alan Wake 2".into()), count: 2, installed: true, installed_count: None, is_all: false, mark: Some((true, "12-24".into())), fling: None, platform: Some(Platform::Epic), cover: None },
            GameItem { title: "Halo Campaign Evolved".into(), cn: None, count: 2, installed: true, installed_count: None, is_all: false, mark: None, fling: Some("12-22".into()), platform: Some(Platform::Steam), cover: None },
            GameItem { title: "空洞骑士".into(), cn: Some("Hollow Knight".into()), count: 1, installed: true, installed_count: None, is_all: false, mark: None, fling: None, platform: Some(Platform::Steam), cover: None },
        ],
        selected: Some(1),
    });
    FrameSnapshot {
        mode,
        items,
        palette: Palette::resolve(Theme::System, true),
        selected: Some(0),
        toolbar: None,
        left,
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