//! 名称清洗/分词/归一化（C# `CleanGameName` 1371、`FormatSize` 1398、
//! `SanitizeFileName` 1468、`HasCjk` 2263、`TokenizeWords` 2272、`NormName` 2452、
//! `FlingNormalize` 3076）。
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

/// 去掉 UTF-8 BOM（C# `File.WriteAllText` 带 BOM 写出的旧 txt，
/// Rust `read_to_string` 不会自动剥离；所有旧文件解析入口都要先过这里）。
pub fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// Windows 非法文件名字符 + 控制字符（对齐 `Path.GetInvalidFileNameChars`）。
fn is_invalid_file_char(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20
}

/// 近似 Unicode 组合符（NFKD 后用于丢弃变音符号；C# 用 NonSpacingMark 类别）。
fn is_combining_approx(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

/// C# `CleanGameName`：截掉 ".v1"/" v1" 版本号与 ".Plus"/".Trainer" 后缀。
pub fn clean_game_name(name: &str) -> String {
    let lower = name.to_lowercase();
    if name.contains('.')
        && (lower.contains(".v") || lower.contains(".plus") || lower.contains(".trainer"))
    {
        let mut sb = String::new();
        for p in name.split('.') {
            let chars: Vec<char> = p.chars().collect();
            if chars.len() > 1 && matches!(chars[0], 'v' | 'V') && chars[1].is_ascii_digit() {
                break;
            }
            if p.to_lowercase().starts_with("plus") {
                break;
            }
            if p.to_lowercase().starts_with("trainer") {
                break;
            }
            if !sb.is_empty() {
                sb.push(' ');
            }
            sb.push_str(p);
        }
        if !sb.is_empty() {
            return sb;
        }
    }
    let cs: Vec<char> = name.chars().collect();
    if cs.len() >= 3 {
        for i in 0..cs.len() - 2 {
            if cs[i].is_whitespace()
                && matches!(cs[i + 1], 'v' | 'V')
                && cs[i + 2].is_ascii_digit()
            {
                return cs[..i].iter().collect::<String>().trim().to_string();
            }
        }
    }
    name.trim().to_string()
}

/// C# `FormatSize`：0.0 GB / 0.0 MB / 0 KB / B。
/// 注意：C# 原版 GB 分支误除以 1048576（1GB 显示成 "1024.0 GB"），
/// 此处为有意修正，其余档位与原版一致。
pub fn format_size(n: u64) -> String {
    if n >= 1073741824 {
        format!("{:.1} GB", n as f64 / 1073741824.0)
    } else if n >= 1048576 {
        format!("{:.1} MB", n as f64 / 1048576.0)
    } else if n >= 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{} B", n)
    }
}

/// C# `SanitizeFileName`：非法字符与 '.' 换 '_'，trim，截 80 字符。
pub fn sanitize_file_name(name: &str) -> String {
    let mut sb = String::new();
    for c in name.chars() {
        if is_invalid_file_char(c) || c == '.' {
            sb.push('_');
        } else {
            sb.push(c);
        }
    }
    let s = sb.trim().to_string();
    s.chars().take(80).collect()
}

/// C# `DownloadLatest` 里的 safeName：`title.Split(非法字符).Join(".")`
/// —— 每个非法字符逐替换为一个 '.'（相邻非法字符也各得一个 '.'）；
/// 结果为空时回退 "Trainer-FLiNG"。
pub fn sanitize_download_name(title: &str) -> String {
    let mapped: String = title
        .chars()
        .map(|c| if is_invalid_file_char(c) { '.' } else { c })
        .collect();
    if mapped.is_empty() {
        "Trainer-FLiNG".to_string()
    } else {
        mapped
    }
}

/// C# `HasCjk`。
pub fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| (c as u32) >= 0x4E00 && (c as u32) <= 0x9FFF)
}

/// C# `TokenizeWords`：NFKD 去组合符；字母/数字成词并小写，其余为分隔符。
pub fn tokenize_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for c in s.nfkd() {
        if is_combining_approx(c) {
            continue;
        }
        if c.is_alphabetic() || c.is_numeric() {
            for lc in c.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// C# `NormName`：仅保留字母/数字并小写（去空格标点，中英文均保留）。
pub fn norm_name(s: &str) -> String {
    let mut sb = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                sb.push(lc);
            }
        }
    }
    sb
}

/// C# 版本/破解组后缀剥离（`DetectPlatforms` 2754、`FindGameDir` 2920）：
/// 正则 `[._\-\s]+v\d[\w.\-]*$`（忽略大小写）——目录名末尾的
/// " v1.2.3" / ".v1.0.3128.1-P2P" 之类整体去掉。无后缀或剥空 → None。
pub fn strip_version_suffix(name: &str) -> Option<String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)[\._\-\s]+v\d[\w.\-]*$").unwrap());
    let t = re.replace(name, "").trim().to_string();
    if t.is_empty() || t == name {
        None
    } else {
        Some(t)
    }
}

/// C# `FlingNormalize`：仅保留 [a-z0-9]（比 NormName 更严，不含 CJK）。
pub fn fling_normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 归一化集合工具（C# `MatchNorm` 的 norm HashSet）。
pub fn norm_set(names: &[String]) -> HashSet<String> {
    names.iter().map(|n| norm_name(n)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_dotted_versions() {
        assert_eq!(clean_game_name("Hollow Knight.Silksong.v1.0"), "Hollow Knight Silksong");
        assert_eq!(clean_game_name("God of War.V1.2.Plus"), "God of War");
        assert_eq!(clean_game_name("Some Game.Trainer"), "Some Game");
    }

    #[test]
    fn clean_space_version() {
        assert_eq!(clean_game_name("Dying Light v1.5"), "Dying Light");
        assert_eq!(clean_game_name("Dying Light V12"), "Dying Light");
    }

    #[test]
    fn clean_plain_unchanged() {
        assert_eq!(clean_game_name("The Witcher 3 Wild Hunt"), "The Witcher 3 Wild Hunt");
        assert_eq!(clean_game_name("  Padded  "), "Padded");
    }

    #[test]
    fn format_size_units() {
        assert_eq!(format_size(1073741824), "1.0 GB");
        assert_eq!(format_size(1572864), "1.5 MB");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(512), "512 B");
    }

    #[test]
    fn sanitize_replaces_bad_and_dots() {
        assert_eq!(sanitize_file_name("a<b>:c/e\\f|g?h*i.j"), "a_b__c_e_f_g_h_i_j");
        let long: String = "x".repeat(100);
        assert_eq!(sanitize_file_name(&long).len(), 80);
    }

    #[test]
    fn download_name_invalid_to_dot() {
        // 每个非法字符各替换为一个 '.'（C# Split(invalid).Join(".")）
        assert_eq!(sanitize_download_name("HK Trainer 1.0"), "HK Trainer 1.0");
        assert_eq!(sanitize_download_name("a<>b"), "a..b");
        assert_eq!(sanitize_download_name("Trainer|X?"), "Trainer.X.");
        assert_eq!(sanitize_download_name("<<<"), "...");
        assert_eq!(sanitize_download_name(""), "Trainer-FLiNG");
        assert_eq!(sanitize_download_name("***"), "...");
    }

    #[test]
    fn cjk_detection() {
        assert!(has_cjk("空洞骑士"));
        assert!(!has_cjk("Hollow Knight"));
    }

    #[test]
    fn tokenize_diacritics_equivalent() {
        assert_eq!(tokenize_words("Ragnarök"), tokenize_words("Ragnarok"));
        assert_eq!(
            tokenize_words("Hollow Knight: Silksong"),
            vec!["hollow", "knight", "silksong"]
        );
        assert!(tokenize_words("").is_empty());
    }

    #[test]
    fn norm_and_fling_normalize() {
        assert_eq!(norm_name("Hollow Knight: Silksong"), "hollowknightsilksong");
        assert_eq!(norm_name("空洞骑士"), "空洞骑士");
        assert_eq!(fling_normalize("Hollow Knight: Silksong"), "hollowknightsilksong");
        assert_eq!(fling_normalize("空洞骑士"), "");
    }

    #[test]
    fn strip_version_suffix_cases() {
        assert_eq!(
            strip_version_suffix("Heros.Adventure.Road.to.Passion.v1.2.0327b73-P2P"),
            Some("Heros.Adventure.Road.to.Passion".to_string())
        );
        assert_eq!(
            strip_version_suffix("Legend.of.Mortal.v1.0.3128.1"),
            Some("Legend.of.Mortal".to_string())
        );
        assert_eq!(strip_version_suffix("Dying Light v12"), Some("Dying Light".to_string()));
        assert_eq!(strip_version_suffix("Path.of.Kung.Fu.v1.0.0.5"), Some("Path.of.Kung.Fu".to_string()));
        // 无后缀 / 会剥空 → None
        assert_eq!(strip_version_suffix("Silver Pines"), None);
        assert_eq!(strip_version_suffix("v1.0"), None);
    }
}