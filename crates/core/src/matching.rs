//! 名称匹配评分与候选选优（C# `NameMatchScore` 2294、`UnescapeJsonString` 2329、
//! `CleanHtmlTitle` 2338、`PickBestAppId` 2347）。
use crate::naming::tokenize_words;

/// 虚词/冠词：多出来的这些词不算"无关词"（"The Witcher 3 Wild Hunt" 对查询
/// "Witcher 3" 只多出 wild/hunt 两个实词，属合理匹配）。
const FILLER_WORDS: [&str; 7] = ["the", "a", "an", "of", "in", "to", "and"];

/// 匹配评分（越低越好，-1 = 不可用），语义与 C# 注释逐条对齐：
/// 0 = 完全一致；1..99 = 查询词全命中且结果多出别的词；100+ = 结果名的词全在查询里。
/// v0.9.10：查询词全命中但结果多出的**实词**明显多于查询词数（> 查询词数 + 2）
/// 时判 -1 —— 防止 Steam 搜不到目标游戏（如下架）时把只沾边的 DLC/无关游戏
/// 当成封面来源（实例：搜 "Alan Wake 2" 只剩 "Beat Saber - Monstercat Mixtape
/// 2 - Alan Walker - 'Wake Up'" 一个候选，多出 6 个实词，旧规则会盲选它）。
/// 阈值留 +2 是给 "Silksong" → "Hollow Knight: Silksong" 这类单关键词搜索让路。
pub fn name_match_score(query: &str, name: &str) -> i32 {
    let qt = tokenize_words(query);
    let nt = tokenize_words(name);
    if qt.is_empty() || nt.is_empty() {
        return -1;
    }
    let q_hit = qt.iter().filter(|q| nt.iter().any(|n| n == *q)).count();
    if q_hit == qt.len() {
        if nt.len() == qt.len() {
            return 0;
        }
        let mut extra = 0;
        let mut extra_words = 0usize;
        for n in &nt {
            if !qt.iter().any(|q| q == n) {
                extra += if n.chars().count() > 2 { 2 } else { 1 };
                if !FILLER_WORDS.contains(&n.as_str()) {
                    extra_words += 1;
                }
            }
        }
        if extra_words > qt.len() + 2 {
            return -1;
        }
        return 1 + extra as i32;
    }
    let mut n_hit = 0;
    for n in &nt {
        if !qt.iter().any(|q| q == n) {
            return -1;
        }
        n_hit += 1;
    }
    100 + (qt.len() - n_hit) as i32
}

/// 反 JSON 转义（\uXXXX、\"、\/、\\），与 C# `UnescapeJsonString` 对齐。
pub fn unescape_json_string(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            match chars[i + 1] {
                'u' => {
                    if i + 5 < chars.len() {
                        let hex: String = chars[i + 2..i + 6].iter().collect();
                        if let Ok(cp) = u32::from_str_radix(&hex, 16) {
                            if let Some(c) = char::from_u32(cp) {
                                out.push(c);
                                i += 6;
                                continue;
                            }
                        }
                    }
                    out.push('\\');
                    i += 1;
                }
                '"' | '/' | '\\' => {
                    out.push(chars[i + 1]);
                    i += 2;
                }
                _ => {
                    out.push('\\');
                    i += 1;
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// C# `CleanHtmlTitle`：HTML 实体换空格。
pub fn clean_html_title(s: &str) -> String {
    s.replace("&amp;", " ")
        .replace("&#39;", " ")
        .replace("&quot;", " ")
        .replace("&nbsp;", " ")
        .replace("&ndash;", " ")
        .replace("&mdash;", " ")
        .replace("&hellip;", " ")
        .replace("&#x26;", " ")
}

/// 在候选 (id, name) 中挑评分最低者；全部 -1 时返回 None（不再盲取第一个）。
pub fn pick_best<I, S, F>(term: &str, candidates: I, name_of: F) -> Option<S>
where
    I: IntoIterator<Item = S>,
    F: Fn(&S) -> &str,
{
    let mut best: Option<S> = None;
    let mut best_score = i32::MAX;
    for c in candidates {
        let sc = name_match_score(term, name_of(&c));
        if sc >= 0 && sc < best_score {
            best_score = sc;
            best = Some(c);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_extra_words() {
        assert_eq!(name_match_score("Hollow Knight", "Hollow Knight"), 0);
        // 查询词全命中 + 多出 silksong（>2 字符 => 2 分）
        assert_eq!(name_match_score("Hollow Knight", "Hollow Knight: Silksong"), 3);
    }

    #[test]
    fn base_version_fallback() {
        // 搜 "Dying Light Enhanced Edition" 只有基础版：100 + (4-2)
        assert_eq!(name_match_score("Dying Light Enhanced Edition", "Dying Light"), 102);
        // 反过来结果多出两个长词：1 + 2 + 2
        assert_eq!(name_match_score("Dying Light", "Dying Light Enhanced Edition"), 5);
    }

    #[test]
    fn filler_words_dont_count_as_extra() {
        // 查询 "Witcher 3"，结果只多出实词 wild/hunt（"the" 是虚词）：仍可用
        assert_eq!(name_match_score("Witcher 3", "The Witcher 3 Wild Hunt"), 7);
    }

    #[test]
    fn too_many_unrelated_words_rejected() {
        // v0.9.10：Steam 已搜不到 "Alan Wake 2"（下架），storesearch 只剩一个
        // 沾边 DLC；查询词虽全命中，但结果多出 6 个实词 > 3+2 => 拒绝。
        // 对照：单关键词 "Silksong" 匹配 "Hollow Knight: Silksong"（多 2 实词）仍放行。
        assert_eq!(name_match_score("Silksong", "Hollow Knight: Silksong"), 5);
        assert_eq!(
            name_match_score(
                "Alan Wake 2",
                "Beat Saber - Monstercat Mixtape 2 - Alan Walker - Wake Up"
            ),
            -1
        );
        // 正常加长结果不受影响：实词多出 2 ≤ 查询 3
        assert_eq!(name_match_score("Alan Wake 2", "Alan Wake 2 Final Draft"), 5);
    }

    #[test]
    fn unusable_returns_minus_one() {
        assert_eq!(name_match_score("Hollow Knight", "空洞骑士"), -1);
        assert_eq!(name_match_score("", "Hollow Knight"), -1);
    }

    #[test]
    fn chinese_names() {
        assert_eq!(name_match_score("空洞骑士", "空洞骑士"), 0);
    }

    #[test]
    fn unescape() {
        assert_eq!(unescape_json_string("\\u58f0\\u540d"), "声名");
        assert_eq!(unescape_json_string("a\\\"b"), "a\"b");
        assert_eq!(unescape_json_string("http:\\/\\/x"), "http://x");
        assert_eq!(unescape_json_string("C:\\\\tmp"), "C:\\tmp");
    }

    #[test]
    fn html_entities() {
        assert_eq!(clean_html_title("A &amp; B&#39;C &mdash; D"), "A   B C   D");
    }

    #[test]
    fn pick_best_prefers_exact() {
        let cands = vec![
            ("1030300", "Hollow Knight: Silksong"),
            ("236850", "Hollow Knight"),
        ];
        let best = pick_best("Hollow Knight", &cands, |c| c.1);
        assert_eq!(best.map(|c| c.0), Some("236850"));
    }
}