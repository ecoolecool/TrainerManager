//! 主题配色。浅色 = C# `ApplyPalette` 205 的逐色移植（v5.33 对齐）；
//! 深色 v0.9.6 起改为 Strata 风格：近黑背景、低对比柔和灰、细边框、克制蓝色强调。
//! 纯数据，无 Win32 依赖；D2D 渲染层把 `Color` 转成 DXGI_FORMAT_B8G8R8A8 色值。
use tm_core::config::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color(r, g, b)
    }
    /// 转 D2D/DXGI 常用的 0xAARRGGBB（不透明）。
    pub fn to_argb(self) -> u32 {
        0xFF00_0000 | (self.0 as u32) << 16 | (self.1 as u32) << 8 | self.2 as u32
    }
}

/// 与 C# `Col*` 字段一一对应的完整调色板。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: Color,
    pub panel: Color,
    pub border: Color,
    pub text: Color,
    pub sub_text: Color,
    pub accent: Color,
    pub accent_bg: Color,
    pub hover_bg: Color,
    pub input_bg: Color,
    pub btn_bg: Color,
    pub btn_border: Color,
    pub btn_hover: Color,
    pub btn_down: Color,
    pub card: Color,
    pub card_hover: Color,
    pub card_sel1: Color,
    pub card_sel2: Color,
    pub sel_text: Color,
    pub top1: Color,
    pub top2: Color,
    pub badge: Color,
    pub row_alt: Color,
    pub row: Color,
    pub row_text: Color,
    pub scroll_trough: Color,
    pub scroll_thumb: Color,
    pub scroll_thumb_hi: Color,
}

impl Palette {
    /// Strata 风格深色：近黑底 (#0E0E11)、面板 #151518、细边框、
    /// 主文近白、辅文中性灰、强调色收敛为柔和蓝 #3B82F6。
    pub fn dark() -> Self {
        Palette {
            bg: Color::rgb(0x0E, 0x0E, 0x11),
            panel: Color::rgb(0x15, 0x15, 0x18),
            border: Color::rgb(0x26, 0x26, 0x2C),
            text: Color::rgb(0xF3, 0xF3, 0xF5),
            sub_text: Color::rgb(0x8B, 0x8B, 0x93),
            accent: Color::rgb(0x3B, 0x82, 0xF6),
            accent_bg: Color::rgb(0x16, 0x23, 0x3A),
            hover_bg: Color::rgb(0x1E, 0x1E, 0x24),
            input_bg: Color::rgb(0x12, 0x12, 0x16),
            btn_bg: Color::rgb(0x20, 0x20, 0x26),
            btn_border: Color::rgb(0x32, 0x32, 0x39),
            btn_hover: Color::rgb(0x28, 0x28, 0x30),
            btn_down: Color::rgb(0x2E, 0x2E, 0x36),
            card: Color::rgb(0x19, 0x19, 0x20),
            card_hover: Color::rgb(0x21, 0x21, 0x2A),
            card_sel1: Color::rgb(0x25, 0x63, 0xEB),
            card_sel2: Color::rgb(0x1D, 0x4E, 0xD8),
            sel_text: Color::rgb(0xFF, 0xFF, 0xFF),
            top1: Color::rgb(0x16, 0x16, 0x1B),
            top2: Color::rgb(0x12, 0x12, 0x16),
            badge: Color::rgb(0xE5, 0x48, 0x4D),
            row_alt: Color::rgb(0x17, 0x17, 0x1C),
            row: Color::rgb(0x13, 0x13, 0x17),
            row_text: Color::rgb(0xDA, 0xDA, 0xE0),
            scroll_trough: Color::rgb(0x15, 0x15, 0x1A),
            scroll_thumb: Color::rgb(0x33, 0x33, 0x3B),
            scroll_thumb_hi: Color::rgb(0x46, 0x46, 0x4F),
        }
    }

    pub fn light() -> Self {
        Palette {
            bg: Color::rgb(0xEC, 0xEC, 0xF1),
            panel: Color::rgb(0xFF, 0xFF, 0xFF),
            border: Color::rgb(0xD9, 0xD9, 0xDE),
            text: Color::rgb(0x1D, 0x1D, 0x1F),
            sub_text: Color::rgb(0x86, 0x86, 0x8B),
            accent: Color::rgb(0x00, 0x7A, 0xFF),
            accent_bg: Color::rgb(0xD6, 0xE7, 0xFF),
            hover_bg: Color::rgb(0xF0, 0xF0, 0xF5),
            input_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            btn_bg: Color::rgb(0xFF, 0xFF, 0xFF),
            btn_border: Color::rgb(0xD9, 0xD9, 0xDE),
            btn_hover: Color::rgb(0xF2, 0xF2, 0xF7),
            btn_down: Color::rgb(0xE5, 0xE5, 0xEA),
            card: Color::rgb(0xFF, 0xFF, 0xFF),
            card_hover: Color::rgb(0xF0, 0xF0, 0xF5),
            card_sel1: Color::rgb(0x2B, 0x8B, 0xFF),
            card_sel2: Color::rgb(0x0A, 0x6F, 0xE8),
            sel_text: Color::rgb(0xFF, 0xFF, 0xFF),
            top1: Color::rgb(0xF6, 0xF6, 0xFA),
            top2: Color::rgb(0xE9, 0xE9, 0xEF),
            badge: Color::rgb(0xFF, 0x3B, 0x30),
            row_alt: Color::rgb(0xF7, 0xF7, 0xFA),
            row: Color::rgb(0xFF, 0xFF, 0xFF),
            row_text: Color::rgb(0x1D, 0x1D, 0x1F),
            scroll_trough: Color::rgb(0xED, 0xED, 0xF2),
            scroll_thumb: Color::rgb(0xC4, 0xC4, 0xCA),
            scroll_thumb_hi: Color::rgb(0xA9, 0xA9, 0xAF),
        }
    }

    /// 三态解析：System 跟随系统，Dark/Light 强制。
    pub fn resolve(theme: Theme, system_dark: bool) -> Palette {
        match theme {
            Theme::System => {
                if system_dark {
                    Palette::dark()
                } else {
                    Palette::light()
                }
            }
            Theme::Dark => Palette::dark(),
            Theme::Light => Palette::light(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_palette_strata_style() {
        let d = Palette::dark();
        assert_eq!(d.bg, Color::rgb(0x0E, 0x0E, 0x11));
        assert_eq!(d.accent, Color::rgb(0x3B, 0x82, 0xF6));
        assert_eq!(d.badge, Color::rgb(0xE5, 0x48, 0x4D));
        assert_eq!(d.row_text, Color::rgb(0xDA, 0xDA, 0xE0));
        assert_eq!(d.scroll_thumb_hi, Color::rgb(0x46, 0x46, 0x4F));
    }

    #[test]
    fn light_palette_matches_csharp() {
        let l = Palette::light();
        assert_eq!(l.bg, Color::rgb(0xEC, 0xEC, 0xF1));
        assert_eq!(l.accent, Color::rgb(0x00, 0x7A, 0xFF));
        assert_eq!(l.badge, Color::rgb(0xFF, 0x3B, 0x30));
        assert_eq!(l.card_sel2, Color::rgb(0x0A, 0x6F, 0xE8));
    }

    #[test]
    fn resolve_three_states() {
        assert_eq!(Palette::resolve(Theme::Dark, false), Palette::dark());
        assert_eq!(Palette::resolve(Theme::Light, true), Palette::light());
        assert_eq!(Palette::resolve(Theme::System, true), Palette::dark());
        assert_eq!(Palette::resolve(Theme::System, false), Palette::light());
    }

    #[test]
    fn argb_conversion() {
        assert_eq!(Color::rgb(0x0A, 0x84, 0xFF).to_argb(), 0xFF0A84FF);
    }
}