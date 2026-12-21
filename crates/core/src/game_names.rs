//! 游戏中英文名映射（C# `GameCn` 字典 271、`LoadGameNames` 416、`ChineseName` 436、
//! `SaveGameName` 444、GameNames.txt 行格式 `英文名=中文名`）。
//! C# 字典用 `StringComparer.OrdinalIgnoreCase`：查找不区分大小写。
use std::collections::BTreeMap;

/// C# v5.33 内置映射，逐条搬运（键保持原样，查找时小写比较）。
pub fn builtin_cn_map() -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for (k, v) in BUILTIN {
        m.insert(k.to_string(), v.to_string());
    }
    m
}

/// OrdinalIgnoreCase 查找（C# `ChineseName`：未命中或空值返回 None）。
pub fn lookup_cn<'a>(map: &'a BTreeMap<String, String>, en: &str) -> Option<&'a str> {
    let key = en.to_lowercase();
    map.iter()
        .find(|(k, _)| k.to_lowercase() == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.trim().is_empty())
}

/// 解析 GameNames.txt：跳过空行与 `#`/`//` 注释；取第一个 `=`，两侧非空才收。
pub fn parse_game_names_txt(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let text = crate::naming::strip_bom(text);
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        let Some(eq) = t.find('=') else { continue };
        if eq == 0 || eq >= t.len() - 1 {
            continue;
        }
        let k = t[..eq].trim();
        let v = t[eq + 1..].trim();
        if !k.is_empty() && !v.is_empty() {
            out.push((k.to_string(), v.to_string()));
        }
    }
    out
}

/// 渲染为 GameNames.txt 行格式（C# `SaveGameName` 的追加/替换语义由调用方组合本函数）。
pub fn render_game_names_txt(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// C# `SaveGameName`（444）的文本语义：已有同键（OrdinalIgnoreCase）行则替换其值，
/// 否则追加一行 `en=cn`；其余行原样保留。调用方负责"值相同则跳过"的前置判断。
pub fn upsert_game_names_txt(existing: Option<&str>, en: &str, cn: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    if let Some(text) = existing {
        for line in text.lines() {
            if let Some(eq) = line.find('=') {
                if eq > 0 && line[..eq].trim().to_lowercase() == en.to_lowercase() {
                    lines.push(format!("{en}={cn}"));
                    replaced = true;
                    continue;
                }
            }
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(format!("{en}={cn}"));
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_lookup_case_insensitive() {
        let m = builtin_cn_map();
        assert_eq!(lookup_cn(&m, "Hollow Knight"), Some("空洞骑士"));
        assert_eq!(lookup_cn(&m, "hollow knight"), Some("空洞骑士"));
        assert_eq!(lookup_cn(&m, "HOLLOW KNIGHT"), Some("空洞骑士"));
        assert_eq!(lookup_cn(&m, "Not A Game"), None);
        assert!(m.len() >= 130);
    }

    #[test]
    fn txt_parse_and_render() {
        let text = "# comment\n// also\nHollow Knight = 空洞骑士\nBad\n=nope\nx=\n";
        let rows = parse_game_names_txt(text);
        assert_eq!(rows, vec![("Hollow Knight".to_string(), "空洞骑士".to_string())]);
        let mut m = BTreeMap::new();
        for (k, v) in rows {
            m.insert(k, v);
        }
        assert_eq!(render_game_names_txt(&m), "Hollow Knight=空洞骑士");
    }

    #[test]
    fn upsert_replace_and_append() {
        // 替换（键大小写不敏感；新行用调用方传入的键——C# 写 `e + "=" + c`）
        let out = upsert_game_names_txt(
            Some("Hollow Knight=旧名\nGod of War=战神\n"),
            "hollow knight",
            "空洞骑士",
        );
        assert_eq!(out, "hollow knight=空洞骑士\r\nGod of War=战神\r\n");
        // 追加
        let out2 = upsert_game_names_txt(Some("A=甲\r\n"), "B", "乙");
        assert_eq!(out2, "A=甲\r\nB=乙\r\n");
        // 空文件
        let out3 = upsert_game_names_txt(None, "C", "丙");
        assert_eq!(out3, "C=丙\r\n");
    }
}

/// 内置表（C# 273-412 逐行搬运）。
const BUILTIN: &[(&str, &str)] = &[
    ("007 First Light", "007：初露锋芒"),
    ("Age of Empires II Definitive Edition", "帝国时代2：决定版"),
    ("Age of Empires IV", "帝国时代4"),
    ("Alan Wake 2", "心灵杀手2"),
    ("Anno 1800", "纪元1800"),
    ("Assassin's Creed Syndicate", "刺客信条：枭雄"),
    ("Assassins Creed Black Flag Resynced", "刺客信条：黑旗 Resynced"),
    ("Assassins Creed IV Black Flag", "刺客信条4：黑旗"),
    ("Assassins Creed Mirage", "刺客信条：幻景"),
    ("Assassins Creed Odyssey", "刺客信条：奥德赛"),
    ("Assassins Creed Shadows", "刺客信条：影"),
    ("Assassins Creed Valhalla", "刺客信条：英灵殿"),
    ("Atomic Heart", "原子之心"),
    ("Avowed", "宣誓"),
    ("Baldurs Gate 3", "博德之门3"),
    ("Batman Arkham Knight", "蝙蝠侠：阿卡姆骑士"),
    ("Black Myth Wukong", "黑神话：悟空"),
    ("Blasphemous", "渎神"),
    ("Blasphemous 2", "渎神2"),
    ("Bloodstained Ritual of the Night", "血污：夜之仪式"),
    ("Bright Memory Infinite", "光明记忆：无限"),
    ("Call of Duty Modern Warfare Remastered", "使命召唤4：现代战争 重制版"),
    ("Chinese Parents", "中国式家长"),
    ("Clair Obscur Expedition 33", "光与影：33号远征队"),
    ("Code Vein II", "噬血代码2"),
    ("Command and Conquer Remastered Collection", "命令与征服 重制版合集"),
    ("Control", "控制"),
    ("Crimson Desert", "红色沙漠"),
    ("Crimson Desert Enhanced", "红色沙漠：增强版"),
    ("Crisis Core Final Fantasy VII Reunion", "最终幻想7：核心危机 重聚"),
    ("Cronos The New Dawn", "克洛诺斯：新黎明"),
    ("Cult of the Lamb", "咩咩启示录"),
    ("Cyberpunk 2077", "赛博朋克2077"),
    ("Dark Souls III", "黑暗之魂3"),
    ("Darkest Dungeon II", "暗黑地牢2"),
    ("Days Gone", "往日不再"),
    ("Dead Space Remake", "死亡空间 重制版"),
    ("Death Stranding Directors Cut", "死亡搁浅 导演剪辑版"),
    ("Death Stranding 2 On the Beach", "死亡搁浅2"),
    ("Devil May Cry 1 HD", "鬼泣1 HD"),
    ("Devil May Cry 4 Special Edition", "鬼泣4 特别版"),
    ("Devil May Cry 5", "鬼泣5"),
    ("Disco Elysium", "极乐迪斯科"),
    ("DOOM The Dark Ages", "毁灭战士：黑暗时代"),
    ("Dragon Age The Veilguard", "龙腾世纪：影障守护者"),
    ("Dragons Dogma 2", "龙之信条2"),
    ("Dying Light 2 Stay Human", "消逝的光芒2 人与仁之战"),
    ("Dying Light Enhanced Edition", "消逝的光芒 决定版"),
    ("Dying Light The Beast", "消逝的光芒：困兽"),
    ("Dynasty Warriors Origins", "真三国无双：起源"),
    ("Elden Ring Nightreign", "艾尔登法环：黑夜君临"),
    ("Escape from Duckov", "逃离鸭科夫"),
    ("Europa Universalis V", "欧陆风云5"),
    ("F.I.S.T. Forged In Shadow Torch", "暗影火炬城"),
    ("Far Cry 6", "孤岛惊魂6"),
    ("Final Fantasy VI Pixel Remaster", "最终幻想6：像素重制版"),
    ("Final Fantasy VII Rebirth", "最终幻想7：重生"),
    ("Final Fantasy VII Remake Intergrade", "最终幻想7 重制版 Intergrade"),
    ("Final Fantasy XVI", "最终幻想16"),
    ("Frostpunk", "冰汽时代"),
    ("Ghost of Tsushima", "对马岛之魂"),
    ("Ghostwire Tokyo", "幽灵线：东京"),
    ("God of War", "战神"),
    ("God of War Ragnarok", "战神：诸神黄昏"),
    ("Granblue Fantasy Relink", "碧蓝幻想：Relink"),
    ("Grand Theft Auto V", "侠盗猎车手5"),
    ("Grand Theft Auto V Enhanced", "侠盗猎车手5 升级版"),
    ("Hades", "哈迪斯"),
    ("Hades II", "哈迪斯2"),
    ("HITMAN 3", "杀手3"),
    ("Hogwarts Legacy", "霍格沃茨之遗"),
    ("Hollow Knight", "空洞骑士"),
    ("Hollow Knight Silksong", "空洞骑士：丝之歌"),
    ("Horizon Forbidden West Complete Edition", "地平线：西之绝境 完全版"),
    ("Horizon Zero Dawn Complete Edition", "地平线：零之曙光 完全版"),
    ("Horizon Zero Dawn Remastered", "地平线：零之曙光 重制版"),
    ("Kingdom Come Deliverance II", "天国：拯救2"),
    ("Kingdom Rush Vengeance Tower Defense", "王国保卫战：复仇"),
    ("Lies of P", "匹诺曹的谎言"),
    ("Lost Soul Aside", "失落之魂"),
    ("Mafia Definitive Edition", "黑手党：决定版"),
    ("Mafia II Definitive Edition", "黑手党2 决定版"),
    ("Mafia III Definitive Edition", "黑手党3 决定版"),
    ("Magicraft", "魔法工艺"),
    ("Marvels Spider Man Miles Morales", "漫威蜘蛛侠：迈尔斯·莫拉莱斯"),
    ("Marvels Spider Man Remastered", "漫威蜘蛛侠 重制版"),
    ("Metal Gear Solid Delta Snake Eater", "合金装备Δ：食蛇者"),
    ("Metal Gear Solid V The Phantom Pain", "合金装备5：幻痛"),
    ("Metaphor ReFantazio", "暗喻幻想：ReFantazio"),
    ("Might and Magic Heroes VII", "魔法门之英雄无敌7"),
    ("Mortal Shell II", "致命躯壳2"),
    ("NieR Automata", "尼尔：机械纪元"),
    ("NieR Replicant", "尼尔：人工生命"),
    ("Ninja Gaiden 2 Black", "忍者龙剑传2 黑之章"),
    ("Ninja Gaiden 4", "忍者龙剑传4"),
    ("Nioh 2 The Complete Edition", "仁王2 完全版"),
    ("Nioh 3", "仁王3"),
    ("Nioh Complete Edition", "仁王 完全版"),
    ("Red Dead Redemption", "荒野大镖客：救赎"),
    ("Red Dead Redemption 2", "荒野大镖客：救赎2"),
    ("Remnant II", "遗迹2"),
    ("Resident Evil 0 HD REMASTER", "生化危机0 HD重制版"),
    ("Resident Evil 2", "生化危机2"),
    ("Resident Evil 3", "生化危机3"),
    ("Resident Evil 4", "生化危机4"),
    ("Resident Evil 7 Biohazard", "生化危机7"),
    ("Resident Evil Requiem", "生化危机：安魂曲"),
    ("Resident Evil Village", "生化危机：村庄"),
    ("Rise of the Tomb Raider", "古墓丽影：崛起"),
    ("Romance of the Three Kingdoms 8 Remake", "三国志8 重制版"),
    ("Romance of the Three Kingdoms XIV", "三国志14"),
    ("S.T.A.L.K.E.R. 2 Heart of Chornobyl", "潜行者2：切尔诺贝利之心"),
    ("Sands of Salzaar", "部落与弯刀"),
    ("Shadow of the Tomb Raider", "古墓丽影：暗影"),
    ("Sid Meiers Civilization VI", "文明6"),
    ("Silent Hill 2", "寂静岭2"),
    ("Silent Hill f", "寂静岭f"),
    ("Starfield", "星空"),
    ("Stellar Blade", "星刃"),
    ("Sultans Game", "苏丹的游戏"),
    ("Tale of Immortal", "鬼谷八荒"),
    ("The Callisto Protocol", "木卫四协议"),
    ("The Elder Scrolls IV Oblivion Remastered", "上古卷轴4：湮灭 重制版"),
    ("The First Berserker Khazan", "第一狂战士：卡赞"),
    ("The Last of Us Part I", "最后生还者 第一部分"),
    ("The Last of Us Part II Remastered", "最后生还者 第二部 重制版"),
    ("The Outer Worlds 2", "天外世界2"),
    ("The Sinking City 2", "沉没之城2"),
    ("The Witcher 3 Wild Hunt", "巫师3 狂猎"),
    ("The Witcher 3 Wild Hunt Remastered", "巫师3 狂猎 重制版"),
    ("This War of Mine", "这是我的战争"),
    ("UNCHARTED Legacy of Thieves Collection", "神秘海域：盗贼传奇合集"),
    ("Uncharted Waters IV HD Version", "大航海时代4 HD版"),
    ("Wandering Sword", "逸剑风云决"),
    ("Warhammer 40000 Rogue Trader", "战锤40K：行商浪人"),
    ("Warm Snow", "暖雪"),
    ("Wo Long Fallen Dynasty", "卧龙：苍天陨落"),
    ("World War Z", "僵尸世界大战"),
    ("Wuchang Fallen Feathers", "明末：渊虚之羽"),
    ("Ys X Proud Nordics", "伊苏X -北境历险-"),
];