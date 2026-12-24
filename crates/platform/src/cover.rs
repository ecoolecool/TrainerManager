//! 封面解码 / 降采样 / 置灰 / 占位图纯逻辑。
//! 对应 C#：`DownscaleCover` 1607、置灰 ColorMatrix 1766、`FnvHash` 1625、
//! `HueColor` 1632、`Initials` 1650、`DrawPlaceholderTile` 渐变 1686、
//! `DrawCover` 中心裁剪 1746。全部纯 CPU，可单测；上传 GPU 前需 `to_premultiplied`。
use image::{imageops, Rgba, RgbaImage};

/// C# `DownscaleCover`：宽 > 640 一律缩到 640 宽再缓存（显示区最大 96 逻辑像素）。
pub const COVER_MAX_W: u32 = 640;

/// 解码任意 image crate 支持的格式（png/jpeg/webp）为 RGBA8。
pub fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    image::load_from_memory(bytes).ok().map(|d| d.to_rgba8())
}

/// 等比缩放到 640 宽（C# HighQualityBicubic ≈ CatmullRom）。
pub fn downscale(img: &RgbaImage) -> RgbaImage {
    if img.width() <= COVER_MAX_W {
        return img.clone();
    }
    let h = std::cmp::max(
        1,
        (img.height() as f64 * COVER_MAX_W as f64 / img.width() as f64).round() as u32,
    );
    imageops::resize(img, COVER_MAX_W, h, imageops::FilterType::CatmullRom)
}

/// C# 置灰 ColorMatrix（v=0.35，alpha×0.55，偏移 0.15×255）。
/// float→byte 用截断（与 C# GDI+ ColorMatrix 转换一致）。
pub fn gray_pixel(r: u8, g: u8, b: u8, a: u8) -> Rgba<u8> {
    let v = 0.35f64;
    let f = |x: u8| ((x as f64) * v + 0.15 * 255.0).min(255.0) as u8;
    Rgba([f(r), f(g), f(b), ((a as f64) * 0.55) as u8])
}

pub fn gray_image(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        *p = gray_pixel(p[0], p[1], p[2], p[3]);
    }
    out
}

/// C# `FnvHash`：FNV-1a，按 UTF-16 码元迭代（C# `foreach char`），末位掩 0x7FFFFFFF。
pub fn fnv_hash(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for c in s.encode_utf16() {
        h = (h ^ c as u32).wrapping_mul(16777619);
    }
    h & 0x7FFF_FFFF
}

/// C# `HueColor`：HSV→RGB，`(int)` 截断语义保持一致。
pub fn hue_color(hue: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let hi = ((hue / 60.0) as i64).rem_euclid(6);
    let f = hue / 60.0 - hi as f64;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match hi {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// C# `Initials`：≥2 词取前两词首字母；否则取前 2 个字母数字字符；空则 "?"。
pub fn initials(game: &str) -> String {
    let words: Vec<&str> = game.split(' ').filter(|w| !w.is_empty()).collect();
    if words.len() >= 2 {
        let a = words[0].chars().next();
        let b = words[1].chars().next();
        let mut s = String::new();
        s.extend(a);
        s.extend(b);
        return s.to_uppercase();
    }
    let mut sb = String::new();
    for c in game.chars() {
        if sb.chars().count() >= 2 {
            break;
        }
        if c.is_alphanumeric() {
            sb.push(c);
        }
    }
    if sb.is_empty() {
        sb.push('?');
    }
    sb.to_uppercase()
}

/// 占位图配色（C# 1686-1687：hue=Fnv%360，c1=(.62,.95)，c2=(+45°, .72, .70)）。
pub fn placeholder_colors(game: &str) -> ((u8, u8, u8), (u8, u8, u8)) {
    let hue = (fnv_hash(game) % 360) as f64;
    (
        hue_color(hue, 0.62, 0.95),
        hue_color((hue + 45.0) % 360.0, 0.72, 0.70),
    )
}

fn lerp(a: u8, b: u8, t: f64) -> u8 {
    (a as f64 + (b as f64 - a as f64) * t).round().clamp(0.0, 255.0) as u8
}

/// 占位图 55° 线性渐变（C# LinearGradientBrush 55f：0° 水平向右、正向逆时针、
/// 屏幕 y 向下，故方向向量 (cos55°, -sin55°)）。
pub fn placeholder_gradient(size: u32, game: &str) -> RgbaImage {
    let (c1, c2) = placeholder_colors(game);
    let theta = 55.0f64.to_radians();
    let (cos_t, sin_t) = (theta.cos(), theta.sin());
    let span = (size as f64) * (cos_t.abs() + sin_t.abs());
    let mut img = RgbaImage::new(size, size);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let proj = x as f64 * cos_t - y as f64 * sin_t + (size as f64) * sin_t.abs();
        let t = (proj / span).clamp(0.0, 1.0);
        *p = Rgba([
            lerp(c1.0, c2.0, t),
            lerp(c1.1, c2.1, t),
            lerp(c1.2, c2.2, t),
            255,
        ]);
    }
    img
}

/// C# `DrawCover` 中心裁剪源矩形计算（1746-1763）。
pub fn center_crop(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (u32, u32, u32, u32) {
    let tr = dst_w as f64 / dst_h as f64;
    let sr = src_w as f64 / src_h as f64;
    if sr > tr {
        let sw = (src_h as f64 * tr) as u32;
        ((src_w - sw) / 2, 0, sw, src_h)
    } else {
        let sh = (src_w as f64 / tr) as u32;
        (0, (src_h - sh) / 2, src_w, sh)
    }
}

/// 缩略图：中心裁剪→方形缩放→可选置灰（对应 C# `ThumbBitmap` + 未安装置灰）。
pub fn cover_thumb(img: &RgbaImage, size: u32, gray: bool) -> RgbaImage {
    let (x, y, w, h) = center_crop(img.width(), img.height(), size, size);
    let crop = imageops::crop_imm(img, x, y, w, h).to_image();
    let thumb = imageops::resize(&crop, size, size, imageops::FilterType::CatmullRom);
    if gray {
        gray_image(&thumb)
    } else {
        thumb
    }
}

/// 预乘 alpha（D2D 上传前置灰图/封面都要走这一步）。
pub fn to_premultiplied(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let a = p[3] as u32;
        p[0] = (p[0] as u32 * a / 255) as u8;
        p[1] = (p[1] as u32 * a / 255) as u8;
        p[2] = (p[2] as u32 * a / 255) as u8;
    }
    out
}

/// v0.9.22：预乘 alpha + 转 BGRA 内存序，供 D2D 以 DXGI_FORMAT_B8G8R8A8_UNORM 上传。
/// 该格式按"首字节=蓝"读取缓冲；此前直接上传 RGBA 字节序导致红蓝互换，
/// 封面整体偏暗偏蓝。预乘对三通道对称，BGRA 序下数值不变、仅字节位置调换。
pub fn to_premul_bgra(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::with_capacity((img.width() * img.height()) as usize * 4);
    for p in img.pixels() {
        let a = p[3] as u32;
        out.push((p[2] as u32 * a / 255) as u8); // B
        out.push((p[1] as u32 * a / 255) as u8); // G
        out.push((p[0] as u32 * a / 255) as u8); // R
        out.push(p[3]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_deterministic_and_masked() {
        let h = fnv_hash("Hollow Knight");
        assert_eq!(h, fnv_hash("Hollow Knight"));
        assert!(h <= 0x7FFF_FFFF);
        assert_ne!(h, fnv_hash("Hollow Knight!"));
        // 中文不 panic、稳定
        assert_eq!(fnv_hash("空洞骑士"), fnv_hash("空洞骑士"));
    }

    #[test]
    fn initials_rules() {
        assert_eq!(initials("Hollow Knight"), "HK");
        assert_eq!(initials("Control"), "CO");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("  "), "?");
        assert_eq!(initials("空洞骑士"), "空洞");
        assert_eq!(initials("a b c"), "AB");
    }

    #[test]
    fn hue_color_primaries() {
        assert_eq!(hue_color(0.0, 1.0, 1.0), (255, 0, 0));
        assert_eq!(hue_color(120.0, 1.0, 1.0), (0, 255, 0));
        assert_eq!(hue_color(240.0, 1.0, 1.0), (0, 0, 255));
        // C# (int) 截断：0.95*255=242.25 → 242
        assert_eq!(hue_color(0.0, 0.0, 0.95), (242, 242, 242));
    }

    #[test]
    fn gray_matrix_values() {
        // 白不透明：0.35*255+38.25=127.5→截断 127；alpha 255*0.55=140.25→截断 140
        let p = gray_pixel(255, 255, 255, 255);
        assert_eq!(p, Rgba([127, 127, 127, 140]));
        assert_eq!(gray_pixel(0, 0, 0, 0), Rgba([38, 38, 38, 0]));
    }

    #[test]
    fn center_crop_rects() {
        assert_eq!(center_crop(100, 100, 50, 50), (0, 0, 100, 100));
        assert_eq!(center_crop(200, 100, 50, 50), (50, 0, 100, 100));
        assert_eq!(center_crop(100, 200, 50, 50), (0, 50, 100, 100));
        assert_eq!(center_crop(1920, 1080, 96, 96), (420, 0, 1080, 1080));
    }

    #[test]
    fn downscale_to_640() {
        let big = RgbaImage::new(1920, 1080);
        let small = downscale(&big);
        assert_eq!((small.width(), small.height()), (640, 360));
        let tiny = RgbaImage::new(100, 100);
        assert_eq!((downscale(&tiny).width(), downscale(&tiny).height()), (100, 100));
    }

    #[test]
    fn decode_roundtrip_png() {
        let mut img = RgbaImage::new(8, 8);
        img.put_pixel(0, 0, Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.get_pixel(0, 0), &Rgba([1, 2, 3, 255]));
        assert!(decode(b"not an image").is_none());
    }

    #[test]
    fn placeholder_gradient_shape_and_alpha() {
        let g = placeholder_gradient(64, "Hollow Knight");
        assert_eq!((g.width(), g.height()), (64, 64));
        assert!(g.pixels().all(|p| p[3] == 255));
        // 两端颜色应落在 c1/c2 之间
        let (c1, c2) = placeholder_colors("Hollow Knight");
        let a = g.get_pixel(0, 0).0;
        let _ = g.get_pixel(63, 63).0;
        let mins = [c1.0.min(c2.0), c1.1.min(c2.1), c1.2.min(c2.2)];
        let maxs = [c1.0.max(c2.0), c1.1.max(c2.1), c1.2.max(c2.2)];
        for (i, &v) in a.iter().enumerate().take(3) {
            assert!(v + 1 >= mins[i] && v <= maxs[i] + 1, "channel {i}: {v} not in [{}, {}]", mins[i], maxs[i]);
        }
    }

    #[test]
    fn cover_thumb_square_and_gray() {
        let img = RgbaImage::new(200, 100);
        let t = cover_thumb(&img, 96, false);
        assert_eq!((t.width(), t.height()), (96, 96));
        let g = cover_thumb(&img, 96, true);
        // 置灰后 RGB 三通道应一致（0.35v+38.25 对所有通道相同）
        for p in g.pixels() {
            assert_eq!(p[0], p[1]);
            assert_eq!(p[1], p[2]);
        }
    }

    #[test]
    fn premultiply() {
        let mut img = RgbaImage::new(1, 1);
        img.put_pixel(0, 0, Rgba([255, 128, 0, 128]));
        let p = to_premultiplied(&img).get_pixel(0, 0).0;
        assert_eq!(p, [128, 64, 0, 128]); // 255*128/255=128, 128*128/255=64
    }

    #[test]
    fn premul_bgra_byte_order() {
        // v0.9.22：D2D B8G8R8A8 缓冲按"首字节=蓝"读取；
        // 红色不透明像素应上传为 B=0,G=0,R=255,A=255 的内存序
        let mut img = RgbaImage::new(1, 1);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        assert_eq!(to_premul_bgra(&img), vec![0, 0, 255, 255]);
        // 半透明橙 (255,128,0,128)：BGRA 序 + 预乘
        let mut img = RgbaImage::new(1, 1);
        img.put_pixel(0, 0, Rgba([255, 128, 0, 128]));
        assert_eq!(to_premul_bgra(&img), vec![0, 64, 128, 128]);
    }
}