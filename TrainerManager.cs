// TrainerManager.cs v2 - 游戏修改器管理器（带封面缩略图 + 现代化界面）
// 编译: csc /target:winexe /out:TrainerManager.exe TrainerManager.cs
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Drawing.Text;
using System.Globalization;
using System.IO;
using System.Net;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;

namespace TrainerManager
{
    // Win32 消息辅助
    internal static class Native
    {
        [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
        [DllImport("user32.dll")] public static extern int SendMessage(IntPtr hWnd, uint Msg, int wParam, int lParam);
        [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);

        private static int _sbw = 0;
        public static int ScrollBarW()
        {
            if (_sbw == 0) { _sbw = GetSystemMetrics(2); if (_sbw < 10) _sbw = 17; }
            return _sbw;
        }

        // 列表视图当前第一可见行索引（LVM_GETTOPINDEX 在本机不可靠，改用 TopItem）
        public static int GetTop(ListView lv)
        {
            if (!lv.IsHandleCreated) return 0;
            try { if (lv.TopItem != null) return lv.TopItem.Index; }
            catch { }
            return 0;
        }

        // 让列表视图滚动到第 t 行尽量靠顶部（无原生滚动条时也可用）
        public static void ScrollTo(ListView lv, int t)
        {
            if (lv.Items.Count == 0) return;
            if (t < 0) t = 0;
            if (t > lv.Items.Count - 1) t = lv.Items.Count - 1;
            int cur = GetTop(lv);
            if (t == cur) return;
            // 先尝试 WM_VSCROLL + SB_THUMBTRACK（0x115, wParam = 位置<<16 | 5）
            SendMessage(lv.Handle, 0x0115, (IntPtr)((t << 16) | 5), IntPtr.Zero);
            if (GetTop(lv) == cur)
            {
                // 兜底：确保目标行进入可见区域（最小滚动）
                if (t < lv.Items.Count) lv.Items[t].EnsureVisible();
            }
        }
    }

    // 自绘深色垂直滚动条：盖在列表原生滚动条上方遮住白色（滚动交互由列表原生处理）
    internal class DarkVScroll : Control
    {
        public int Count = 1;   // 总行数
        public int Page = 10;   // 可见行数
        public int Pos = 0;     // 当前顶部行
        public Action<int> OnScrollTo;
        private bool dragging;
        private int dragOffset;

        internal static Color ColTrough = Color.FromArgb(0x2E, 0x2E, 0x33);
        internal static Color ColThumb = Color.FromArgb(0x5A, 0x5A, 0x61);
        internal static Color ColThumbHi = Color.FromArgb(0x74, 0x74, 0x7C);

        public DarkVScroll()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw, true);
            Width = 14;
            BackColor = ColTrough;
        }

        private int ThumbLen()
        {
            int t = (int)((double)Height * Page / (Count <= 0 ? 1 : Count));
            if (t < 30) t = 30;
            if (t > Height) t = Height;
            return t;
        }

        private Rectangle ThumbRect()
        {
            int thumb = ThumbLen();
            int range = Count - Page;
            if (range < 0) range = 0;
            int top = Pos;
            if (top > range) top = range;
            if (top < 0) top = 0;
            int y = range <= 0 ? 0 : (int)((double)top / range * (Height - thumb));
            return new Rectangle(2, y, Width - 4, thumb);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            e.Graphics.Clear(ColTrough);
            Rectangle r = ThumbRect();
            using (SolidBrush b = new SolidBrush(dragging ? ColThumbHi : ColThumb))
                e.Graphics.FillRectangle(b, r);
        }

        private void Request(int newTop)
        {
            if (OnScrollTo != null) OnScrollTo(newTop);
        }

        protected override void OnMouseDown(MouseEventArgs e)
        {
            base.OnMouseDown(e);
            Focus();
            Rectangle r = ThumbRect();
            if (r.Contains(e.Location)) { dragging = true; dragOffset = e.Y - r.Y; Capture = true; }
            else
            {
                int center = (int)((double)e.Y / Height * Count);
                Request(center - Page / 2);
            }
        }

        protected override void OnMouseMove(MouseEventArgs e)
        {
            base.OnMouseMove(e);
            if (!dragging) return;
            int thumb = ThumbLen();
            int track = Height - thumb;
            if (track <= 0) return;
            int y = e.Y - dragOffset;
            if (y < 0) y = 0;
            if (y > track) y = track;
            int range = Count - Page;
            if (range < 0) range = 0;
            Request(range <= 0 ? 0 : (int)((double)y / track * range));
        }

        protected override void OnMouseUp(MouseEventArgs e)
        {
            base.OnMouseUp(e);
            dragging = false;
        }

        protected override void OnMouseWheel(MouseEventArgs e)
        {
            base.OnMouseWheel(e);
            Request(Pos + (e.Delta > 0 ? -3 : 3));
        }
    }

    public class Entry
    {
        public string Game;
        public string Path;
        public string Name;
        public long Size;
        public DateTime Modified;
    }

    public class FlingInfo
    {
        public string Link = "";
        public DateTime Modified = DateTime.MinValue;
        public bool HasUpdate;
        public bool Seen;
    }

    public class MainForm : Form
    {
        // ---------- 配色（macOS 风格 · 深/浅双主题） ----------
        internal static string ThemeMode = "auto";   // dark / light / auto（跟随后者=系统应用模式）
        internal static bool IsDark = true;
        internal static Color ColBg        = Color.FromArgb(0x1E, 0x1E, 0x23);
        internal static Color ColPanel     = Color.FromArgb(0x29, 0x29, 0x2E);
        internal static Color ColBorder    = Color.FromArgb(0x1B, 0x1B, 0x1F);
        internal static Color ColText      = Color.FromArgb(0xF2, 0xF2, 0xF7);
        internal static Color ColSubText   = Color.FromArgb(0x98, 0x98, 0x9D);
        internal static Color ColAccent    = Color.FromArgb(0x0A, 0x84, 0xFF);
        internal static Color ColAccentBg  = Color.FromArgb(0x1D, 0x3A, 0x5F);
        internal static Color ColHoverBg   = Color.FromArgb(0x37, 0x37, 0x3D);
        internal static Color ColInputBg   = Color.FromArgb(0x1E, 0x1E, 0x23);
        internal static Color ColBtnBg     = Color.FromArgb(0x48, 0x48, 0x4E);
        internal static Color ColBtnBorder = Color.FromArgb(0x5A, 0x5A, 0x60);
        internal static Color ColBtnHover  = Color.FromArgb(0x52, 0x52, 0x58);
        internal static Color ColBtnDown   = Color.FromArgb(0x5C, 0x5C, 0x62);
        internal static Color ColCard      = Color.FromArgb(0x2E, 0x2E, 0x34);
        internal static Color ColCardHover = Color.FromArgb(0x37, 0x37, 0x3D);
        internal static Color ColCardSel1  = Color.FromArgb(0x0F, 0x87, 0xFF);
        internal static Color ColCardSel2  = Color.FromArgb(0x0A, 0x6F, 0xE0);
        internal static Color ColSelText   = Color.FromArgb(0xFF, 0xFF, 0xFF);
        internal static Color ColTop1      = Color.FromArgb(0x33, 0x33, 0x38);
        internal static Color ColTop2      = Color.FromArgb(0x2A, 0x2A, 0x2F);
        internal static Color ColBadge     = Color.FromArgb(0xE5, 0x48, 0x4D);
        internal static Color ColRowAlt    = Color.FromArgb(0x2D, 0x2D, 0x33);
        internal static Color ColRow       = Color.FromArgb(0x29, 0x29, 0x2E);
        internal static Color ColRowText   = Color.FromArgb(0xD8, 0xDC, 0xE3);

        // 在构建任何控件之前调用，按主题写入全部颜色
        internal static void ApplyPalette()
        {
            if (IsDark)
            {
                ColBg        = Color.FromArgb(0x1E, 0x1E, 0x23);
                ColPanel     = Color.FromArgb(0x29, 0x29, 0x2E);
                ColBorder    = Color.FromArgb(0x1B, 0x1B, 0x1F);
                ColText      = Color.FromArgb(0xF2, 0xF2, 0xF7);
                ColSubText   = Color.FromArgb(0x98, 0x98, 0x9D);
                ColAccent    = Color.FromArgb(0x0A, 0x84, 0xFF);
                ColAccentBg  = Color.FromArgb(0x1D, 0x3A, 0x5F);
                ColHoverBg   = Color.FromArgb(0x37, 0x37, 0x3D);
                ColInputBg   = Color.FromArgb(0x1E, 0x1E, 0x23);
                ColBtnBg     = Color.FromArgb(0x48, 0x48, 0x4E);
                ColBtnBorder = Color.FromArgb(0x5A, 0x5A, 0x60);
                ColBtnHover  = Color.FromArgb(0x52, 0x52, 0x58);
                ColBtnDown   = Color.FromArgb(0x5C, 0x5C, 0x62);
                ColCard      = Color.FromArgb(0x2E, 0x2E, 0x34);
                ColCardHover = Color.FromArgb(0x37, 0x37, 0x3D);
                ColCardSel1  = Color.FromArgb(0x0F, 0x87, 0xFF);
                ColCardSel2  = Color.FromArgb(0x0A, 0x6F, 0xE0);
                ColSelText   = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColTop1      = Color.FromArgb(0x33, 0x33, 0x38);
                ColTop2      = Color.FromArgb(0x2A, 0x2A, 0x2F);
                ColBadge     = Color.FromArgb(0xE5, 0x48, 0x4D);
                ColRowAlt    = Color.FromArgb(0x2D, 0x2D, 0x33);
                ColRow       = Color.FromArgb(0x29, 0x29, 0x2E);
                ColRowText   = Color.FromArgb(0xD8, 0xDC, 0xE3);
                DarkVScroll.ColTrough   = Color.FromArgb(0x2E, 0x2E, 0x33);
                DarkVScroll.ColThumb    = Color.FromArgb(0x5A, 0x5A, 0x61);
                DarkVScroll.ColThumbHi  = Color.FromArgb(0x74, 0x74, 0x7C);
            }
            else
            {
                ColBg        = Color.FromArgb(0xEC, 0xEC, 0xF1);
                ColPanel     = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColBorder    = Color.FromArgb(0xD9, 0xD9, 0xDE);
                ColText      = Color.FromArgb(0x1D, 0x1D, 0x1F);
                ColSubText   = Color.FromArgb(0x86, 0x86, 0x8B);
                ColAccent    = Color.FromArgb(0x00, 0x7A, 0xFF);
                ColAccentBg  = Color.FromArgb(0xD6, 0xE7, 0xFF);
                ColHoverBg   = Color.FromArgb(0xF0, 0xF0, 0xF5);
                ColInputBg   = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColBtnBg     = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColBtnBorder = Color.FromArgb(0xD9, 0xD9, 0xDE);
                ColBtnHover  = Color.FromArgb(0xF2, 0xF2, 0xF7);
                ColBtnDown   = Color.FromArgb(0xE5, 0xE5, 0xEA);
                ColCard      = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColCardHover = Color.FromArgb(0xF0, 0xF0, 0xF5);
                ColCardSel1  = Color.FromArgb(0x2B, 0x8B, 0xFF);
                ColCardSel2  = Color.FromArgb(0x0A, 0x6F, 0xE8);
                ColSelText   = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColTop1      = Color.FromArgb(0xF6, 0xF6, 0xFA);
                ColTop2      = Color.FromArgb(0xE9, 0xE9, 0xEF);
                ColBadge     = Color.FromArgb(0xFF, 0x3B, 0x30);
                ColRowAlt    = Color.FromArgb(0xF7, 0xF7, 0xFA);
                ColRow       = Color.FromArgb(0xFF, 0xFF, 0xFF);
                ColRowText   = Color.FromArgb(0x1D, 0x1D, 0x1F);
                DarkVScroll.ColTrough   = Color.FromArgb(0xED, 0xED, 0xF2);
                DarkVScroll.ColThumb    = Color.FromArgb(0xC4, 0xC4, 0xCA);
                DarkVScroll.ColThumbHi  = Color.FromArgb(0xA9, 0xA9, 0xAF);
            }
        }

        // ---------- 游戏中英文名映射 ----------
        // 内置常用游戏中文名；可在 exe 旁的 GameNames.txt 里增改（每行：英文名=中文名，#开头为注释）
        internal static Dictionary<string, string> GameCn = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
        {
            { "007 First Light", "007：初露锋芒" },
            { "Age of Empires II Definitive Edition", "帝国时代2：决定版" },
            { "Age of Empires IV", "帝国时代4" },
            { "Alan Wake 2", "心灵杀手2" },
            { "Anno 1800", "纪元1800" },
            { "Assassin's Creed Syndicate", "刺客信条：枭雄" },
            { "Assassins Creed Black Flag Resynced", "刺客信条：黑旗 Resynced" },
            { "Assassins Creed IV Black Flag", "刺客信条4：黑旗" },
            { "Assassins Creed Mirage", "刺客信条：幻景" },
            { "Assassins Creed Odyssey", "刺客信条：奥德赛" },
            { "Assassins Creed Shadows", "刺客信条：影" },
            { "Assassins Creed Valhalla", "刺客信条：英灵殿" },
            { "Atomic Heart", "原子之心" },
            { "Avowed", "宣誓" },
            { "Baldurs Gate 3", "博德之门3" },
            { "Batman Arkham Knight", "蝙蝠侠：阿卡姆骑士" },
            { "Black Myth Wukong", "黑神话：悟空" },
            { "Blasphemous", "渎神" },
            { "Blasphemous 2", "渎神2" },
            { "Bloodstained Ritual of the Night", "血污：夜之仪式" },
            { "Bright Memory Infinite", "光明记忆：无限" },
            { "Call of Duty Modern Warfare Remastered", "使命召唤4：现代战争 重制版" },
            { "Chinese Parents", "中国式家长" },
            { "Clair Obscur Expedition 33", "光与影：33号远征队" },
            { "Code Vein II", "噬血代码2" },
            { "Command and Conquer Remastered Collection", "命令与征服 重制版合集" },
            { "Control", "控制" },
            { "Crimson Desert", "红色沙漠" },
            { "Crimson Desert Enhanced", "红色沙漠：增强版" },
            { "Crisis Core Final Fantasy VII Reunion", "最终幻想7：核心危机 重聚" },
            { "Cronos The New Dawn", "克洛诺斯：新黎明" },
            { "Cult of the Lamb", "咩咩启示录" },
            { "Cyberpunk 2077", "赛博朋克2077" },
            { "Dark Souls III", "黑暗之魂3" },
            { "Darkest Dungeon II", "暗黑地牢2" },
            { "Days Gone", "往日不再" },
            { "Dead Space Remake", "死亡空间 重制版" },
            { "Death Stranding Directors Cut", "死亡搁浅 导演剪辑版" },
            { "Death Stranding 2 On the Beach", "死亡搁浅2" },
            { "Devil May Cry 1 HD", "鬼泣1 HD" },
            { "Devil May Cry 4 Special Edition", "鬼泣4 特别版" },
            { "Devil May Cry 5", "鬼泣5" },
            { "Disco Elysium", "极乐迪斯科" },
            { "DOOM The Dark Ages", "毁灭战士：黑暗时代" },
            { "Dragon Age The Veilguard", "龙腾世纪：影障守护者" },
            { "Dragons Dogma 2", "龙之信条2" },
            { "Dying Light 2 Stay Human", "消逝的光芒2 人与仁之战" },
            { "Dying Light Enhanced Edition", "消逝的光芒 决定版" },
            { "Dying Light The Beast", "消逝的光芒：困兽" },
            { "Dynasty Warriors Origins", "真三国无双：起源" },
            { "Elden Ring Nightreign", "艾尔登法环：黑夜君临" },
            { "Escape from Duckov", "逃离鸭科夫" },
            { "Europa Universalis V", "欧陆风云5" },
            { "F.I.S.T. Forged In Shadow Torch", "暗影火炬城" },
            { "Far Cry 6", "孤岛惊魂6" },
            { "Final Fantasy VI Pixel Remaster", "最终幻想6：像素重制版" },
            { "Final Fantasy VII Rebirth", "最终幻想7：重生" },
            { "Final Fantasy VII Remake Intergrade", "最终幻想7 重制版 Intergrade" },
            { "Final Fantasy XVI", "最终幻想16" },
            { "Frostpunk", "冰汽时代" },
            { "Ghost of Tsushima", "对马岛之魂" },
            { "Ghostwire Tokyo", "幽灵线：东京" },
            { "God of War", "战神" },
            { "God of War Ragnarok", "战神：诸神黄昏" },
            { "Granblue Fantasy Relink", "碧蓝幻想：Relink" },
            { "Grand Theft Auto V", "侠盗猎车手5" },
            { "Grand Theft Auto V Enhanced", "侠盗猎车手5 升级版" },
            { "Hades", "哈迪斯" },
            { "Hades II", "哈迪斯2" },
            { "HITMAN 3", "杀手3" },
            { "Hogwarts Legacy", "霍格沃茨之遗" },
            { "Hollow Knight", "空洞骑士" },
            { "Hollow Knight Silksong", "空洞骑士：丝之歌" },
            { "Horizon Forbidden West Complete Edition", "地平线：西之绝境 完全版" },
            { "Horizon Zero Dawn Complete Edition", "地平线：零之曙光 完全版" },
            { "Horizon Zero Dawn Remastered", "地平线：零之曙光 重制版" },
            { "Kingdom Come Deliverance II", "天国：拯救2" },
            { "Kingdom Rush Vengeance Tower Defense", "王国保卫战：复仇" },
            { "Lies of P", "匹诺曹的谎言" },
            { "Lost Soul Aside", "失落之魂" },
            { "Mafia Definitive Edition", "黑手党：决定版" },
            { "Mafia II Definitive Edition", "黑手党2 决定版" },
            { "Mafia III Definitive Edition", "黑手党3 决定版" },
            { "Magicraft", "魔法工艺" },
            { "Marvels Spider Man Miles Morales", "漫威蜘蛛侠：迈尔斯·莫拉莱斯" },
            { "Marvels Spider Man Remastered", "漫威蜘蛛侠 重制版" },
            { "Metal Gear Solid Delta Snake Eater", "合金装备Δ：食蛇者" },
            { "Metal Gear Solid V The Phantom Pain", "合金装备5：幻痛" },
            { "Metaphor ReFantazio", "暗喻幻想：ReFantazio" },
            { "Might and Magic Heroes VII", "魔法门之英雄无敌7" },
            { "Mortal Shell II", "致命躯壳2" },
            { "NieR Automata", "尼尔：机械纪元" },
            { "NieR Replicant", "尼尔：人工生命" },
            { "Ninja Gaiden 2 Black", "忍者龙剑传2 黑之章" },
            { "Ninja Gaiden 4", "忍者龙剑传4" },
            { "Nioh 2 The Complete Edition", "仁王2 完全版" },
            { "Nioh 3", "仁王3" },
            { "Nioh Complete Edition", "仁王 完全版" },
            { "Red Dead Redemption", "荒野大镖客：救赎" },
            { "Red Dead Redemption 2", "荒野大镖客：救赎2" },
            { "Remnant II", "遗迹2" },
            { "Resident Evil 0 HD REMASTER", "生化危机0 HD重制版" },
            { "Resident Evil 2", "生化危机2" },
            { "Resident Evil 3", "生化危机3" },
            { "Resident Evil 4", "生化危机4" },
            { "Resident Evil 7 Biohazard", "生化危机7" },
            { "Resident Evil Requiem", "生化危机：安魂曲" },
            { "Resident Evil Village", "生化危机：村庄" },
            { "Rise of the Tomb Raider", "古墓丽影：崛起" },
            { "Romance of the Three Kingdoms 8 Remake", "三国志8 重制版" },
            { "Romance of the Three Kingdoms XIV", "三国志14" },
            { "S.T.A.L.K.E.R. 2 Heart of Chornobyl", "潜行者2：切尔诺贝利之心" },
            { "Sands of Salzaar", "部落与弯刀" },
            { "Shadow of the Tomb Raider", "古墓丽影：暗影" },
            { "Sid Meiers Civilization VI", "文明6" },
            { "Silent Hill 2", "寂静岭2" },
            { "Silent Hill f", "寂静岭f" },
            { "Starfield", "星空" },
            { "Stellar Blade", "星刃" },
            { "Sultans Game", "苏丹的游戏" },
            { "Tale of Immortal", "鬼谷八荒" },
            { "The Callisto Protocol", "木卫四协议" },
            { "The Elder Scrolls IV Oblivion Remastered", "上古卷轴4：湮灭 重制版" },
            { "The First Berserker Khazan", "第一狂战士：卡赞" },
            { "The Last of Us Part I", "最后生还者 第一部分" },
            { "The Last of Us Part II Remastered", "最后生还者 第二部 重制版" },
            { "The Outer Worlds 2", "天外世界2" },
            { "The Sinking City 2", "沉没之城2" },
            { "The Witcher 3 Wild Hunt", "巫师3 狂猎" },
            { "The Witcher 3 Wild Hunt Remastered", "巫师3 狂猎 重制版" },
            { "This War of Mine", "这是我的战争" },
            { "UNCHARTED Legacy of Thieves Collection", "神秘海域：盗贼传奇合集" },
            { "Uncharted Waters IV HD Version", "大航海时代4 HD版" },
            { "Wandering Sword", "逸剑风云决" },
            { "Warhammer 40000 Rogue Trader", "战锤40K：行商浪人" },
            { "Warm Snow", "暖雪" },
            { "Wo Long Fallen Dynasty", "卧龙：苍天陨落" },
            { "World War Z", "僵尸世界大战" },
            { "Wuchang Fallen Feathers", "明末：渊虚之羽" },
            { "Ys X Proud Nordics", "伊苏X -北境历险-" },
        };

        // 读取 exe 旁的 GameNames.txt 补充/覆盖内置映射
        internal static void LoadGameNames()
        {
            try
            {
                string p = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "GameNames.txt");
                if (!File.Exists(p)) return;
                foreach (string line in File.ReadAllLines(p, Encoding.UTF8))
                {
                    string t = line.Trim();
                    if (t.Length == 0 || t.StartsWith("#") || t.StartsWith("//")) continue;
                    int eq = t.IndexOf('=');
                    if (eq <= 0 || eq >= t.Length - 1) continue;
                    string k = t.Substring(0, eq).Trim();
                    string v = t.Substring(eq + 1).Trim();
                    if (k.Length > 0 && v.Length > 0) GameCn[k] = v;
                }
            }
            catch { }
        }

        internal static string ChineseName(string en)
        {
            string v;
            if (GameCn.TryGetValue(en, out v) && v.Trim().Length > 0) return v.Trim();
            return null;
        }

        // 把"获取封面时使用的名称"保存为游戏显示名：写入 exe 旁 GameNames.txt 并立即生效
        internal static void SaveGameName(string en, string cn)
        {
            if (en == null || cn == null) return;
            string e = en.Trim(), c = cn.Trim();
            if (e.Length == 0 || c.Length == 0 || e == c) return;
            string existing = ChineseName(e);
            if (existing == c) return;
            try
            {
                string p = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "GameNames.txt");
                List<string> lines = new List<string>();
                bool replaced = false;
                if (File.Exists(p))
                {
                    foreach (string line in File.ReadAllLines(p, Encoding.UTF8))
                    {
                        int eq = line.IndexOf('=');
                        if (eq > 0 && line.Substring(0, eq).Trim().Equals(e, StringComparison.OrdinalIgnoreCase))
                        {
                            lines.Add(e + "=" + c);
                            replaced = true;
                        }
                        else lines.Add(line);
                    }
                }
                if (!replaced) lines.Add(e + "=" + c);
                File.WriteAllLines(p, lines, new UTF8Encoding(true));
            }
            catch { }
            GameCn[e] = c;
        }

        private TextBox txtSearch;
        private ComboBox cmbDate;
        private ComboBox cmbSort;
        private Label lblSort;
        private DateTimePicker dtpFrom;
        private GameListBox lstGames;
        private ListView lvFiles;
        private DarkVScroll sbGames;
        private DarkVScroll sbFiles;
        private DarkVScroll sbTiles;
        private System.Windows.Forms.Timer syncTimer;
        private CheckBox chkAdmin;
        private Button btnRun;
        private Button btnOpenDir;
        private ComboBox cmbTheme;
        private Label lblStatus;
        private Label lblGameCount;
        private ImageList imageList = new ImageList();

        private string rootPath;
        private List<Entry> all = new List<Entry>();
        // v5.32：多修改器游戏中"最新版"修改器的路径集合（文件列表画"新"徽章用）
        private HashSet<string> latestTrainerPaths = new HashSet<string>();
        private List<Entry> current = new List<Entry>();
        private Dictionary<string, Image> coverCache = new Dictionary<string, Image>();
        private FlowLayoutPanel panelTiles;
        private Dictionary<string, int> imgIndex = new Dictionary<string, int>();
        private Dictionary<string, FlingInfo> flingInfo = new Dictionary<string, FlingInfo>();
        private Dictionary<string, string> gamePlatform = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        // v5.32：新增/更新标记（游戏 -> "kind\tyyyy-MM-dd"），列表第一行画胶囊徽章，7 天内有效
        private Dictionary<string, string> recentMark = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        private ToolTip tileTip = MakeTileTip();

        private string RecentMarksFile
        {
            get { return Path.Combine(rootPath, "_recent_marks.txt"); }
        }
        private void LoadRecentMarks()
        {
            try
            {
                if (!File.Exists(RecentMarksFile)) return;
                foreach (string line in File.ReadAllLines(RecentMarksFile, Encoding.UTF8))
                {
                    string[] p = line.Split('\t');
                    if (p.Length < 3) continue;
                    DateTime d;
                    if (DateTime.TryParse(p[2], CultureInfo.InvariantCulture, DateTimeStyles.None, out d))
                        if ((DateTime.Now - d).TotalDays <= 7)
                            recentMark[p[0]] = p[1] + "\t" + p[2];
                }
            }
            catch { }
        }
        private void SaveRecentMarks()
        {
            try
            {
                List<string> lines = new List<string>();
                foreach (KeyValuePair<string, string> kv in recentMark)
                    lines.Add(kv.Key + "\t" + kv.Value);
                File.WriteAllLines(RecentMarksFile, lines.ToArray(), Encoding.UTF8);
            }
            catch { }
        }
        private void MarkRecent(string game, string kind)
        {
            if (string.IsNullOrEmpty(game)) return;
            recentMark[game] = kind + "\t" + DateTime.Now.ToString("yyyy-MM-dd");
            SaveRecentMarks();
        }
        private string GetRecentMark(string game)
        {
            string v;
            if (game != null && recentMark.TryGetValue(game, out v)) return v;
            return null;
        }

        // 深色自绘 tooltip：替代系统浅色气泡，与主题统一
        private static ToolTip MakeTileTip()
        {
            ToolTip t = new ToolTip();
            t.Draw += delegate(object sender, DrawToolTipEventArgs e)
            {
                try
                {
                    Rectangle r = e.Bounds;
                    using (SolidBrush bg = new SolidBrush(MainForm.ColPanel))
                        e.Graphics.FillRectangle(bg, r);
                    using (Pen p = new Pen(MainForm.ColBorder))
                        e.Graphics.DrawRectangle(p, r.X, r.Y, r.Width - 1, r.Height - 1);
                    TextRenderer.DrawText(e.Graphics, e.ToolTipText, e.Font,
                        new Rectangle(r.X + 6, r.Y + 4, r.Width - 10, r.Height - 6),
                        MainForm.ColText, TextFormatFlags.Top | TextFormatFlags.Left);
                }
                catch { }
            };
            return t;
        }

        public FlingInfo GetFlingInfo(string game)
        {
            FlingInfo fi;
            if (flingInfo.TryGetValue(game, out fi)) return fi;
            return null;
        }

        public MainForm()
        {
            ThemeMode = LoadThemeMode();
            IsDark = (ThemeMode == "dark") || (ThemeMode != "light" && !SystemAppsLight());
            ApplyPalette();
            Text = "修改器管理器 v5.33";
            Size = new Size(1372, 720);
            MinimumSize = new Size(920, 560);
            StartPosition = FormStartPosition.CenterScreen;
            BackColor = ColBg;
            Font = new Font("Microsoft YaHei UI", 9F, GraphicsUnit.Point);

            rootPath = LoadDir();
            LoadFlingCache();
            LoadRecentMarks();
            // 上次检查发现的更新，这次打开时转为"已知"（灰底徽章），不再置顶
            bool anyNew = false;
            foreach (KeyValuePair<string, FlingInfo> kv in flingInfo)
                if (kv.Value.HasUpdate && !kv.Value.Seen) { kv.Value.Seen = true; anyNew = true; }
            if (anyNew) SaveFlingCache();
            LoadGameNames();
            imageList.ImageSize = new Size(24, 24);
            imageList.ColorDepth = ColorDepth.Depth32Bit;

            // ---------- 顶部工具栏 ----------
            Panel top = new Panel { Dock = DockStyle.Top, Height = 54, BackColor = ColTop2 };
            top.Paint += delegate(object s, PaintEventArgs e)
            {
                Rectangle r = new Rectangle(0, 0, top.Width, top.Height);
                using (LinearGradientBrush lg = new LinearGradientBrush(r, ColTop1, ColTop2, 90f))
                    e.Graphics.FillRectangle(lg, r);
                Rectangle ar = new Rectangle(0, top.Height - 2, top.Width, 2);
                using (SolidBrush ab = new SolidBrush(ColBorder))
                    e.Graphics.FillRectangle(ab, ar);
            };

            Label lblSearch = new Label { Text = "搜索", AutoSize = true, Location = new Point(14, 18), ForeColor = ColSubText };
            txtSearch = new TextBox { Location = new Point(52, 14), Width = 192, BackColor = ColInputBg, ForeColor = ColText, BorderStyle = BorderStyle.FixedSingle };
            Button btnClearSearch = new Button();
            btnClearSearch.Text = "✕";
            btnClearSearch.SetBounds(221, 15, 21, 21);
            btnClearSearch.FlatStyle = FlatStyle.Flat;
            btnClearSearch.FlatAppearance.BorderSize = 0;
            btnClearSearch.FlatAppearance.MouseOverBackColor = ColBtnBg;
            btnClearSearch.BackColor = ColInputBg;
            btnClearSearch.ForeColor = ColSubText;
            btnClearSearch.Font = new Font("Segoe UI", 8f);
            btnClearSearch.Visible = false;
            btnClearSearch.Click += delegate { txtSearch.Clear(); txtSearch.Focus(); };
            txtSearch.TextChanged += delegate { ApplyFilter(); btnClearSearch.Visible = txtSearch.Text.Length > 0; };

            Label lblDate = new Label { Text = "时间", AutoSize = true, Location = new Point(248, 18), ForeColor = ColSubText };
            cmbDate = new ComboBox { Location = new Point(276, 14), Width = 102, DropDownStyle = ComboBoxStyle.DropDownList, FlatStyle = FlatStyle.Flat, BackColor = ColInputBg, ForeColor = ColText };
            cmbDate.Items.AddRange(new object[] { "全部时间", "最近 7 天", "最近 30 天", "最近 90 天", "今年", "自定义范围" });
            cmbDate.SelectedIndex = 0;
            cmbDate.SelectedIndexChanged += delegate { UpdateDateRange(); };
            DarkCombo(cmbDate);

            dtpFrom = new DateTimePicker { Format = DateTimePickerFormat.Short, Location = new Point(382, 13), Width = 104, Visible = false, BackColor = ColInputBg, ForeColor = ColText };
            dtpFrom.Value = DateTime.Now.AddMonths(-1);
            dtpFrom.ValueChanged += delegate { ApplyFilter(); };

            // v5.32 布局调整：排序控件移到右侧工具栏"打开修改器文件夹"右边；
            // 主工具栏顺序：刷新 / 目录选择 / 检查修改器更新（蓝色突出）/ 获取游戏封面 / FLiNG主页
            lblSort = new Label { Text = "排序", AutoSize = true, Location = new Point(258, 12), ForeColor = ColSubText };
            cmbSort = new ComboBox { Location = new Point(294, 8), Width = 106, DropDownStyle = ComboBoxStyle.DropDownList, FlatStyle = FlatStyle.Flat, BackColor = ColInputBg, ForeColor = ColText };
            cmbSort.Items.AddRange(new object[] { "按名称", "按时间降序", "按时间升序", "按大小降序" });
            cmbSort.SelectedIndex = 1;
            cmbSort.SelectedIndexChanged += delegate { ApplyFilter(); };
            DarkCombo(cmbSort);

            Button btnRefresh = MakeButton("刷新", new Point(494, 13), 60, false);
            btnRefresh.Click += delegate { coverCache.Clear(); Scan(); PruneNegativeCache(); StartPlatformScan(); };
            Button btnDirSelect = MakeButton("目录选择", new Point(560, 13), 84, false);
            btnDirSelect.Click += delegate { ShowDirOptionsMenu(btnDirSelect); };
            Button btnUpdate = MakeButton("游戏修改器更新", new Point(650, 13), 110, true);
            btnUpdate.Click += delegate { ShowUpdateOptionsMenu(btnUpdate); };
            Button btnCover = MakeButton("获取游戏封面", new Point(766, 13), 100, false);
            btnCover.Click += delegate { ShowCoverOptionsMenu(btnCover); };
            Button btnFlingHome = MakeButton("FLiNG主页", new Point(872, 13), 78, false);
            btnFlingHome.Click += delegate { try { Process.Start("https://flingtrainer.com/"); } catch { } };

            // 以管理员运行：移到右侧运行按钮区（排在排序下拉之后）
            chkAdmin = new CheckBox { Text = "以管理员运行", AutoSize = true, Location = new Point(408, 10), ForeColor = ColText };

            top.Controls.Add(lblSearch);
            top.Controls.Add(txtSearch);
            top.Controls.Add(btnClearSearch);
            btnClearSearch.BringToFront();
            top.Controls.Add(lblDate);
            top.Controls.Add(cmbDate);
            top.Controls.Add(dtpFrom);
            top.Controls.Add(btnRefresh);
            top.Controls.Add(btnCover);
            top.Controls.Add(btnUpdate);
            top.Controls.Add(btnFlingHome);
            top.Controls.Add(btnDirSelect);

            // ---------- 中间分栏 ----------
            SplitContainer split = new SplitContainer
            {
                Dock = DockStyle.Fill,
                SplitterWidth = 1,
                BackColor = ColBorder,
                FixedPanel = FixedPanel.Panel1
            };
            this.Shown += delegate
            {
                try { split.SplitterDistance = 320; } catch { }
            };

            Panel leftPanel = split.Panel1;
            leftPanel.BackColor = ColPanel;
            lblGameCount = new Label
            {
                Dock = DockStyle.Top,
                Height = 34,
                Text = "游戏列表",
                TextAlign = ContentAlignment.MiddleLeft,
                Padding = new Padding(20, 0, 0, 0),
                BackColor = ColPanel,
                ForeColor = ColText,
                Font = new Font("Microsoft YaHei UI", 9.75F, FontStyle.Bold)
            };
            lblGameCount.Paint += delegate(object s, PaintEventArgs e)
            {
                Rectangle r = new Rectangle(10, 10, 4, lblGameCount.Height - 20);
                using (SolidBrush ab = new SolidBrush(ColAccent))
                    e.Graphics.FillRectangle(ab, r);
            };
            lstGames = new GameListBox(this);
            lstGames.Dock = DockStyle.Fill;
            lstGames.SelectedIndexChanged += delegate { EnsureGameSelected(); ShowFiles(); };
            lstGames.DoubleClick += delegate
            {
                string g = lstGames.SelectedGameName();
                if (g != null && !g.StartsWith("全部游戏")) OpenFlingPage(g);
            };
            AttachGameMenu(lstGames);
            sbGames = new DarkVScroll();
            sbGames.Visible = false;
            sbGames.OnScrollTo = delegate(int t)
            {
                int page = lstGames.ClientSize.Height / lstGames.ItemHeight;
                if (page < 1) page = 1;
                int maxTop = lstGames.Items.Count - page;
                if (maxTop < 0) maxTop = 0;
                if (t < 0) t = 0;
                if (t > maxTop) t = maxTop;
                lstGames.TopIndex = t;
            };
            leftPanel.Controls.Add(lstGames);
            leftPanel.Controls.Add(lblGameCount);
            leftPanel.Controls.Add(sbGames);
            sbGames.BringToFront();

            Panel rightPanel = split.Panel2;
            rightPanel.BackColor = ColPanel;
            Panel rightTop = new Panel { Dock = DockStyle.Top, Height = 40, BackColor = ColTop1 };
            rightTop.Paint += delegate(object s, PaintEventArgs e)
            {
                Rectangle r = new Rectangle(0, 0, rightTop.Width, rightTop.Height);
                using (LinearGradientBrush lg = new LinearGradientBrush(r, ColTop1, ColTop2, 90f))
                    e.Graphics.FillRectangle(lg, r);
                using (Pen p = new Pen(ColBorder))
                    e.Graphics.DrawLine(p, 0, rightTop.Height - 1, rightTop.Width, rightTop.Height - 1);
            };
            btnRun = MakeButton("运行", new Point(10, 7), 84, true);
            btnRun.Click += delegate { RunSelected(); };
            btnOpenDir = MakeButton("打开修改器文件夹", new Point(102, 7), 148, false);
            btnOpenDir.Click += delegate { OpenFolder(); };

            // 外观主题选择（主工具栏最右侧）
            Label lblTheme = new Label { Text = "外观", AutoSize = true, Location = new Point(1176, 18), ForeColor = ColSubText };
            cmbTheme = new ComboBox { Location = new Point(1210, 14), Width = 80, DropDownStyle = ComboBoxStyle.DropDownList, FlatStyle = FlatStyle.Flat, BackColor = ColInputBg, ForeColor = ColText };
            cmbTheme.Items.AddRange(new object[] { "跟随系统", "深色", "浅色" });
            cmbTheme.SelectedIndex = ThemeMode == "dark" ? 1 : (ThemeMode == "light" ? 2 : 0);
            DarkCombo(cmbTheme);
            cmbTheme.SelectedIndexChanged += delegate
            {
                ThemeMode = cmbTheme.SelectedIndex == 1 ? "dark" : (cmbTheme.SelectedIndex == 2 ? "light" : "auto");
                SaveIni();
                Application.Restart();
            };

            rightTop.Controls.Add(btnRun);
            rightTop.Controls.Add(btnOpenDir);
            rightTop.Controls.Add(lblSort);
            rightTop.Controls.Add(cmbSort);
            rightTop.Controls.Add(chkAdmin);
            top.Controls.Add(lblTheme);
            top.Controls.Add(cmbTheme);

            // 全部游戏时的游戏图标视图（与 lvFiles 互斥显示）
            panelTiles = new FlowLayoutPanel
            {
                Dock = DockStyle.Fill,
                AutoScroll = true,
                BackColor = ColPanel,
                Padding = new Padding(6, 6, 2, 6),
                WrapContents = true,
                Visible = false
            };
            rightPanel.Controls.Add(panelTiles);

            // 图块视图的自绘深色滚动条（盖住 FlowLayoutPanel 原生白色滚动条）
            sbTiles = new DarkVScroll();
            sbTiles.Visible = false;
            sbTiles.OnScrollTo = delegate(int t)
            {
                if (t < 0) t = 0;
                panelTiles.AutoScrollPosition = new Point(0, -t);
            };
            rightPanel.Controls.Add(sbTiles);
            sbTiles.BringToFront();

            lvFiles = new ListView
            {
                Dock = DockStyle.Fill,
                View = View.Details,
                FullRowSelect = true,
                GridLines = false,
                HideSelection = false,
                MultiSelect = true,
                BackColor = ColPanel,
                ForeColor = ColText,
                BorderStyle = BorderStyle.None,
                SmallImageList = imageList
            };
            lvFiles.Columns.Add("名称", 380);
            lvFiles.Columns.Add("修改时间", 140);
            lvFiles.Columns.Add("大小", 90);
            lvFiles.Columns.Add("游戏", 220);
            lvFiles.OwnerDraw = true;
            lvFiles.DrawColumnHeader += delegate(object s, DrawListViewColumnHeaderEventArgs e)
            {
                Rectangle r = e.Bounds;
                using (SolidBrush b = new SolidBrush(ColRowAlt))
                    e.Graphics.FillRectangle(b, r);
                using (Pen p = new Pen(ColBorder))
                    e.Graphics.DrawLine(p, r.Left, r.Bottom - 1, r.Right, r.Bottom - 1);
                TextRenderer.DrawText(e.Graphics, e.Header.Text, lvFiles.Font,
                    new Rectangle(r.X + 6, r.Y, r.Width - 8, r.Height), ColSubText,
                    TextFormatFlags.Left | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
            };
            lvFiles.DrawSubItem += delegate(object s, DrawListViewSubItemEventArgs e)
            {
                Rectangle r = e.Bounds;
                bool sel = e.Item.Selected;
                Color bg = sel ? ColCardSel1 : (e.Item.Index % 2 == 0 ? ColRow : ColRowAlt);
                using (SolidBrush b = new SolidBrush(bg))
                    e.Graphics.FillRectangle(b, r);
                if (sel)
                    using (SolidBrush ab = new SolidBrush(ColAccent))
                        e.Graphics.FillRectangle(ab, r.X, r.Y, 2, r.Height);
                int tx = r.X + 6;
                if (e.ColumnIndex == 0 && e.Item.ImageIndex >= 0)
                {
                    imageList.Draw(e.Graphics, r.X + 4, r.Y + (r.Height - 24) / 2, e.Item.ImageIndex);
                    tx = r.X + 34;
                }
                Color fg = sel ? ColSelText : ColRowText;
                // v5.32：多修改器游戏的最新版修改器，名称列右侧画绿色"新"徽章
                Entry en0 = e.Item.Tag as Entry;
                bool flagged = e.ColumnIndex == 0 && en0 != null && latestTrainerPaths.Contains(en0.Path);
                int pillW = 26, pillH = 15;
                Rectangle pr = Rectangle.Empty;
                if (flagged) pr = new Rectangle(r.Right - 8 - pillW, r.Y + (r.Height - pillH) / 2, pillW, pillH);
                Rectangle tr = new Rectangle(tx, r.Y, r.Width - (tx - r.X) - 6, r.Height);
                if (flagged) tr.Width = pr.Left - 6 - tx;
                TextRenderer.DrawText(e.Graphics, e.SubItem.Text, lvFiles.Font, tr, fg,
                    TextFormatFlags.Left | TextFormatFlags.VerticalCenter | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
                if (flagged)
                {
                    using (GraphicsPath gp = MainForm.RoundedRect(pr, 7))
                    using (SolidBrush gb = new SolidBrush(Color.FromArgb(0x2F, 0x9E, 0x44)))
                        e.Graphics.FillPath(gb, gp);
                    using (Font bf = new Font("Microsoft YaHei UI", 8F, FontStyle.Bold))
                        TextRenderer.DrawText(e.Graphics, "新", bf, pr, Color.White,
                            TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                }
            };
            lvFiles.DoubleClick += delegate { RunSelected(); };
            lvFiles.SizeChanged += delegate
            {
                if (lvFiles.Columns.Count != 4) return;
                // 最后一列必须填满到右边缘：OwnerDraw 只画四列表头，右侧留缝会被系统填成白色块
                int avail = lvFiles.ClientSize.Width - 380 - 140 - 90;
                if (avail > 120) lvFiles.Columns[3].Width = avail;
            };
            lvFiles.KeyDown += delegate(object s, KeyEventArgs e) { if (e.KeyCode == Keys.Enter) RunSelected(); };

            sbFiles = new DarkVScroll();
            sbFiles.Visible = false;
            sbFiles.OnScrollTo = delegate(int t) { Native.ScrollTo(lvFiles, t); };
            rightPanel.Controls.Add(lvFiles);
            rightPanel.Controls.Add(rightTop);
            rightPanel.Controls.Add(sbFiles);
            sbFiles.BringToFront();

            // ---------- 底部状态栏 ----------
            Panel bottom = new Panel { Dock = DockStyle.Bottom, Height = 28, BackColor = ColBg };
            bottom.Paint += delegate(object s, PaintEventArgs e)
            {
                using (Pen p = new Pen(ColBorder))
                    e.Graphics.DrawLine(p, 0, 0, bottom.Width, 0);
            };
            lblStatus = new Label
            {
                Dock = DockStyle.Fill,
                TextAlign = ContentAlignment.MiddleLeft,
                Padding = new Padding(12, 0, 0, 0),
                ForeColor = ColSubText,
                BackColor = ColBg
            };
            bottom.Controls.Add(lblStatus);

            Controls.Add(split);
            Controls.Add(top);
            Controls.Add(bottom);

            syncTimer = new System.Windows.Forms.Timer();
            syncTimer.Interval = 120;
            syncTimer.Tick += delegate { SyncScrollbars(); };
            syncTimer.Start();

            Scan();
            Shown += delegate { StartPlatformScan(); };
            // 命令行参数 --recache：强制重新获取全部封面（用于把已有封面批量升级为高清版）
            // 命令行参数 --fetchmissing：静默补齐缺失封面（与"获取封面"按钮同逻辑，但不弹确认框）
            foreach (string a in Environment.GetCommandLineArgs())
            {
                if (a == "--recache") { Shown += delegate { RecacheAllCovers(); }; }
                if (a == "--fetchmissing") { Shown += delegate { FetchMissingCoversQuiet(); }; }
            }
        }

        // 只获取缺失的封面（不碰已存在的）
        private void FetchMissingCoversQuiet()
        {
            List<string> missing = new List<string>();
            HashSet<string> seen = new HashSet<string>();
            foreach (Entry en in all)
            {
                if (en.Game == "(未整理)") continue;
                if (seen.Add(en.Game) && !File.Exists(CoverFile(en.Game))) missing.Add(en.Game);
            }
            if (missing.Count > 0) FetchCovers(missing, false);
        }

        // 删除现有封面并全部重新获取（配合 --recache 命令行参数使用）
        private void RecacheAllCovers()
        {
            List<string> games = new List<string>();
            HashSet<string> seen = new HashSet<string>();
            foreach (Entry en in all)
            {
                if (en.Game == "(未整理)") continue;
                if (seen.Add(en.Game)) games.Add(en.Game);
            }
            if (games.Count > 0) FetchCovers(games, true);
        }

        // 让选中的游戏卡保持在可见范围内（无滚动条时键盘导航需要）
        private void EnsureGameSelected()
        {
            int sel = lstGames.SelectedIndex;
            if (sel < 0) return;
            int page = lstGames.ClientSize.Height / lstGames.ItemHeight;
            if (page < 1) page = 1;
            if (sel < lstGames.TopIndex) lstGames.TopIndex = sel;
            else if (sel >= lstGames.TopIndex + page) lstGames.TopIndex = sel - page + 1;
        }

        // 定时把两个列表的滚动状态同步到自绘滚动条
        private void SyncScrollbars()
        {
            int sbw = Native.ScrollBarW();

            // 左侧游戏列表
            if (lstGames.Items.Count > 0)
            {
                int page = lstGames.ClientSize.Height / lstGames.ItemHeight;
                if (page < 1) page = 1;
                int count = lstGames.Items.Count;
                int top = lstGames.TopIndex;
                bool vis = count > page;
                sbGames.Visible = vis;
                if (vis)
                {
                    Rectangle b = lstGames.Bounds;
                    sbGames.SetBounds(b.Right - sbw, b.Top, sbw, b.Height);
                }
                if (sbGames.Count != count || sbGames.Page != page || sbGames.Pos != top)
                {
                    sbGames.Count = count;
                    sbGames.Page = page;
                    sbGames.Pos = top;
                    sbGames.Invalidate();
                }
            }
            else sbGames.Visible = false;

            // 右侧文件列表
            if (lvFiles.Items.Count > 0 && lvFiles.IsHandleCreated)
            {
                int rowH = 24;
                try
                {
                    int h = lvFiles.Items[0].GetBounds(ItemBoundsPortion.Label).Height;
                    if (h >= 8) rowH = h;
                }
                catch { }
                int page = lvFiles.ClientSize.Height / rowH;
                if (page < 1) page = 1;
                int count = lvFiles.Items.Count;
                int top = Native.GetTop(lvFiles);
                bool vis = count > page;
                sbFiles.Visible = vis;
                if (vis)
                {
                    Rectangle b = lvFiles.Bounds;
                    sbFiles.SetBounds(b.Right - sbw, b.Top, sbw, b.Height);
                }
                if (sbFiles.Count != count || sbFiles.Page != page || sbFiles.Pos != top)
                {
                    sbFiles.Count = count;
                    sbFiles.Page = page;
                    sbFiles.Pos = top;
                    sbFiles.Invalidate();
                }
            }
            else sbFiles.Visible = false;

            // 图块视图（FlowLayoutPanel AutoScroll，像素制）
            if (panelTiles.Visible && panelTiles.IsHandleCreated)
            {
                int content = 0;
                foreach (Control c in panelTiles.Controls)
                    if (c.Bottom > content) content = c.Bottom;
                content += panelTiles.Padding.Bottom + 6;
                int page = panelTiles.ClientSize.Height;
                if (page < 1) page = 1;
                int top = -panelTiles.AutoScrollPosition.Y;
                if (top < 0) top = 0;
                bool vis = content > page;
                sbTiles.Visible = vis;
                if (vis)
                {
                    Rectangle b = panelTiles.Bounds;
                    sbTiles.SetBounds(b.Right - sbw, b.Top, sbw, b.Height);
                }
                if (sbTiles.Count != content || sbTiles.Page != page || sbTiles.Pos != top)
                {
                    sbTiles.Count = content;
                    sbTiles.Page = page;
                    sbTiles.Pos = top;
                    sbTiles.Invalidate();
                }
            }
            else sbTiles.Visible = false;
        }

        [System.Runtime.InteropServices.DllImport("dwmapi.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int val, int size);

        // 下拉框：深色条目 + 用面板遮住原生浅色边框和白色箭头按钮
        // （开视觉样式后原生主题渲染会盖过 Paint 事件的自绘，必须用置顶面板覆盖）
        private static void DarkCombo(ComboBox cmb)
        {
            cmb.DrawMode = DrawMode.OwnerDrawFixed;
            cmb.DrawItem += delegate(object s, DrawItemEventArgs e)
            {
                Color bg = (e.State & DrawItemState.Selected) != 0 ? ColHoverBg : ColInputBg;
                using (SolidBrush b = new SolidBrush(bg))
                    e.Graphics.FillRectangle(b, e.Bounds);
                if (e.Index >= 0)
                    TextRenderer.DrawText(e.Graphics, cmb.Items[e.Index].ToString(), cmb.Font,
                        new Rectangle(e.Bounds.X + 3, e.Bounds.Y, e.Bounds.Width - 6, e.Bounds.Height), ColText,
                        TextFormatFlags.Left | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
            };
            cmb.HandleCreated += delegate
            {
                Control par = cmb.Parent;
                if (par == null) return;
                Panel top = new Panel { BackColor = ColBorder };
                Panel bottom = new Panel { BackColor = ColBorder };
                Panel left = new Panel { BackColor = ColBorder };
                Panel btn = new Panel { BackColor = ColBtnBg };
                btn.Paint += delegate(object s, PaintEventArgs e)
                {
                    btn.BackColor = ColBtnBg;
                    top.BackColor = ColBorder;
                    bottom.BackColor = ColBorder;
                    left.BackColor = ColBorder;
                    int cx = btn.Width / 2;
                    int cy = btn.Height / 2;
                    Point[] tri = new Point[] { new Point(cx - 4, cy - 2), new Point(cx + 4, cy - 2), new Point(cx, cy + 3) };
                    using (SolidBrush ab = new SolidBrush(ColText))
                        e.Graphics.FillPolygon(ab, tri);
                };
                btn.Click += delegate { cmb.Focus(); cmb.DroppedDown = !cmb.DroppedDown; };
                EventHandler layout = delegate(object sender, EventArgs ev)
                {
                    Rectangle r = cmb.Bounds;
                    top.SetBounds(r.X, r.Y, r.Width, 1);
                    bottom.SetBounds(r.X, r.Bottom - 1, r.Width, 1);
                    left.SetBounds(r.X, r.Y + 1, 1, r.Height - 2);
                    btn.SetBounds(r.Right - 22, r.Y + 1, 22, r.Height - 2);
                };
                par.Controls.Add(top);
                par.Controls.Add(bottom);
                par.Controls.Add(left);
                par.Controls.Add(btn);
                layout(null, null);
                cmb.LocationChanged += layout;
                cmb.SizeChanged += layout;
                top.BringToFront();
                bottom.BringToFront();
                left.BringToFront();
                btn.BringToFront();
            };
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            try
            {
                int v = IsDark ? 1 : 0;
                DwmSetWindowAttribute(this.Handle, 20, ref v, 4);
                DwmSetWindowAttribute(this.Handle, 19, ref v, 4);
            }
            catch { }
        }

        private static Button MakeButton(string text, Point loc, int width, bool primary)
        {
            Button b = new Button
            {
                Text = text,
                Location = loc,
                Width = width,
                Height = 28,
                FlatStyle = FlatStyle.Flat,
                Font = new Font("Microsoft YaHei UI", 9F, GraphicsUnit.Point),
                BackColor = ColBtnBg,
                ForeColor = ColText
            };
            b.FlatAppearance.BorderSize = 0;
            b.FlatAppearance.MouseOverBackColor = ColBtnBg;
            b.FlatAppearance.MouseDownBackColor = ColBtnBg;
            try
            {
                using (GraphicsPath rgp = RoundedRect(new Rectangle(0, 0, width, 28), 6))
                    b.Region = new Region(rgp);
            }
            catch { }
            b.Paint += delegate(object s, PaintEventArgs e)
            {
                bool hot = b.ClientRectangle.Contains(b.PointToClient(Cursor.Position));
                Color c1, c2;
                if (primary)
                {
                    // macOS 蓝色胶囊按钮（两套主题一致）
                    c1 = hot ? Color.FromArgb(0x47, 0xA4, 0xFF) : Color.FromArgb(0x21, 0x89, 0xFF);
                    c2 = hot ? Color.FromArgb(0x21, 0x83, 0xEF) : Color.FromArgb(0x0A, 0x6F, 0xE0);
                }
                else if (IsDark)
                {
                    c1 = hot ? Color.FromArgb(0x52, 0x52, 0x58) : Color.FromArgb(0x48, 0x48, 0x4E);
                    c2 = hot ? Color.FromArgb(0x48, 0x48, 0x4E) : Color.FromArgb(0x3E, 0x3E, 0x44);
                }
                else
                {
                    c1 = hot ? Color.FromArgb(0xF2, 0xF2, 0xF7) : Color.FromArgb(0xFF, 0xFF, 0xFF);
                    c2 = hot ? Color.FromArgb(0xE9, 0xE9, 0xEF) : Color.FromArgb(0xF6, 0xF6, 0xFA);
                }
                Rectangle rr = new Rectangle(0, 0, b.Width, b.Height);
                GraphicsState gs = e.Graphics.Save();
                e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
                using (GraphicsPath gp = RoundedRect(rr, 6))
                using (LinearGradientBrush lg = new LinearGradientBrush(rr, c1, c2, 75f))
                {
                    e.Graphics.FillPath(lg, gp);
                    if (!IsDark && !primary)
                        using (Pen bp = new Pen(ColBtnBorder))
                            e.Graphics.DrawPath(bp, gp);
                }
                e.Graphics.Restore(gs);
                TextRenderer.DrawText(e.Graphics, text, b.Font, rr,
                    primary ? Color.White : ColText,
                    TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
            };
            b.MouseEnter += delegate { b.Invalidate(); };
            b.MouseLeave += delegate { b.Invalidate(); };
            return b;
        }

        // ---------- 游戏列表右键菜单 ----------
        private void AttachGameMenu(GameListBox box)
        {
            ContextMenuStrip cms = new ContextMenuStrip();
            cms.BackColor = ColInputBg;
            cms.ForeColor = ColText;
            cms.Renderer = new ToolStripProfessionalRenderer(new DarkMenuColorTable());
            ToolStripMenuItem miCover = new ToolStripMenuItem("获取 / 更新封面");
            miCover.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g != null) FetchCovers(new List<string> { g }, true);
            };
            ToolStripMenuItem miOpen = new ToolStripMenuItem("打开修改器文件夹");
            miOpen.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g == null) return;
                foreach (Entry en in all)
                {
                    if (en.Game == g)
                    {
                        try { Process.Start("explorer.exe", "/select,\"" + en.Path + "\""); } catch { }
                        break;
                    }
                }
            };
            ToolStripMenuItem miCoverManual = new ToolStripMenuItem("手动输入名称获取封面...");
            miCoverManual.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g == null || g.StartsWith("全部游戏"))
                {
                    DarkMsg.Show(box.FindForm(), "请先在左侧选择一个游戏。", "获取封面", MessageBoxButtons.OK, MessageBoxIcon.Information);
                    return;
                }
                FetchCoverManual(g);
            };
            ToolStripMenuItem miAddNew = new ToolStripMenuItem("添加新游戏（搜索 FLiNG）...");
            miAddNew.Click += delegate { ShowFlingInfo(null); };
            cms.Items.Add(miAddNew);
            cms.Items.Add(new ToolStripSeparator());
            cms.Items.Add(miCover);
            cms.Items.Add(miCoverManual);
            ToolStripMenuItem miDownload = new ToolStripMenuItem("下载最新版修改器");
            miDownload.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g != null) DownloadLatest(g);
            };
            cms.Items.Add(miDownload);
            ToolStripMenuItem miFlingInfo = new ToolStripMenuItem("查看 FLiNG 修改器信息...");
            miFlingInfo.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g != null && !g.StartsWith("全部游戏")) ShowFlingInfo(g);
            };
            cms.Items.Add(miFlingInfo);
            ToolStripMenuItem miFling = new ToolStripMenuItem("打开 FLiNG 修改器页面");
            miFling.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g == null) return;
                FlingInfo fi = GetFlingInfo(g);
                if (fi != null && fi.Link != null && fi.Link.Length > 0)
                {
                    try { Process.Start(fi.Link); } catch { }
                }
                else
                {
                    DarkMsg.Show(box.FindForm(), "该游戏还没有检查过更新，请先点击“游戏修改器更新”。", "修改器管理器", MessageBoxButtons.OK, MessageBoxIcon.Information);
                }
            };
            cms.Items.Add(miFling);
            cms.Items.Add(miOpen);
            ToolStripMenuItem miGameDir = new ToolStripMenuItem("打开游戏目录");
            miGameDir.Click += delegate
            {
                string g = box.SelectedGameName();
                if (g == null || g.StartsWith("全部游戏")) return;
                string dir = FindGameDir(g);
                if (dir != null && Directory.Exists(dir))
                {
                    try { Process.Start("explorer.exe", "\"" + dir + "\""); } catch { }
                }
                else
                {
                    DarkMsg.Show(box.FindForm(),
                        "未找到「" + g + "」的安装目录。\n\n" +
                        "已检查：Steam 安装记录、Epic 安装记录、" +
                        "“安装路径”中登记目录（含其下 Epic Games 文件夹）。\n" +
                        "如果游戏放在其他位置，请先点“安装路径”登记其所在目录。",
                        "修改器管理器", MessageBoxButtons.OK, MessageBoxIcon.Information);
                }
            };
            cms.Items.Add(miGameDir);
            box.ContextMenuStrip = cms;
        }

        // ---------- 目录设置 ----------
        private string IniPath
        {
            get { return Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "TrainerManager.ini"); }
        }

        private string LoadDir()
        {
            try
            {
                if (File.Exists(IniPath))
                {
                    foreach (string line in File.ReadAllLines(IniPath, Encoding.UTF8))
                    {
                        if (line.StartsWith("Root=", StringComparison.OrdinalIgnoreCase))
                        {
                            string p = line.Substring(5).Trim();
                            if (Directory.Exists(p)) return p;
                        }
                    }
                }
            }
            catch { }
            if (Directory.Exists(@"D:\Trainer")) return @"D:\Trainer";
            return AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\');
        }

        private void ChangeDir()
        {
            FolderBrowserDialog dlg = new FolderBrowserDialog();
            dlg.Description = "选择修改器所在文件夹";
            if (Directory.Exists(rootPath)) dlg.SelectedPath = rootPath;
            if (dlg.ShowDialog(this) == DialogResult.OK)
            {
                rootPath = dlg.SelectedPath;
                coverCache.Clear();
                SaveIni();
                Scan();
                StartPlatformScan();
            }
        }

        // 同时保存目录与主题设置
        private void SaveIni()
        {
            try { File.WriteAllText(IniPath, "Root=" + rootPath + "\r\nTheme=" + ThemeMode, Encoding.UTF8); }
            catch { }
        }

        // 读取主题模式（dark / light / auto，默认 auto）
        private static string LoadThemeMode()
        {
            try
            {
                string p = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "TrainerManager.ini");
                if (File.Exists(p))
                {
                    foreach (string line in File.ReadAllLines(p, Encoding.UTF8))
                    {
                        if (line.StartsWith("Theme=", StringComparison.OrdinalIgnoreCase))
                        {
                            string t = line.Substring(6).Trim().ToLowerInvariant();
                            if (t == "dark" || t == "light" || t == "auto") return t;
                        }
                    }
                }
            }
            catch { }
            return "auto";
        }

        // 系统“应用模式”是否为浅色（自动主题用）
        private static bool SystemAppsLight()
        {
            try
            {
                using (Microsoft.Win32.RegistryKey k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"))
                {
                    if (k != null)
                    {
                        object v = k.GetValue("AppsUseLightTheme");
                        if (v != null) return Convert.ToInt32(v) == 1;
                    }
                }
            }
            catch { }
            return false;
        }

        // ---------- 名称清理 ----------
        private static string CleanGameName(string name)
        {
            if (name.IndexOf('.') >= 0 &&
                (name.IndexOf(".v", StringComparison.OrdinalIgnoreCase) >= 0 ||
                 name.IndexOf(".Plus", StringComparison.OrdinalIgnoreCase) >= 0 ||
                 name.IndexOf(".Trainer", StringComparison.OrdinalIgnoreCase) >= 0))
            {
                string[] parts = name.Split('.');
                StringBuilder sb = new StringBuilder();
                foreach (string p in parts)
                {
                    if (p.Length > 1 && (p[0] == 'v' || p[0] == 'V') && char.IsDigit(p[1])) break;
                    if (p.StartsWith("Plus", StringComparison.OrdinalIgnoreCase)) break;
                    if (p.StartsWith("Trainer", StringComparison.OrdinalIgnoreCase)) break;
                    if (sb.Length > 0) sb.Append(' ');
                    sb.Append(p);
                }
                if (sb.Length > 0) return sb.ToString();
            }
            for (int i = 0; i < name.Length - 2; i++)
            {
                if (char.IsWhiteSpace(name[i]) && (name[i + 1] == 'v' || name[i + 1] == 'V') && char.IsDigit(name[i + 2]))
                    return name.Substring(0, i).Trim();
            }
            return name.Trim();
        }

        private static string FormatSize(long n)
        {
            if (n >= 1073741824) return (n / 1048576.0).ToString("0.0") + " GB";
            if (n >= 1048576) return (n / 1048576.0).ToString("0.0") + " MB";
            if (n >= 1024) return (n / 1024.0).ToString("0") + " KB";
            return n + " B";
        }

        // ---------- 扫描 ----------
        private void Scan()
        {
            all.Clear();
            try
            {
                foreach (string dir in Directory.GetDirectories(rootPath))
                {
                    string dn = Path.GetFileName(dir);
                    if (dn.StartsWith("_")) continue;
                    string game = CleanGameName(dn);
                    foreach (string f in Directory.GetFiles(dir))
                    {
                        if (IsTrainerFile(f)) AddEntry(game, f);
                    }
                }
                foreach (string f in Directory.GetFiles(rootPath))
                {
                    string fn = Path.GetFileName(f);
                    if (fn.StartsWith("_")) continue;
                    if (fn.Equals("TrainerManager.exe", StringComparison.OrdinalIgnoreCase)) continue;
                    if (fn.Equals("TrainerManager.ini", StringComparison.OrdinalIgnoreCase)) continue;
                    if (IsTrainerFile(f)) AddEntry("(未整理)", f);
                }
            }
            catch (Exception ex)
            {
                DarkMsg.Show(this, "扫描目录出错: " + ex.Message, "修改器管理器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
            }
            ApplyFilter();
        }

        private static bool IsTrainerFile(string f)
        {
            string name = Path.GetFileName(f);
            if (name.StartsWith("TrainerManager", StringComparison.OrdinalIgnoreCase)) return false;
            string e = Path.GetExtension(f).ToLowerInvariant();
            return e == ".exe" || e == ".rar" || e == ".zip" || e == ".7z";
        }

        private void AddEntry(string game, string f)
        {
            try
            {
                FileInfo fi = new FileInfo(f);
                Entry en = new Entry();
                en.Game = game;
                en.Path = f;
                en.Name = fi.Name;
                en.Size = fi.Length;
                en.Modified = fi.LastWriteTime;
                all.Add(en);
            }
            catch { }
        }

        // ---------- 封面 ----------
        private string CoversDir
        {
            get { return Path.Combine(rootPath, "_covers"); }
        }

        private static string SanitizeFileName(string name)
        {
            char[] invalid = Path.GetInvalidFileNameChars();
            StringBuilder sb = new StringBuilder();
            foreach (char c in name)
            {
                bool bad = false;
                foreach (char ic in invalid) { if (c == ic) { bad = true; break; } }
                if (bad || c == '.') sb.Append('_');
                else sb.Append(c);
            }
            string s = sb.ToString().Trim();
            if (s.Length > 80) s = s.Substring(0, 80);
            return s;
        }

        private string CoverFile(string game)
        {
            return Path.Combine(CoversDir, SanitizeFileName(game) + ".jpg");
        }

        // 封面 → Steam appid 登记表（_covers\CoverIds.txt）：
        // 用于识别"同一个 Steam 游戏的不同版本文件夹"（如 Crimson Desert / Crimson Desert Enhanced），
        // 它们共用同一张封面是正常的，重复封面检测时应跳过、不再反复重新下载。
        private string CoverIdsFile
        {
            get { return Path.Combine(CoversDir, "CoverIds.txt"); }
        }

        private static Dictionary<string, string> LoadCoverIds(string file)
        {
            Dictionary<string, string> map = new Dictionary<string, string>();
            try
            {
                if (!File.Exists(file)) return map;
                foreach (string line in File.ReadAllLines(file))
                {
                    int eq = line.IndexOf('=');
                    if (eq > 0)
                    {
                        string k = line.Substring(0, eq).Trim();
                        string v = line.Substring(eq + 1).Trim();
                        if (k.Length > 0 && v.Length > 0 && !map.ContainsKey(k)) map[k] = v;
                    }
                }
            }
            catch { }
            return map;
        }

        private static void SaveCoverId(string file, string stem, string appid)
        {
            try
            {
                Dictionary<string, string> map = LoadCoverIds(file);
                string old;
                if (map.TryGetValue(stem, out old) && old == appid) return;
                map[stem] = appid;
                List<string> lines = new List<string>();
                foreach (KeyValuePair<string, string> kv in map) lines.Add(kv.Key + "=" + kv.Value);
                lines.Sort(StringComparer.Ordinal);
                File.WriteAllLines(file, lines.ToArray());
            }
            catch { }
        }

        // 手工获取登记（_covers\ManualGames.txt）：记录哪些游戏是用户"手动输入名称获取封面"的。
        // 点"获取封面"时这些游戏会按登记的 Steam appid 静默更新：Steam 有新数据（新封面/官方中文名）
        // 就同步；找不到数据则保持原有封面和手工名称不动，避免错误匹配覆盖手工信息。
        private string ManualGamesFile
        {
            get { return Path.Combine(CoversDir, "ManualGames.txt"); }
        }

        private static HashSet<string> LoadManualGames(string file)
        {
            HashSet<string> set = new HashSet<string>();
            try
            {
                if (!File.Exists(file)) return set;
                foreach (string line in File.ReadAllLines(file))
                {
                    string s = line.Trim();
                    if (s.Length > 0) set.Add(s);
                }
            }
            catch { }
            return set;
        }

        private static void SaveManualGame(string file, string game)
        {
            try
            {
                HashSet<string> set = LoadManualGames(file);
                if (set.Add(game))
                {
                    List<string> lines = new List<string>(set);
                    lines.Sort(StringComparer.Ordinal);
                    File.WriteAllLines(file, lines.ToArray());
                }
            }
            catch { }
        }

        public Image GetCover(string game)
        {
            Image img;
            if (coverCache.TryGetValue(game, out img)) return img;
            img = null;
            try
            {
                string p = CoverFile(game);
                if (File.Exists(p))
                {
                    byte[] bytes = File.ReadAllBytes(p);
                    if (bytes.Length > 100)
                    {
                        using (MemoryStream ms = new MemoryStream(bytes))
                        using (Image raw = Image.FromStream(ms))
                            img = DownscaleCover(raw);
                    }
                }
            }
            catch { img = null; }
            if (img == null)
            {
                Bitmap ph = new Bitmap(96, 96);
                using (Graphics pg = Graphics.FromImage(ph))
                    DrawPlaceholderTile(pg, new Rectangle(0, 0, 96, 96), game);
                img = ph;
            }
            coverCache[game] = img;
            return img;
        }

        // 高清图（如 Steam library_hero 1920 像素宽）统一缩到 640 像素宽再缓存：
        // 显示区域最大只有 96 逻辑像素，即使 200% 以上缩放源图也绰绰有余，
        // 同时避免全部封面按原图尺寸缓存吃掉几百 MB 内存。
        private static Image DownscaleCover(Image raw)
        {
            const int maxW = 640;
            // 注意：new Bitmap(w,h) 得到的是空白图，必须用 new Bitmap(raw) 拷贝像素
            // （拷贝同时也把图像从 MemoryStream 上脱离，避免流释放后无法绘制）
            if (raw.Width <= maxW) return new Bitmap(raw);
            int h = (int)Math.Round((double)raw.Height * maxW / raw.Width);
            if (h < 1) h = 1;
            Bitmap b = new Bitmap(maxW, h, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            using (Graphics g = Graphics.FromImage(b))
            {
                g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
                g.PixelOffsetMode = System.Drawing.Drawing2D.PixelOffsetMode.HighQuality;
                g.DrawImage(raw, new Rectangle(0, 0, maxW, h));
            }
            return b;
        }

        private static int FnvHash(string s)
        {
            uint h = 2166136261;
            foreach (char c in s) h = (h ^ c) * 16777619;
            return (int)(h & 0x7FFFFFFF);
        }

        private static Color HueColor(int hue, double s, double v)
        {
            int hi = (hue / 60) % 6;
            double f = hue / 60.0 - hi;
            double p = v * (1 - s), q = v * (1 - f * s), t = v * (1 - (1 - f) * s);
            double r, g, b;
            switch (hi)
            {
                case 0: r = v; g = t; b = p; break;
                case 1: r = q; g = v; b = p; break;
                case 2: r = p; g = v; b = t; break;
                case 3: r = p; g = q; b = v; break;
                case 4: r = t; g = p; b = v; break;
                default: r = v; g = p; b = q; break;
            }
            return Color.FromArgb((int)(r * 255), (int)(g * 255), (int)(b * 255));
        }

        private static string Initials(string game)
        {
            string[] words = game.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
            if (words.Length >= 2)
            {
                string a = words[0].Substring(0, 1);
                string b = words[1].Substring(0, 1);
                return (a + b).ToUpperInvariant();
            }
            StringBuilder sb = new StringBuilder();
            foreach (char c in game)
            {
                if (sb.Length >= 2) break;
                if (char.IsLetterOrDigit(c)) sb.Append(c);
            }
            if (sb.Length == 0) sb.Append("?");
            return sb.ToString().ToUpperInvariant();
        }

        internal static GraphicsPath RoundedRect(Rectangle r, int radius)
        {
            GraphicsPath p = new GraphicsPath();
            int d = radius * 2;
            p.AddArc(r.X, r.Y, d, d, 180, 90);
            p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
            p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90);
            p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
            p.CloseFigure();
            return p;
        }

        private static void DrawPlaceholderTile(Graphics g, Rectangle rect, string game)
        {
            GraphicsState st = g.Save();
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = TextRenderingHint.AntiAlias;
            int hue = FnvHash(game) % 360;
            Color c1 = HueColor(hue, 0.62, 0.95);
            Color c2 = HueColor((hue + 45) % 360, 0.72, 0.70);
            using (LinearGradientBrush lg = new LinearGradientBrush(rect, c1, c2, 55f))
                g.FillRectangle(lg, rect);
            string ini = Initials(game);
            float fs = rect.Width * (ini.Length > 1 ? 0.38f : 0.46f);
            using (Font f = new Font("Segoe UI", fs, FontStyle.Bold))
            using (StringFormat sf = new StringFormat())
            {
                sf.Alignment = StringAlignment.Center;
                sf.LineAlignment = StringAlignment.Center;
                sf.FormatFlags = StringFormatFlags.NoWrap;
                using (SolidBrush shadow = new SolidBrush(Color.FromArgb(60, 0, 0, 0)))
                    g.DrawString(ini, f, shadow, rect.X + 1, rect.Y + 2, sf);
                g.DrawString(ini, f, Brushes.White, rect, sf);
            }
            g.Restore(st);
        }

        // "全部游戏"专用图标：蓝紫渐变圆角底 + 2x2 彩色方块（四宫格），避免中文首字挤压换行
        private static void DrawAllGamesIcon(Graphics g, Rectangle rect)
        {
            GraphicsState st = g.Save();
            g.SmoothingMode = SmoothingMode.AntiAlias;
            int radius = Math.Max(4, rect.Width / 7);
            Color c1 = Color.FromArgb(0x3B, 0x82, 0xF6);
            Color c2 = Color.FromArgb(0x8B, 0x5C, 0xF6);
            using (GraphicsPath gp = RoundedRect(rect, radius))
            using (LinearGradientBrush lg = new LinearGradientBrush(rect, c1, c2, 65f))
            {
                g.FillPath(lg, gp);
                int m = rect.Width / 5;
                int gap = Math.Max(2, rect.Width / 14);
                int cell = (rect.Width - m * 2 - gap) / 2;
                Color[] cols = new Color[] {
                    Color.FromArgb(240, Color.White),
                    Color.FromArgb(255, 214, 79),
                    Color.FromArgb(77, 208, 225),
                    Color.FromArgb(165, 214, 167)
                };
                for (int i = 0; i < 4; i++)
                {
                    int cx = rect.X + m + (i % 2) * (cell + gap);
                    int cy = rect.Y + m + (i / 2) * (cell + gap);
                    using (GraphicsPath cp = RoundedRect(new Rectangle(cx, cy, cell, cell), Math.Max(2, cell / 4)))
                    using (SolidBrush b = new SolidBrush(cols[i]))
                        g.FillPath(b, cp);
                }
                using (Pen pen = new Pen(Color.FromArgb(70, 255, 255, 255)))
                    g.DrawPath(pen, gp);
            }
            g.Restore(st);
        }

        private void DrawCover(Graphics g, Rectangle rect, string game, bool gray = false)
        {
            Image cover = GetCover(game);
            GraphicsState st = g.Save();
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = TextRenderingHint.AntiAlias;
            int radius = Math.Max(3, rect.Width / 8);
            using (GraphicsPath gp = RoundedRect(rect, radius))
            {
                g.SetClip(gp);
                if (cover != null && cover.Width > 0 && cover.Width != 96)
                {
                    double targetRatio = (double)rect.Width / rect.Height;
                    double srcRatio = (double)cover.Width / cover.Height;
                    Rectangle src;
                    if (srcRatio > targetRatio)
                    {
                        int sw = (int)(cover.Height * targetRatio);
                        src = new Rectangle((cover.Width - sw) / 2, 0, sw, cover.Height);
                    }
                    else
                    {
                        int sh = (int)(cover.Width / targetRatio);
                        src = new Rectangle(0, (cover.Height - sh) / 2, cover.Width, sh);
                    }
                    if (gray)
                    {
                        float v = 0.35f;
                        ColorMatrix cm = new ColorMatrix(new float[][] {
                            new float[] { v,    0,    0,    0, 0    },
                            new float[] { 0,    v,    0,    0, 0    },
                            new float[] { 0,    0,    v,    0, 0    },
                            new float[] { 0,    0,    0, 0.55f, 0   },
                            new float[] { 0.15f, 0.15f, 0.15f, 0, 1 }
                        });
                        try
                        {
                            using (ImageAttributes at = new ImageAttributes())
                            {
                                at.SetColorMatrix(cm);
                                g.DrawImage(cover, rect, src.X, src.Y, src.Width, src.Height, GraphicsUnit.Pixel, at);
                            }
                        }
                        catch { g.DrawImage(cover, rect, src, GraphicsUnit.Pixel); }
                    }
                    else
                        g.DrawImage(cover, rect, src, GraphicsUnit.Pixel);
                }
                else
                {
                    DrawPlaceholderTile(g, rect, game);
                }
                g.Restore(st);
                using (Pen pen = new Pen(Color.FromArgb(70, 255, 255, 255)))
                    g.DrawPath(pen, gp);
            }
        }

        private Bitmap ThumbBitmap(string game, int size)
        {
            Bitmap bmp = new Bitmap(size, size);
            using (Graphics g = Graphics.FromImage(bmp))
                DrawCover(g, new Rectangle(0, 0, size, size), game);
            return bmp;
        }

        // ---------- Steam 封面获取 ----------
        // “获取封面”按钮菜单：1=只给本机已安装的游戏补缺失封面；2=给列表所有游戏补缺失封面
        private void ShowCoverOptionsMenu(Control owner)
        {
            ContextMenuStrip cms = new ContextMenuStrip();
            cms.BackColor = ColInputBg;
            cms.ForeColor = ColText;
            cms.Renderer = new ToolStripProfessionalRenderer(new DarkMenuColorTable());
            ToolStripMenuItem miInstalled = new ToolStripMenuItem("获取已有游戏封面");
            miInstalled.Click += delegate { FetchMissingCovers(true); };
            ToolStripMenuItem miAll = new ToolStripMenuItem("获取所有游戏封面");
            miAll.Click += delegate { FetchMissingCovers(false); };
            cms.Items.Add(miInstalled);
            cms.Items.Add(miAll);
            cms.Show(owner, new Point(0, owner.Height));
        }

        // v5.32 "目录选择"下拉：游戏安装目录（自定义安装路径登记）/ 修改器存放目录
        private void ShowDirOptionsMenu(Control owner)
        {
            ContextMenuStrip cms = new ContextMenuStrip();
            cms.BackColor = ColInputBg;
            cms.ForeColor = ColText;
            cms.Renderer = new ToolStripProfessionalRenderer(new DarkMenuColorTable());
            ToolStripMenuItem miGameDir = new ToolStripMenuItem("游戏安装目录");
            miGameDir.Click += delegate { ConfigureGamePaths(); };
            ToolStripMenuItem miTrainerDir = new ToolStripMenuItem("修改器存放目录");
            miTrainerDir.Click += delegate { ChangeDir(); };
            cms.Items.Add(miGameDir);
            cms.Items.Add(miTrainerDir);
            cms.Show(owner, new Point(0, owner.Height));
        }

        // v5.33 "游戏修改器更新"下拉：只检查已安装游戏 / 检查全部游戏
        private void ShowUpdateOptionsMenu(Control owner)
        {
            ContextMenuStrip cms = new ContextMenuStrip();
            cms.BackColor = ColInputBg;
            cms.ForeColor = ColText;
            cms.Renderer = new ToolStripProfessionalRenderer(new DarkMenuColorTable());
            ToolStripMenuItem miInstalled = new ToolStripMenuItem("已安装游戏修改器");
            miInstalled.Click += delegate { CheckUpdates(true); };
            ToolStripMenuItem miAll = new ToolStripMenuItem("全部游戏修改器");
            miAll.Click += delegate { CheckUpdates(false); };
            cms.Items.Add(miInstalled);
            cms.Items.Add(miAll);
            cms.Show(owner, new Point(0, owner.Height));
        }

        // installedOnly=true 时只处理本机已安装（带平台标记）的游戏
        private void FetchMissingCovers(bool installedOnly)
        {
            List<string> missing = new List<string>();
            HashSet<string> seen = new HashSet<string>();
            foreach (Entry en in all)
            {
                if (en.Game == "(未整理)") continue;
                if (installedOnly && GetPlatform(en.Game) == null) continue;
                if (seen.Add(en.Game) && !File.Exists(CoverFile(en.Game))) missing.Add(en.Game);
            }
            // 检测"内容相同"的封面：不同游戏共用同一张图 = 之前搜索匹配错了，删除并重新获取。
            // 例外：登记表里记录了相同 Steam appid 的一组（同一个游戏的不同版本文件夹）共用封面是正常的，跳过。
            bool hasDups = false;
            try
            {
                if (Directory.Exists(CoversDir))
                {
                    Dictionary<string, string> stemToGame = new Dictionary<string, string>();
                    foreach (Entry en in all)
                    {
                        if (en.Game == "(未整理)") continue;
                        string st = SanitizeFileName(en.Game);
                        if (!stemToGame.ContainsKey(st)) stemToGame[st] = en.Game;
                    }
                    Dictionary<string, string> coverIds = LoadCoverIds(CoverIdsFile);
                    Dictionary<string, List<string>> byHash = new Dictionary<string, List<string>>();
                    foreach (string f in Directory.GetFiles(CoversDir, "*.jpg"))
                    {
                        string h = FileHashMd5(f);
                        if (h == null) continue;
                        if (!byHash.ContainsKey(h)) byHash[h] = new List<string>();
                        byHash[h].Add(f);
                    }
                    foreach (List<string> group in byHash.Values)
                    {
                        if (group.Count < 2) continue;
                        bool sameApp = true;
                        string knownId = null;
                        foreach (string f in group)
                        {
                            string st = Path.GetFileNameWithoutExtension(f);
                            string id;
                            if (!coverIds.TryGetValue(st, out id)) { sameApp = false; break; }
                            if (knownId == null) knownId = id;
                            else if (knownId != id) { sameApp = false; break; }
                        }
                        if (sameApp) continue;
                        hasDups = true;
                        foreach (string f in group)
                        {
                            string st = Path.GetFileNameWithoutExtension(f);
                            string g;
                            if (stemToGame.TryGetValue(st, out g) && !missing.Contains(g)
                                && !(installedOnly && GetPlatform(g) == null)) missing.Add(g);
                            try { File.Delete(f); } catch { }
                        }
                    }
                }
            }
            catch { }
            // 手工获取过的游戏（已有封面）也一并检查更新：按登记的 Steam appid 重新下载，
            // Steam 有新数据就同步（封面/官方中文名）；没有 appid 登记或获取失败则保持原样不动。
            List<string> manualUpdate = new List<string>();
            try
            {
                HashSet<string> manual = LoadManualGames(ManualGamesFile);
                if (manual.Count > 0)
                {
                    Dictionary<string, string> coverIds = LoadCoverIds(CoverIdsFile);
                    foreach (Entry en in all)
                    {
                        if (en.Game == "(未整理)") continue;
                        if (installedOnly && GetPlatform(en.Game) == null) continue;
                        if (!manual.Contains(en.Game)) continue;
                        if (!File.Exists(CoverFile(en.Game))) continue; // 缺封面的已在 missing 里
                        if (missing.Contains(en.Game)) continue;
                        string aid;
                        if (!coverIds.TryGetValue(SanitizeFileName(en.Game), out aid)) continue;
                        if (!manualUpdate.Contains(en.Game)) manualUpdate.Add(en.Game);
                    }
                }
            }
            catch { }
            List<string> todo = new List<string>(missing);
            foreach (string g in manualUpdate) if (!todo.Contains(g)) todo.Add(g);
            if (todo.Count == 0)
            {
                DarkMsg.Show(this, installedOnly ? "本机已安装的游戏都已有封面，也没有需要更新的手工获取游戏。" : "所有游戏都已有封面，也没有需要更新的手工获取游戏。", "获取封面", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return;
            }
            if (todo.Count > 20)
            {
                string dupNote = hasDups ? "\r\n检测到部分游戏共用了同一张封面，将一并重新获取。" : "";
                string upNote = manualUpdate.Count > 0
                    ? "\r\n其中 " + manualUpdate.Count + " 个是之前手工获取的游戏，将按记录的 Steam 信息静默更新；找不到的会保持原有封面和名称不变。"
                    : "";
                DialogResult dr = DarkMsg.Show(this,
                    (installedOnly ? "本机已安装的游戏" : "所有游戏") + "中将从 Steam 获取 " + missing.Count + " 个游戏的封面，可能需要几分钟。\r\n获取不到的游戏会使用自动生成的封面。" + dupNote + upNote + "\r\n\r\n是否继续？",
                    "获取封面", MessageBoxButtons.YesNo, MessageBoxIcon.Question);
                if (dr != DialogResult.Yes) return;
            }
            FetchCovers(todo, false);
        }

        private static string FileHashMd5(string path)
        {
            try
            {
                using (System.Security.Cryptography.MD5 md5 = System.Security.Cryptography.MD5.Create())
                using (FileStream fs = File.OpenRead(path))
                {
                    byte[] h = md5.ComputeHash(fs);
                    StringBuilder sb = new StringBuilder();
                    foreach (byte b in h) sb.Append(b.ToString("x2"));
                    return sb.ToString();
                }
            }
            catch { return null; }
        }

        private void FetchCovers(List<string> games, bool force)
        {
            if (!Directory.Exists(CoversDir))
            {
                try { Directory.CreateDirectory(CoversDir); }
                catch (Exception ex)
                {
                    DarkMsg.Show(this, "无法创建封面目录: " + ex.Message, "修改器管理器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    return;
                }
            }
            ProgressForm pf = new ProgressForm(games.Count, "正在从 Steam 获取封面...", "成功");
            Thread t = new Thread(delegate()
            {
                int done = 0, ok = 0;
                foreach (string g in games)
                {
                    if (pf.Canceled) break;
                    try
                    {
                        if (force)
                        {
                            string p = CoverFile(g);
                            if (File.Exists(p)) { try { File.Delete(p); } catch { } }
                        }
                        bool got = TryFetchSteamCover(g);
                        if (!got)
                        {
                            // 英文名搜不到时，改用中文名再搜一遍（Steam 上有中文商店页的游戏往往中文名能搜到）
                            string cn = ChineseName(g);
                            if (cn != null && cn != g) got = TryFetchSteamCover(g, cn);
                        }
                        if (got) ok++;
                    }
                    catch { }
                    done++;
                    pf.Report(done, g, ok);
                }
                pf.Finish();
            });
            t.IsBackground = true;
            t.Start();
            pf.ShowDialog(this);
            coverCache.Clear();
            ApplyFilter();
        }

        private static string HttpGetText(string url)
        {
            HttpWebRequest req = (HttpWebRequest)WebRequest.Create(url);
            req.Timeout = 8000;
            req.ReadWriteTimeout = 8000;
            req.UserAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
            using (HttpWebResponse resp = (HttpWebResponse)req.GetResponse())
            using (StreamReader sr = new StreamReader(resp.GetResponseStream(), Encoding.UTF8))
                return sr.ReadToEnd();
        }

        private static byte[] HttpGetBytes(string url)
        {
            HttpWebRequest req = (HttpWebRequest)WebRequest.Create(url);
            req.Timeout = 8000;
            req.ReadWriteTimeout = 8000;
            req.UserAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
            using (HttpWebResponse resp = (HttpWebResponse)req.GetResponse())
            using (MemoryStream ms = new MemoryStream())
            {
                resp.GetResponseStream().CopyTo(ms);
                return ms.ToArray();
            }
        }

        private bool TryFetchSteamCover(string game)
        {
            return TryFetchSteamCover(game, game);
        }

        // 手动输入名称获取封面：为指定游戏用自定义搜索词从 Steam 搜索封面
        private void FetchCoverManual(string game)
        {
            Form dlg = new Form();
            dlg.Text = "手动获取封面";
            dlg.FormBorderStyle = FormBorderStyle.FixedDialog;
            dlg.MaximizeBox = false;
            dlg.MinimizeBox = false;
            dlg.StartPosition = FormStartPosition.CenterParent;
            dlg.ClientSize = new Size(400, 150);
            dlg.BackColor = ColBg;
            dlg.ShowInTaskbar = false;
            dlg.HandleCreated += delegate { DarkWin.ApplyTitleBar(dlg); };

            string cn = ChineseName(game);
            Label lblTitle = new Label();
            lblTitle.Text = "为“" + (cn != null && cn != game ? cn + "（" + game + "）" : game) + "”获取封面";
            lblTitle.Location = new Point(16, 14);
            lblTitle.AutoSize = true;
            lblTitle.Font = new Font("Microsoft YaHei UI", 9.75F, FontStyle.Bold);
            lblTitle.ForeColor = ColText;

            Label lblHint = new Label();
            lblHint.Text = "输入在 Steam 商店能搜到的游戏名称（英文/中文均可）：";
            lblHint.Location = new Point(16, 46);
            lblHint.AutoSize = true;
            lblHint.ForeColor = ColSubText;

            TextBox txt = new TextBox();
            txt.Location = new Point(16, 72);
            txt.Size = new Size(368, 24);
            txt.BackColor = ColInputBg;
            txt.ForeColor = ColText;
            txt.BorderStyle = BorderStyle.FixedSingle;
            txt.Text = cn != null ? cn : game;
            txt.SelectAll();

            Button btnOk = new Button();
            btnOk.Text = "获取";
            btnOk.Location = new Point(224, 110);
            btnOk.Size = new Size(74, 28);
            btnOk.FlatStyle = FlatStyle.Flat;
            btnOk.BackColor = ColBtnBg;
            btnOk.ForeColor = ColText;
            btnOk.FlatAppearance.BorderColor = ColBtnBorder;
            btnOk.FlatAppearance.MouseOverBackColor = ColBtnHover;
            btnOk.FlatAppearance.MouseDownBackColor = ColBtnDown;

            Button btnNo = new Button();
            btnNo.Text = "取消";
            btnNo.Location = new Point(310, 110);
            btnNo.Size = new Size(74, 28);
            btnNo.FlatStyle = FlatStyle.Flat;
            btnNo.BackColor = ColBtnBg;
            btnNo.ForeColor = ColText;
            btnNo.FlatAppearance.BorderColor = ColBtnBorder;
            btnNo.FlatAppearance.MouseOverBackColor = ColBtnHover;
            btnNo.FlatAppearance.MouseDownBackColor = ColBtnDown;

            DialogResult result = DialogResult.None;
            btnOk.Click += delegate { result = DialogResult.OK; dlg.Close(); };
            btnNo.Click += delegate { result = DialogResult.Cancel; dlg.Close(); };
            dlg.AcceptButton = btnOk;
            dlg.CancelButton = btnNo;
            dlg.Controls.Add(lblTitle);
            dlg.Controls.Add(lblHint);
            dlg.Controls.Add(txt);
            dlg.Controls.Add(btnOk);
            dlg.Controls.Add(btnNo);
            dlg.ShowDialog(this);
            if (result != DialogResult.OK) return;

            string kw = txt.Text.Trim();
            if (kw.Length == 0) return;

            if (!Directory.Exists(CoversDir))
            {
                try { Directory.CreateDirectory(CoversDir); }
                catch (Exception ex)
                {
                    DarkMsg.Show(this, "无法创建封面目录: " + ex.Message, "修改器管理器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    return;
                }
            }

            ProgressForm pf = new ProgressForm(1, "正在从 Steam 获取封面...", "成功");
            bool[] okBox = new bool[1];
            Thread t = new Thread(delegate()
            {
                try { okBox[0] = TryFetchSteamCover(game, kw); }
                catch { okBox[0] = false; }
                pf.Report(1, kw, okBox[0] ? 1 : 0);
                pf.Finish();
            });
            t.IsBackground = true;
            t.Start();
            pf.ShowDialog(this);
            if (okBox[0])
            {
                // 用获取到的名称同步更新游戏显示名（写入 GameNames.txt，重启后仍生效）
                SaveGameName(game, kw);
                // 登记为手工获取：以后点"获取封面"时按 appid 静默更新，找不到数据则保持手工信息
                try { SaveManualGame(ManualGamesFile, game); }
                catch { }
            }
            coverCache.Clear();
            ApplyFilter();
            if (!okBox[0])
            {
                DarkMsg.Show(this, "没有找到“" + kw + "”的封面。\r\n可以换个名称（英文或中文）再试一次。", "获取封面", MessageBoxButtons.OK, MessageBoxIcon.Warning);
            }
        }

        // game = 本地游戏名（决定封面保存文件名）；search = 实际用于 Steam 搜索的名称
        private bool TryFetchSteamCover(string game, string search)
        {
            try
            {
                // 0) 封面登记表里有历史成功的 appid 时直接用（免搜索，省请求也避免被限流；
                //    手动输入名称获取封面时不走这里，以便用户纠正错误匹配）
                string appid = null;
                if (string.Equals(search, game, StringComparison.OrdinalIgnoreCase))
                {
                    try
                    {
                        Dictionary<string, string> ids = LoadCoverIds(CoverIdsFile);
                        ids.TryGetValue(SanitizeFileName(game), out appid);
                    }
                    catch { appid = null; }
                }
                // 1) Steam 社区搜索接口（英文效果好，中文常返回空）
                if (appid == null) appid = SteamSearchAppId(search);
                // 2) 失败再用商店搜索 JSON 接口（结果比搜索结果页稳定）
                if (appid == null) appid = SteamSearchAppIdStoreApi(search);
                // 3) 再失败用商店搜索结果页（支持中文关键词）
                if (appid == null) appid = SteamSearchAppIdStore(search);
                if (appid == null) return false;
                // 4) 常规 header 图（460x215，按用户要求恢复使用该图源）；老游戏 404 时走备选
                byte[] img = HttpGetBytesOrNone("https://cdn.steamstatic.com/steam/apps/" + appid + "/header.jpg");
                // 5) 备选：从商店页 HTML 提取实际 header 图 URL（新游戏用 hash 路径）
                if (img == null)
                {
                    try
                    {
                        string html = HttpGetText("https://store.steampowered.com/app/" + appid + "/?l=schinese");
                        Match m = Regex.Match(html, "https://[^\"'\\s]+/store_item_assets/steam/apps/" + appid + "/[0-9a-f]+/header[^\"'\\s]*?\\.(?:jpg|png|webp)");
                        if (m.Success) img = HttpGetBytesOrNone(m.Value);
                    }
                    catch { }
                }
                // 6) 再备选：library_hero 大图
                if (img == null) img = HttpGetBytesOrNone("https://cdn.steamstatic.com/steam/apps/" + appid + "/library_hero.jpg");
                if (img == null) return false;
                File.WriteAllBytes(CoverFile(game), img);
                // 登记封面对应的 Steam appid：重复封面检测时用来区分"真错误"与"同一游戏的不同版本"
                try { SaveCoverId(CoverIdsFile, SanitizeFileName(game), appid); }
                catch { }
                // 同步中英文游戏名称：从 Steam 中文商店数据取官方中文名，写入 GameNames.txt
                try
                {
                    string steamCn = SteamChineseName(appid);
                    if (steamCn != null && steamCn != game) SaveGameName(game, steamCn);
                }
                catch { }
                return true;
            }
            catch { }
            return false;
        }

        private static byte[] HttpGetBytesOrNone(string url)
        {
            try
            {
                byte[] b = HttpGetBytes(url);
                if (b != null && b.Length > 500) return b;
            }
            catch { }
            return null;
        }

        // 从 Steam 中文商店数据（appdetails, l=schinese）取游戏官方中文名；纯英文名视为无中文名
        private static string SteamChineseName(string appid)
        {
            try
            {
                string json = HttpGetText("https://store.steampowered.com/api/appdetails?appids=" + appid + "&l=schinese");
                Match m = Regex.Match(json, "\"name\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                if (!m.Success) return null;
                string name = m.Groups[1].Value;
                name = Regex.Replace(name, "\\\\u([0-9a-fA-F]{4})", delegate(Match mm)
                {
                    return ((char)int.Parse(mm.Groups[1].Value, NumberStyles.HexNumber)).ToString();
                });
                name = name.Replace("\\\"", "\"").Replace("\\\\", "\\").Trim();
                // 形如 "Subnautica - 深海迷航"：取含中文的后半段
                int dash = name.LastIndexOf(" - ", StringComparison.Ordinal);
                if (dash >= 0)
                {
                    string tail = name.Substring(dash + 3);
                    if (HasCjk(tail)) name = tail;
                }
                if (!HasCjk(name)) return null;
                return name;
            }
            catch { }
            return null;
        }

        private static bool HasCjk(string s)
        {
            foreach (char c in s)
                if (c >= 0x4E00 && c <= 0x9FFF) return true;
            return false;
        }

        // 把名称切成词：字母/数字/中文算词字符，其余（标点、空白）都是分隔符。
        // 先做 Unicode 分解并去掉组合符号，让 "Ragnarök" 与 "Ragnarok" 这类带变音字母的名称等价。
        private static string[] TokenizeWords(string s)
        {
            if (string.IsNullOrEmpty(s)) return new string[0];
            s = s.Normalize(NormalizationForm.FormKD);
            List<string> words = new List<string>();
            StringBuilder cur = new StringBuilder();
            foreach (char c in s)
            {
                if (char.GetUnicodeCategory(c) == System.Globalization.UnicodeCategory.NonSpacingMark) continue;
                if (char.IsLetterOrDigit(c)) cur.Append(char.ToLowerInvariant(c));
                else { if (cur.Length > 0) { words.Add(cur.ToString()); cur.Length = 0; } }
            }
            if (cur.Length > 0) words.Add(cur.ToString());
            return words.ToArray();
        }

        // 匹配评分（越低越好，-1 = 不可用）：
        //   0     = 结果名与查询完全一致
        //   1..99 = 查询的词全部出现在结果名里，但结果还多出别的词（如搜 Hollow Knight 拿到 Silksong），多出词越少分越低
        //   100+  = 反过来：结果名的词全部包含在查询里（如搜 "Dying Light Enhanced Edition" 只匹配到基础版 "Dying Light"），重叠词越多分越低
        // 这样"搜 Hollow Knight"不会拿到排在热度第一的"Hollow Knight: Silksong"，
        // 而"搜 XXX Enhanced Edition"在 Steam 只有基础版时仍能匹配到基础版。
        private static int NameMatchScore(string query, string name)
        {
            string[] qt = TokenizeWords(query);
            string[] nt = TokenizeWords(name);
            if (qt.Length == 0 || nt.Length == 0) return -1;
            int qHit = 0;
            foreach (string q in qt)
            {
                bool found = false;
                foreach (string n in nt) { if (n == q) { found = true; break; } }
                if (found) qHit++;
            }
            if (qHit == qt.Length)
            {
                if (nt.Length == qt.Length) return 0;
                int extra = 0;
                foreach (string n in nt)
                {
                    bool inQ = false;
                    foreach (string q in qt) { if (n == q) { inQ = true; break; } }
                    if (!inQ) extra += (n.Length > 2 ? 2 : 1);
                }
                return 1 + extra;
            }
            int nHit = 0;
            foreach (string n in nt)
            {
                bool inQ = false;
                foreach (string q in qt) { if (n == q) { inQ = true; break; } }
                if (!inQ) return -1;
                nHit++;
            }
            return 100 + (qt.Length - nHit);
        }

        private static string UnescapeJsonString(string s)
        {
            s = Regex.Replace(s, "\\\\u([0-9a-fA-F]{4})", delegate(Match mm)
            {
                return ((char)int.Parse(mm.Groups[1].Value, NumberStyles.HexNumber)).ToString();
            });
            return s.Replace("\\\"", "\"").Replace("\\/", "/").Replace("\\\\", "\\");
        }

        private static string CleanHtmlTitle(string s)
        {
            return s.Replace("&amp;", " ").Replace("&#39;", " ").Replace("&quot;", " ")
                    .Replace("&nbsp;", " ").Replace("&ndash;", " ").Replace("&mdash;", " ")
                    .Replace("&hellip;", " ").Replace("&#x26;", " ");
        }

        // 在一组 (appid, name) 候选里挑与查询最匹配的；全部匹配不上时返回 null，
        // 由调用方换下一种搜索方式（不再盲目取第一个结果——那正是图标张冠李戴的根源）
        private static string PickBestAppId(MatchCollection ms, string term, Func<Match, string> nameGetter)
        {
            string best = null;
            int bestScore = int.MaxValue;
            foreach (Match m in ms)
            {
                int sc = NameMatchScore(term, nameGetter(m));
                if (sc >= 0 && sc < bestScore) { bestScore = sc; best = m.Groups[1].Value; }
            }
            return best;
        }

        private static string SteamSearchAppId(string term)
        {
            try
            {
                string url = "https://steamcommunity.com/actions/SearchApps/" + Uri.EscapeDataString(term);
                string json = HttpGetText(url);
                MatchCollection ms = Regex.Matches(json, "\\{\"appid\":\"(\\d+)\",\"name\":\"((?:[^\"\\\\]|\\\\.)*)\"");
                return PickBestAppId(ms, term, delegate(Match m) { return UnescapeJsonString(m.Groups[2].Value); });
            }
            catch { }
            return null;
        }

        // Steam 商店搜索 JSON 接口：比搜索结果页稳定，中英文都支持
        private static string SteamSearchAppIdStoreApi(string term)
        {
            try
            {
                string url = "https://store.steampowered.com/api/storesearch/?term=" + Uri.EscapeDataString(term) + "&l=schinese&cc=US";
                string json = HttpGetText(url);
                // JSON 里 name 在 id 前面，与社区接口分组顺序相反，单独走评分循环
                MatchCollection ms = Regex.Matches(json, "\"name\":\"((?:[^\"\\\\]|\\\\.)*)\",\"id\":(\\d+)");
                string best = null;
                int bestScore = int.MaxValue;
                foreach (Match m in ms)
                {
                    int sc = NameMatchScore(term, UnescapeJsonString(m.Groups[1].Value));
                    if (sc >= 0 && sc < bestScore) { bestScore = sc; best = m.Groups[2].Value; }
                }
                return best;
            }
            catch { }
            return null;
        }

        private static string SteamSearchAppIdStore(string term)
        {
            try
            {
                string url = "https://store.steampowered.com/search/?l=schinese&term=" + Uri.EscapeDataString(term);
                string html = HttpGetText(url);
                // 只在真正的搜索结果区域内取 app 链接：
                // 页面顶部的"过滤提示"区也含 app 链接（被排除的商品），直接用全文会匹配错
                int idx = html.IndexOf("search_resultsRows", StringComparison.Ordinal);
                if (idx < 0) return null;
                string sub = html.Substring(idx);
                MatchCollection ms = Regex.Matches(sub,
                    "href=\"https://store\\.steampowered\\.com/app/(\\d+)/[^\"]*\"[^>]*>(?:(?!</a>).)*?<span class=\"title\">([^<]*)</span>",
                    RegexOptions.Singleline);
                return PickBestAppId(ms, term, delegate(Match m) { return CleanHtmlTitle(m.Groups[2].Value); });
            }
            catch { }
            return null;
        }

        // ---------- 平台安装检测（Steam / Epic / 自定义路径 → PC 标记） ----------

        internal string GetPlatform(string game)
        {
            string p;
            if (gamePlatform.TryGetValue(game, out p)) return p;
            return null;
        }

        private static string GamePathsFile
        {
            get { return Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "GamePaths.txt"); }
        }

        private string SteamAppIdFile
        {
            get { return Path.Combine(rootPath, "_steam_apps.txt"); }
        }

        // 读取自定义游戏安装路径（GamePaths.txt，每行一个，# 开头为注释）
        private static List<string> LoadExtraGamePaths()
        {
            List<string> list = new List<string>();
            try
            {
                if (!File.Exists(GamePathsFile)) return list;
                foreach (string line in File.ReadAllLines(GamePathsFile, Encoding.UTF8))
                {
                    string t = line.Trim();
                    if (t.Length == 0 || t.StartsWith("#")) continue;
                    if (Directory.Exists(t)) list.Add(t);
                }
            }
            catch { }
            return list;
        }

        // 名称归一化：小写并去掉空格和标点（中英文均保留）
        private static string NormName(string s)
        {
            System.Text.StringBuilder sb = new System.Text.StringBuilder();
            foreach (char c in s)
                if (char.IsLetterOrDigit(c)) sb.Append(char.ToLowerInvariant(c));
            return sb.ToString();
        }

        private static bool MatchNorm(HashSet<string> norm, string game)
        {
            string[] cands = new string[] { game, ChineseName(game) };
            foreach (string c in cands)
            {
                if (c == null) continue;
                if (norm.Contains(NormName(c))) return true;
                int dash = c.LastIndexOf(" - ", StringComparison.Ordinal);
                if (dash > 0)
                {
                    if (norm.Contains(NormName(c.Substring(0, dash)))) return true;
                    if (norm.Contains(NormName(c.Substring(dash + 3)))) return true;
                }
            }
            return false;
        }

        // Steam 已安装游戏 appid 集合（注册表定位 Steam 目录，含其他库）
        private static HashSet<string> SteamInstalledAppIds()
        {
            HashSet<string> ids = new HashSet<string>();
            try
            {
                string steam = null;
                try
                {
                    using (Microsoft.Win32.RegistryKey k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey("Software\\Valve\\Steam"))
                        if (k != null) steam = k.GetValue("SteamPath") as string;
                }
                catch { }
                if (steam == null || !Directory.Exists(Path.Combine(steam, "steamapps")))
                {
                    string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86);
                    string alt = Path.Combine(pf, "Steam");
                    if (Directory.Exists(Path.Combine(alt, "steamapps"))) steam = alt;
                }
                if (steam == null) return ids;
                List<string> libs = new List<string>();
                libs.Add(Path.Combine(steam, "steamapps"));
                string vdf = Path.Combine(steam, "steamapps", "libraryfolders.vdf");
                if (File.Exists(vdf))
                {
                    string txt = File.ReadAllText(vdf);
                    foreach (Match m in Regex.Matches(txt, "\"path\"\\s+\"([^\"]+)\""))
                    {
                        string p2 = m.Groups[1].Value.Replace("\\\\", "\\");
                        libs.Add(Path.Combine(p2, "steamapps"));
                    }
                }
                foreach (string dir in libs)
                {
                    try
                    {
                        foreach (string f in Directory.GetFiles(dir, "appmanifest_*.acf"))
                        {
                            string bn = Path.GetFileNameWithoutExtension(f);
                            if (bn.Length > "appmanifest_".Length)
                                ids.Add(bn.Substring("appmanifest_".Length));
                        }
                    }
                    catch { }
                }
            }
            catch { }
            return ids;
        }

        // Epic 已安装游戏名称集合（读取启动器 manifests 目录的 *.item）
        private static HashSet<string> EpicInstalledNames()
        {
            HashSet<string> names = new HashSet<string>();
            try
            {
                string dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),
                    "Epic", "EpicGamesLauncher", "Data", "Manifests");
                if (Directory.Exists(dir))
                {
                    foreach (string f in Directory.GetFiles(dir, "*.item"))
                    {
                        try
                        {
                            string json = File.ReadAllText(f);
                            Match m = Regex.Match(json, "\"DisplayName\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                            if (m.Success) names.Add(m.Groups[1].Value);
                            Match m2 = Regex.Match(json, "\"AppName\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                            if (m2.Success) names.Add(m2.Groups[1].Value);
                        }
                        catch { }
                    }
                }
            }
            catch { }
            // 新版启动器 (eglv2)：import-scan 的 .item 清单（含 DisplayName）
            try
            {
                string v2 = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "com.epicgames.eglv2");
                string scanDir = Path.Combine(v2, "import-scan", "v1-items");
                if (Directory.Exists(scanDir))
                {
                    foreach (string f in Directory.GetFiles(scanDir, "*.item"))
                    {
                        try
                        {
                            string json = File.ReadAllText(f);
                            Match m = Regex.Match(json, "\"DisplayName\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                            if (m.Success) names.Add(m.Groups[1].Value);
                        }
                        catch { }
                    }
                }
                // installations.jsonl：每条安装记录的目录名（兜底，覆盖新装游戏）
                string jsonl = Path.Combine(v2, "installations.jsonl");
                if (File.Exists(jsonl))
                {
                    foreach (string line in File.ReadAllLines(jsonl, Encoding.UTF8))
                    {
                        Match md = Regex.Match(line, "\"dir\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                        if (!md.Success) continue;
                        try
                        {
                            string d = md.Groups[1].Value.Replace("\\\\", "\\");
                            names.Add(Path.GetFileName(d.TrimEnd('\\')));
                        }
                        catch { }
                    }
                }
            }
            catch { }
            return names;
        }

        // 游戏名 → Steam appid 映射缓存（"-" 表示查过但未找到，当天不重复联网；隔天自动重试）
        private Dictionary<string, string> LoadSteamAppIdCache()
        {
            Dictionary<string, string> map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            string today = DateTime.Now.ToString("yyyy-MM-dd");
            try
            {
                if (!File.Exists(SteamAppIdFile)) return map;
                foreach (string line in File.ReadAllLines(SteamAppIdFile, Encoding.UTF8))
                {
                    string[] parts = line.Split('\t');
                    if (parts.Length < 2) continue;
                    if (parts[1] == "-")
                    {
                        // 负缓存只在当天有效，隔天重新查询（防止限流误判永久化）
                        if (parts.Length >= 3 && parts[2] == today) map[parts[0]] = "-";
                        continue;
                    }
                    map[parts[0]] = parts[1];
                }
            }
            catch { }
            return map;
        }

        // 删除缓存中的全部负结果（手动点"刷新"时调用，强制重新查询）
        private void PruneNegativeCache()
        {
            try
            {
                if (!File.Exists(SteamAppIdFile)) return;
                List<string> keep = new List<string>();
                foreach (string line in File.ReadAllLines(SteamAppIdFile, Encoding.UTF8))
                {
                    string[] parts = line.Split('\t');
                    if (parts.Length >= 2 && parts[1] == "-") continue;
                    keep.Add(line);
                }
                File.WriteAllLines(SteamAppIdFile, keep.ToArray(), new UTF8Encoding(true));
            }
            catch { }
        }

        private void StartPlatformScan()
        {
            HashSet<string> seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            List<string> games = new List<string>();
            foreach (Entry en in all)
                if (seen.Add(en.Game)) games.Add(en.Game);
            if (games.Count == 0) return;
            Thread t = new Thread(delegate()
            {
                try { DetectPlatforms(games); }
                catch { }
            });
            t.IsBackground = true;
            t.Start();
        }

        private void DetectPlatforms(List<string> games)
        {
            Dictionary<string, string> plat = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

            // Steam：本地已安装 appid + 游戏名→appid 映射（带缓存）
            HashSet<string> steamIds = SteamInstalledAppIds();
            if (steamIds.Count > 0)
            {
                Dictionary<string, string> appIds = LoadSteamAppIdCache();
                bool cacheDirty = false;
                foreach (string g in games)
                {
                    string id;
                    if (!appIds.TryGetValue(g, out id))
                    {
                        // 商店搜索接口（稳定）；社区搜索接口经常超时，不再使用
                        // 查不到时等 2.5 秒重试一次：偶发限流(429)会误判为未上架
                        id = SteamSearchAppIdStore(g);
                        if (id == null)
                        {
                            Thread.Sleep(2500);
                            id = SteamSearchAppIdStore(g);
                        }
                        if (id == null)
                        {
                            string cn = ChineseName(g);
                            if (cn != null && cn != g)
                            {
                                id = SteamSearchAppIdStore(cn);
                                if (id == null)
                                {
                                    Thread.Sleep(2500);
                                    id = SteamSearchAppIdStore(cn);
                                }
                            }
                        }
                        if (id == null) id = "-";
                        appIds[g] = id;
                        cacheDirty = true;
                        Thread.Sleep(300); // 避免商店接口限流（429）
                    }
                    if (id != "-" && steamIds.Contains(id)) plat[g] = "Steam";
                }
                if (cacheDirty)
                {
                    try
                    {
                        string today = DateTime.Now.ToString("yyyy-MM-dd");
                        List<string> lines = new List<string>();
                        foreach (KeyValuePair<string, string> kv in appIds)
                            lines.Add(kv.Key + "\t" + kv.Value + "\t" + today);
                        File.WriteAllLines(SteamAppIdFile, lines.ToArray(), new UTF8Encoding(true));
                    }
                    catch { }
                }
            }

            // Epic：manifests 中的 DisplayName / AppName + 自定义路径下的 "Epic Games" 目录
            HashSet<string> epicNames = EpicInstalledNames();
            foreach (string proot in LoadExtraGamePaths())
            {
                string epicDir = Path.Combine(proot, "Epic Games");
                if (!Directory.Exists(epicDir)) continue;
                try
                {
                    foreach (string d in Directory.GetDirectories(epicDir))
                        epicNames.Add(Path.GetFileName(d));
                }
                catch { }
            }
            if (epicNames.Count > 0)
            {
                HashSet<string> norm = new HashSet<string>();
                foreach (string n in epicNames)
                {
                    string nn = NormName(n);
                    if (nn.Length > 0) norm.Add(nn);
                    int dash = n.LastIndexOf(" - ", StringComparison.Ordinal);
                    if (dash > 0)
                    {
                        norm.Add(NormName(n.Substring(0, dash)));
                        norm.Add(NormName(n.Substring(dash + 3)));
                    }
                }
                foreach (string g in games)
                    if (!plat.ContainsKey(g) && MatchNorm(norm, g)) plat[g] = "Epic";
            }

            // 自定义安装路径下的一级目录 → PC 标记
            List<string> extra = LoadExtraGamePaths();
            if (extra.Count > 0)
            {
                HashSet<string> norm = new HashSet<string>();
                foreach (string root in extra)
                {
                    try
                    {
                        foreach (string d in Directory.GetDirectories(root))
                        {
                            string dn = Path.GetFileName(d);
                            string nn = NormName(dn);
                            if (nn.Length > 0) norm.Add(nn);
                            // 带版本号/破解组后缀的目录（如 xxx.v1.0.3128.1-P2P）去掉后缀再匹配一次
                            string trimmed = Regex.Replace(dn, "[\\._\\-\\s]+v\\d[\\w\\.\\-]*$", "", RegexOptions.IgnoreCase);
                            string tn = NormName(trimmed);
                            if (tn.Length > 0 && tn != nn) norm.Add(tn);
                        }
                    }
                    catch { }
                }
                foreach (string g in games)
                    if (!plat.ContainsKey(g) && MatchNorm(norm, g)) plat[g] = "PC";
            }

            try
            {
                if (IsHandleCreated)
                    BeginInvoke((MethodInvoker)delegate { gamePlatform = plat; ApplyFilter(); });
                else
                    gamePlatform = plat;
            }
            catch { gamePlatform = plat; }
        }

        // 定位游戏安装目录：Steam 安装记录 → Epic 安装记录 → 自定义路径一级目录
        private string FindGameDir(string game)
        {
            string target = NormName(game);
            string cn = ChineseName(game);
            string cnTarget = cn != null && cn != game ? NormName(cn) : null;

            // Steam：appid → appmanifest_<id>.acf（installdir / name）
            try
            {
                string id;
                if (LoadSteamAppIdCache().TryGetValue(game, out id) && id != null && id != "-" && id.Length > 0)
                {
                    string steam = null;
                    using (Microsoft.Win32.RegistryKey k = Microsoft.Win32.Registry.CurrentUser.OpenSubKey("Software\\Valve\\Steam"))
                        if (k != null) steam = k.GetValue("SteamPath") as string;
                    if (steam == null || !Directory.Exists(Path.Combine(steam, "steamapps")))
                    {
                        string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86);
                        string alt = Path.Combine(pf, "Steam");
                        if (Directory.Exists(Path.Combine(alt, "steamapps"))) steam = alt;
                    }
                    if (steam != null)
                    {
                        List<string> libs = new List<string>();
                        libs.Add(Path.Combine(steam, "steamapps"));
                        string vdf = Path.Combine(steam, "steamapps", "libraryfolders.vdf");
                        if (File.Exists(vdf))
                        {
                            foreach (Match m in Regex.Matches(File.ReadAllText(vdf), "\"path\"\\s+\"([^\"]+)\""))
                                libs.Add(Path.Combine(m.Groups[1].Value.Replace("\\\\", "\\"), "steamapps"));
                        }
                        foreach (string sa in libs)
                        {
                            string acf = Path.Combine(sa, "appmanifest_" + id + ".acf");
                            if (!File.Exists(acf)) continue;
                            string text = File.ReadAllText(acf);
                            Match mi = Regex.Match(text, "\"InstalDir\"\\s+\"((?:[^\"\\\\]|\\\\.)*)\"", RegexOptions.IgnoreCase);
                            if (mi.Success)
                            {
                                string inst = mi.Groups[1].Value.Replace("\\\\", "\\");
                                int root = inst.IndexOf("\\root\\", StringComparison.OrdinalIgnoreCase);
                                if (root >= 0 && root + 6 < inst.Length) inst = inst.Substring(root + 6);
                                // installdir 多数是相对目录名（如 "BlackMythWukong"），拼到该库的 steamapps\common 下
                                if (inst.IndexOf(':') < 0 && inst.IndexOf('\\') < 0)
                                    inst = Path.Combine(sa, "common", inst);
                                if (Directory.Exists(inst)) return inst;
                            }
                            Match mn = Regex.Match(text, "\"name\"\\s+\"([^\"]*)\"", RegexOptions.IgnoreCase);
                            if (mn.Success)
                            {
                                string nm = mn.Groups[1].Value;
                                string common = Path.Combine(sa, "common", nm);
                                if (Directory.Exists(common)) return common;
                                // 实际目录名可能与清单名不一致（自定义安装位置），按归一化名再匹配
                                string want = NormName(nm);
                                try
                                {
                                    foreach (string c in Directory.GetDirectories(Path.Combine(sa, "common")))
                                        if (NormName(Path.GetFileName(c)) == want) return c;
                                }
                                catch { }
                            }
                        }
                    }
                }
            }
            catch { }

            // Epic：.item 清单（DisplayName + ManifestLocation/InstallLocation）+ installations.jsonl 目录名
            try
            {
                string v2 = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "com.epicgames.eglv2");
                List<string> itemFiles = new List<string>();
                string scanDir = Path.Combine(v2, "import-scan", "v1-items");
                if (Directory.Exists(scanDir)) itemFiles.AddRange(Directory.GetFiles(scanDir, "*.item"));
                string oldDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), "Epic", "EpicGamesLauncher", "Data", "Manifests");
                if (Directory.Exists(oldDir)) itemFiles.AddRange(Directory.GetFiles(oldDir, "*.item"));
                foreach (string f in itemFiles)
                {
                    try
                    {
                        string json = File.ReadAllText(f);
                        Match md = Regex.Match(json, "\"DisplayName\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                        Match ml = Regex.Match(json, "\"ManifestLocation\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                        if (!ml.Success) ml = Regex.Match(json, "\"InstallLocation\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                        if (!ml.Success) continue;
                        string loc = ml.Groups[1].Value.Replace("\\\\", "\\");
                        string dir = loc;
                        int es = loc.LastIndexOf(".egstore", StringComparison.OrdinalIgnoreCase);
                        if (es > 0 && es + 8 >= loc.Length) dir = loc.Substring(0, es);
                        if (!Directory.Exists(dir)) continue;
                        bool hit = false;
                        if (md.Success)
                        {
                            string dn = md.Groups[1].Value;
                            hit = NormName(dn) == target || (cnTarget != null && NormName(dn) == cnTarget);
                            if (!hit)
                            {
                                int dash = dn.LastIndexOf(" - ", StringComparison.Ordinal);
                                if (dash > 0)
                                    hit = NormName(dn.Substring(0, dash)) == target || (cnTarget != null && NormName(dn.Substring(0, dash)) == cnTarget);
                            }
                        }
                        if (!hit)
                        {
                            string bn = NormName(Path.GetFileName(dir));
                            hit = bn == target || (cnTarget != null && bn == cnTarget);
                        }
                        if (hit) return dir;
                    }
                    catch { }
                }
                string jsonl = Path.Combine(v2, "installations.jsonl");
                if (File.Exists(jsonl))
                {
                    foreach (string line in File.ReadAllLines(jsonl, Encoding.UTF8))
                    {
                        Match md = Regex.Match(line, "\"dir\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"");
                        if (!md.Success) continue;
                        try
                        {
                            string d = md.Groups[1].Value.Replace("\\\\", "\\");
                            if (!Directory.Exists(d)) continue;
                            string bn = NormName(Path.GetFileName(d));
                            if (bn == target || (cnTarget != null && bn == cnTarget)) return d;
                        }
                        catch { }
                    }
                }
            }
            catch { }

            // 自定义安装路径：一级目录（含去掉版本号后缀匹配），以及其下 "Epic Games" 子目录
            try
            {
                foreach (string root in LoadExtraGamePaths())
                {
                    if (!Directory.Exists(root)) continue;
                    foreach (string d in Directory.GetDirectories(root))
                    {
                        string dn = Path.GetFileName(d);
                        bool hit = NormName(dn) == target || (cnTarget != null && NormName(dn) == cnTarget);
                        if (!hit)
                        {
                            string trimmed = Regex.Replace(dn, "[\\._\\-\\s]+v\\d[\\w\\.\\-]*$", "", RegexOptions.IgnoreCase);
                            hit = NormName(trimmed) == target || (cnTarget != null && NormName(trimmed) == cnTarget);
                        }
                        if (hit) return d;
                    }
                    string epicSub = Path.Combine(root, "Epic Games");
                    if (Directory.Exists(epicSub))
                    {
                        foreach (string d in Directory.GetDirectories(epicSub))
                        {
                            string dn = Path.GetFileName(d);
                            if (NormName(dn) == target || (cnTarget != null && NormName(dn) == cnTarget)) return d;
                        }
                    }
                }
            }
            catch { }
            return null;
        }

        // 安装路径设置对话框：编辑 GamePaths.txt（每行一个游戏安装根目录）
        private void ConfigureGamePaths()
        {
            Form dlg = new Form();
            dlg.Text = "安装路径设置";
            dlg.FormBorderStyle = FormBorderStyle.FixedDialog;
            dlg.MaximizeBox = false;
            dlg.MinimizeBox = false;
            dlg.StartPosition = FormStartPosition.CenterParent;
            dlg.ClientSize = new Size(460, 260);
            dlg.BackColor = ColBg;
            dlg.ShowInTaskbar = false;
            dlg.HandleCreated += delegate { DarkWin.ApplyTitleBar(dlg); };

            Label lblTitle = new Label();
            lblTitle.Text = "检索非平台 / 第三方安装的游戏（PC 标记）";
            lblTitle.Location = new Point(16, 12);
            lblTitle.AutoSize = true;
            lblTitle.Font = new Font("Microsoft YaHei UI", 9.75F, FontStyle.Bold);
            lblTitle.ForeColor = ColText;

            Label lblHint = new Label();
            lblHint.Text = "每行填写一个游戏安装根目录，程序会检索其中的一级游戏文件夹，\r\n与修改器对应的游戏将显示 PC 标记。例如：D:\\Games";
            lblHint.Location = new Point(16, 38);
            lblHint.AutoSize = true;
            lblHint.ForeColor = ColSubText;

            TextBox txt = new TextBox();
            txt.Location = new Point(16, 78);
            txt.Size = new Size(428, 120);
            txt.Multiline = true;
            txt.ScrollBars = ScrollBars.Vertical;
            txt.BackColor = ColInputBg;
            txt.ForeColor = ColText;
            txt.BorderStyle = BorderStyle.FixedSingle;
            txt.Font = new Font("Microsoft YaHei UI", 9F);
            try
            {
                if (File.Exists(GamePathsFile)) txt.Text = File.ReadAllText(GamePathsFile, Encoding.UTF8);
            }
            catch { }

            Button btnOk = new Button();
            btnOk.Text = "保存并检索";
            btnOk.Location = new Point(268, 214);
            btnOk.Size = new Size(90, 30);
            btnOk.FlatStyle = FlatStyle.Flat;
            btnOk.BackColor = ColBtnBg;
            btnOk.ForeColor = ColText;
            btnOk.FlatAppearance.BorderColor = ColBtnBorder;
            btnOk.FlatAppearance.MouseOverBackColor = ColBtnHover;
            btnOk.FlatAppearance.MouseDownBackColor = ColBtnDown;

            Button btnNo = new Button();
            btnNo.Text = "取消";
            btnNo.Location = new Point(364, 214);
            btnNo.Size = new Size(80, 30);
            btnNo.FlatStyle = FlatStyle.Flat;
            btnNo.BackColor = ColBtnBg;
            btnNo.ForeColor = ColText;
            btnNo.FlatAppearance.BorderColor = ColBtnBorder;
            btnNo.FlatAppearance.MouseOverBackColor = ColBtnHover;
            btnNo.FlatAppearance.MouseDownBackColor = ColBtnDown;

            bool[] saved = new bool[1];
            btnOk.Click += delegate { saved[0] = true; dlg.Close(); };
            btnNo.Click += delegate { dlg.Close(); };
            dlg.AcceptButton = btnOk;
            dlg.CancelButton = btnNo;
            dlg.Controls.Add(lblTitle);
            dlg.Controls.Add(lblHint);
            dlg.Controls.Add(txt);
            dlg.Controls.Add(btnOk);
            dlg.Controls.Add(btnNo);
            dlg.ShowDialog(this);
            if (!saved[0]) return;

            try
            {
                File.WriteAllText(GamePathsFile, txt.Text, new UTF8Encoding(true));
            }
            catch (Exception ex)
            {
                DarkMsg.Show(this, "保存失败：" + ex.Message, "安装路径设置", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }
            StartPlatformScan();
        }

        // ---------- FLiNG 更新检查 ----------
        private string FlingCacheFile
        {
            get { return Path.Combine(rootPath, "_fling_updates.txt"); }
        }

        private void LoadFlingCache()
        {
            try
            {
                if (!File.Exists(FlingCacheFile)) return;
                foreach (string line in File.ReadAllLines(FlingCacheFile, Encoding.UTF8))
                {
                    string[] parts = line.Split('\t');
                    if (parts.Length < 4) continue;
                    FlingInfo fi = new FlingInfo();
                    fi.Link = parts[3].Replace("\\/", "/");
                    fi.HasUpdate = parts[1] == "1";
                    fi.Seen = parts.Length >= 5 && parts[4] == "1";
                    DateTime d;
                    DateTime.TryParse(parts[2], CultureInfo.InvariantCulture, DateTimeStyles.None, out d);
                    fi.Modified = d;
                    flingInfo[parts[0]] = fi;
                }
            }
            catch { }
        }

        private void SaveFlingCache()
        {
            try
            {
                List<string> lines = new List<string>();
                foreach (KeyValuePair<string, FlingInfo> kv in flingInfo)
                {
                    lines.Add(string.Format(CultureInfo.InvariantCulture, "{0}\t{1}\t{2}\t{3}\t{4}",
                        kv.Key,
                        kv.Value.HasUpdate ? "1" : "0",
                        kv.Value.Modified.ToString("yyyy-MM-dd"),
                        kv.Value.Link,
                        kv.Value.Seen ? "1" : "0"));
                }
                File.WriteAllLines(FlingCacheFile, lines, Encoding.UTF8);
            }
            catch { }
        }

        private static string FlingNormalize(string s)
        {
            StringBuilder sb = new StringBuilder();
            foreach (char c in s)
            {
                if (c >= 'a' && c <= 'z') sb.Append(c);
                else if (c >= 'A' && c <= 'Z') sb.Append((char)(c + 32));
                else if (c >= '0' && c <= '9') sb.Append(c);
            }
            return sb.ToString();
        }

        // installedOnly=true 时只检查本机已安装（带 Steam/Epic/PC 标记）的游戏
        private void CheckUpdates(bool installedOnly)
        {
            List<string> games = new List<string>();
            HashSet<string> seen = new HashSet<string>();
            foreach (Entry en in all)
            {
                if (en.Game == "(未整理)") continue;
                if (installedOnly && GetPlatform(en.Game) == null) continue;
                if (seen.Add(en.Game)) games.Add(en.Game);
            }
            if (games.Count == 0)
            {
                DarkMsg.Show(this, "没有可检查的游戏。", "游戏修改器更新", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return;
            }

            ProgressForm pf = new ProgressForm(games.Count, "正在检查 FLiNG 更新...", "新版本");
            finalResult = new Dictionary<string, FlingInfo>();
            Thread t = new Thread(delegate()
            {
                int done = 0, found = 0;
                foreach (string g in games)
                {
                    if (pf.Canceled) break;
                    try
                    {
                        DateTime localMax = DateTime.MinValue;
                        foreach (Entry en in all)
                        {
                            if (en.Game == g && en.Modified > localMax) localMax = en.Modified;
                        }
                        FlingInfo fi = FetchFlingInfo(g);
                        if (fi != null)
                        {
                            fi.HasUpdate = fi.Modified > localMax.AddDays(2);
                            fi.Seen = false;
                            lock (finalResult) { finalResult[g] = fi; }
                            if (fi.HasUpdate) found++;
                        }
                    }
                    catch { }
                    done++;
                    pf.Report(done, g, found);
                    Thread.Sleep(150);
                }
                pf.Finish();
            });
            t.IsBackground = true;
            t.Start();
            pf.ShowDialog(this);
            if (!pf.Canceled && finalResult.Count > 0)
            {
                foreach (KeyValuePair<string, FlingInfo> kv in finalResult)
                    flingInfo[kv.Key] = kv.Value;
                SaveFlingCache();
            }
            ApplyFilter();
            if (!pf.Canceled)
            {
                int cnt = 0;
                foreach (KeyValuePair<string, FlingInfo> kv in finalResult)
                    if (kv.Value.HasUpdate) cnt++;
                DarkMsg.Show(this,
                    string.Format("检查完成：{0} 款游戏，其中 {1} 款在 FLiNG 上有更新的版本。", finalResult.Count, cnt),
                    "游戏修改器更新", MessageBoxButtons.OK, MessageBoxIcon.Information);
            }
        }

        private Dictionary<string, FlingInfo> finalResult;

        private FlingInfo FetchFlingInfo(string game)
        {
            try
            {
                string url = "https://flingtrainer.com/wp-json/wp/v2/posts?search=" + Uri.EscapeDataString(game) +
                             "&per_page=8&_fields=id,title,link,modified";
                string json = HttpGetText(url);
                string normGame = FlingNormalize(game);
                if (normGame.Length == 0) return null;

                string bestLink = null;
                DateTime bestDate = DateTime.MinValue;
                int bestScore = 0;

                string[] chunks = json.Split(new[] { "{\"id\":" }, StringSplitOptions.RemoveEmptyEntries);
                foreach (string chunk in chunks)
                {
                    Match linkM = Regex.Match(chunk, "\"link\":\"([^\"]+)\"");
                    Match modM = Regex.Match(chunk, "\"modified\":\"([^\"]+)\"");
                    Match titleM = Regex.Match(chunk, "\"rendered\":\"((?:[^\"\\\\]|\\\\.)*)\"");
                    if (!linkM.Success || !titleM.Success) continue;

                    string title = titleM.Groups[1].Value;
                    title = title.Replace("\\u2019", "'").Replace("\\\"", "\"").Replace(" Trainer", "").Replace(" trainer", "");
                    string normTitle = FlingNormalize(title);
                    if (normTitle.Length == 0) continue;

                    int score = 0;
                    if (normTitle == normGame) score = 100;
                    else if (normTitle.StartsWith(normGame)) score = 80;
                    else if (normGame.StartsWith(normTitle)) score = 60;
                    else if (normTitle.Contains(normGame) || normGame.Contains(normTitle)) score = 40;
                    if (score == 0) continue;

                    DateTime d;
                    if (modM.Success)
                        DateTime.TryParse(modM.Groups[1].Value, CultureInfo.InvariantCulture, DateTimeStyles.None, out d);
                    else
                        d = DateTime.MinValue;

                    if (score > bestScore || (score == bestScore && d > bestDate))
                    {
                        bestScore = score;
                        bestLink = linkM.Groups[1].Value.Replace("\\/", "/");
                        bestDate = d;
                    }
                }
                if (bestLink == null) return null;
                FlingInfo fi = new FlingInfo();
                fi.Link = bestLink;
                fi.Modified = bestDate;
                return fi;
            }
            catch { return null; }
        }

        // ---------- FLiNG 下载 ----------
        public class FlingFile
        {
            public string Url = "";
            public string Title = "";
            public DateTime Date = DateTime.MinValue;
        }

        private List<FlingFile> FetchFlingFiles(string pageLink)
        {
            List<FlingFile> list = new List<FlingFile>();
            string html = HttpGetText(pageLink);
            MatchCollection links = Regex.Matches(html, "<a class=\"attachment-link\" href=\"([^\"]+)\"[^>]*title=\"([^\"]*)\"");
            if (links == null) return list;
            foreach (Match m in links)
            {
                FlingFile ff = new FlingFile();
                ff.Url = m.Groups[1].Value;
                ff.Title = m.Groups[2].Value;
                string after = html.Substring(m.Index, Math.Min(html.Length - m.Index, 500));
                Match dm = Regex.Match(after, @"(\d{4})-(\d{2})-(\d{2})");
                if (dm.Success)
                {
                    DateTime d;
                    if (DateTime.TryParse(dm.Groups[1].Value + "-" + dm.Groups[2].Value + "-" + dm.Groups[3].Value,
                        CultureInfo.InvariantCulture, DateTimeStyles.None, out d))
                        ff.Date = d;
                }
                list.Add(ff);
            }
            return list;
        }

        private string GuessExtension(string path)
        {
            try
            {
                byte[] b = new byte[4];
                using (FileStream fs = File.OpenRead(path))
                    fs.Read(b, 0, 4);
                if (b[0] == 0x50 && b[1] == 0x4B) return ".zip";
                if (b[0] == 0x52 && b[1] == 0x61 && b[2] == 0x72 && b[3] == 0x21) return ".rar";
                if (b[0] == 0x37 && b[1] == 0x7A) return ".7z";
                if (b[0] == 0x4D && b[1] == 0x5A) return ".exe";
            }
            catch { }
            return null;
        }

        private void DownloadLatest(string game)
        {
            FlingInfo fi = GetFlingInfo(game);
            if (fi == null || fi.Link == null || fi.Link.Length == 0)
            {
                DarkMsg.Show(this, "该游戏还没有检查过更新，请先点击“游戏修改器更新”。", "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return;
            }
            // 找到游戏所在文件夹
            string folder = null;
            foreach (Entry en in all)
            {
                if (en.Game == game)
                {
                    folder = Path.GetDirectoryName(en.Path);
                    break;
                }
            }
            if (folder == null || !Directory.Exists(folder))
            {
                DarkMsg.Show(this, "找不到游戏文件夹。", "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }
            string curl = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "curl.exe");
            if (!File.Exists(curl))
            {
                DarkMsg.Show(this, "系统缺少 curl.exe，无法直接下载，将为你打开网页。", "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                try { Process.Start(fi.Link); } catch { }
                return;
            }

            Cursor = Cursors.WaitCursor;
            try
            {
                List<FlingFile> files = FetchFlingFiles(fi.Link);
                if (files.Count == 0)
                {
                    DarkMsg.Show(this, "页面上没有解析到下载文件，可能页面结构有变化，请右键“打开 FLiNG 修改器页面”手动下载。",
                        "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    return;
                }
                FlingFile best = files[0];
                foreach (FlingFile ff in files)
                    if (ff.Date > best.Date) best = ff;

                string safeName = string.Join(".", best.Title.Split(Path.GetInvalidFileNameChars()));
                if (safeName.Length == 0) safeName = "Trainer-FLiNG";
                string outPath = Path.Combine(folder, safeName);

                string ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
                string args = "-L -s --max-time 120 -A \"" + ua + "\" -e \"" + fi.Link + "\" -o \"" + outPath + "\" \"" + best.Url + "\"";
                ProcessStartInfo psi = new ProcessStartInfo();
                psi.FileName = curl;
                psi.Arguments = args;
                psi.UseShellExecute = false;
                psi.CreateNoWindow = true;
                using (Process p = Process.Start(psi))
                {
                    if (!p.WaitForExit(125000))
                    {
                        try { p.Kill(); } catch { }
                        DarkMsg.Show(this, "下载超时。", "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                        return;
                    }
                }
                if (!File.Exists(outPath) || new FileInfo(outPath).Length < 100)
                {
                    DarkMsg.Show(this, "下载失败，请右键“打开 FLiNG 修改器页面”手动下载。", "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    return;
                }
                // FLiNG 文件名自带多个点，需判断是否为真正的压缩包/程序扩展名
                string curExt = Path.GetExtension(outPath).ToLowerInvariant();
                if (curExt != ".exe" && curExt != ".zip" && curExt != ".rar" && curExt != ".7z")
                {
                    string ext = GuessExtension(outPath);
                    if (ext != null)
                    {
                        try { File.Move(outPath, outPath + ext); outPath = outPath + ext; } catch { }
                    }
                }
                fi.HasUpdate = false;
                SaveFlingCache();
                MarkRecent(game, "upd");
                Scan();
                ApplyFilter();
                DarkMsg.Show(this, "已下载：" + Path.GetFileName(outPath) + "\n位置：" + folder,
                    "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Information);
            }
            catch (Exception ex)
            {
                DarkMsg.Show(this, "下载出错：" + ex.Message + "\n可以右键“打开 FLiNG 修改器页面”手动下载。",
                    "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
            }
            finally
            {
                Cursor = Cursors.Default;
            }
        }

        // ---------- v5.29：FLiNG 信息弹窗 / 双击打开官网 / 帮助；v5.30：添加新游戏快捷入口 / 链接直达 ----------

        // 双击游戏（列表）：打开该游戏的 FLiNG 官方页面
        private void OpenFlingPage(string game)
        {
            FlingInfo fi = GetFlingInfo(game);
            string link = fi != null ? fi.Link : null;
            if (link == null || link.Length == 0)
            {
                Cursor = Cursors.WaitCursor;
                try
                {
                    FlingInfo nf = FetchFlingInfo(game);
                    if (nf != null && nf.Link != null && nf.Link.Length > 0)
                    {
                        lock (flingInfo) flingInfo[game] = nf;
                        SaveFlingCache();
                        link = nf.Link;
                    }
                }
                catch { }
                finally { Cursor = Cursors.Default; }
            }
            if (link == null || link.Length == 0)
                link = "https://flingtrainer.com/?s=" + Uri.EscapeDataString(game);
            try { Process.Start(link); } catch { }
        }

        // v5.32：工具栏"帮助"按键已删除；帮助内容以 使用说明.txt（帮助文件）随软件目录发布

        // 用 curl 下载文件到 outPath；成功返回 null，失败返回错误信息
        private string DownloadFileCore(string url, string referer, string outPath)
        {
            string curl = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System), "curl.exe");
            if (!File.Exists(curl)) return "系统缺少 curl.exe";
            string ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
            // v5.32：加连接超时，避免服务器无响应时干等
            string args = "-L -s --connect-timeout 15 --max-time 120 -A \"" + ua + "\" -e \"" + referer + "\" -o \"" + outPath + "\" \"" + url + "\"";
            ProcessStartInfo psi = new ProcessStartInfo();
            psi.FileName = curl;
            psi.Arguments = args;
            psi.UseShellExecute = false;
            psi.CreateNoWindow = true;
            int ec = -1;
            try
            {
                using (Process p = Process.Start(psi))
                {
                    if (!p.WaitForExit(125000))
                    {
                        try { p.Kill(); } catch { }
                        LogDownload(url, "timeout");
                        return "下载超时";
                    }
                    ec = p.ExitCode;
                }
            }
            catch (Exception ex) { LogDownload(url, "exception: " + ex.Message); return ex.Message; }
            long sz = 0;
            try { if (File.Exists(outPath)) sz = new FileInfo(outPath).Length; } catch { }
            LogDownload(url, "exit=" + ec + " size=" + sz);
            if (!File.Exists(outPath) || sz < 100) return "下载的文件无效";
            return null;
        }

        // v5.32：下载诊断日志，出问题时可查 _download_log.txt
        private void LogDownload(string url, string result)
        {
            try
            {
                File.AppendAllText(Path.Combine(rootPath, "_download_log.txt"),
                    DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss") + "\t" + result + "\t" + url + "\n");
            }
            catch { }
        }

        // FLiNG 文件名自带多个点，按魔数判断真正的扩展名并改名
        private string FixTrainerExt(string outPath)
        {
            try
            {
                string curExt = Path.GetExtension(outPath).ToLowerInvariant();
                if (curExt != ".exe" && curExt != ".zip" && curExt != ".rar" && curExt != ".7z")
                {
                    string ext = GuessExtension(outPath);
                    if (ext != null) { try { File.Move(outPath, outPath + ext); return outPath + ext; } catch { } }
                }
            }
            catch { }
            return outPath;
        }

        // FLiNG 信息弹窗：显示某游戏的 FLiNG 页面与文件列表，点击下载（已有游戏→原目录；新游戏→新建目录）
        private void ShowFlingInfo(string game)
        {
            Form dlg = new Form();
            dlg.Text = "FLiNG 修改器信息";
            dlg.BackColor = ColBg;
            dlg.Size = new Size(700, 560);
            dlg.MinimumSize = new Size(560, 420);
            dlg.StartPosition = FormStartPosition.CenterParent;
            dlg.Font = new Font("Microsoft YaHei UI", 9F);
            dlg.HandleCreated += delegate { DarkWin.ApplyTitleBar(dlg); };

            Label lblQ = new Label { Text = "搜索", AutoSize = true, Location = new Point(16, 18), ForeColor = ColSubText };
            TextBox txtQ = new TextBox
            {
                Location = new Point(52, 14),
                Width = 250,
                BackColor = ColInputBg,
                ForeColor = ColText,
                BorderStyle = BorderStyle.FixedSingle,
                Text = game ?? ""
            };
            string[] finalLink = new string[1];
            Action<string> load = null;
            txtQ.KeyDown += delegate(object s, KeyEventArgs e) { if (e.KeyCode == Keys.Enter) load(txtQ.Text.Trim()); };
            Button btnQ = MakeButton("搜索", new Point(310, 14), 60, false);
            Button btnOpen = MakeButton("打开官方页面", new Point(378, 14), 104, false);
            Label lblHint = new Label
            {
                AutoSize = true,
                Location = new Point(492, 19),
                ForeColor = ColSubText,
                Text = "点击列表中的修改器即可下载"
            };
            Label lblTitle = new Label
            {
                AutoSize = true,
                Location = new Point(16, 50),
                ForeColor = ColText,
                Text = "正在搜索 FLiNG..."
            };

            ListView lvT = new ListView();
            lvT.View = View.Details;
            lvT.FullRowSelect = true;
            lvT.HideSelection = false;
            lvT.BackColor = ColPanel;
            lvT.ForeColor = ColText;
            lvT.BorderStyle = BorderStyle.None;
            lvT.Location = new Point(16, 78);
            lvT.Size = new Size(652, 430);
            lvT.Anchor = AnchorStyles.Top | AnchorStyles.Left | AnchorStyles.Right | AnchorStyles.Bottom;
            lvT.Columns.Add("修改器文件", 480);
            lvT.Columns.Add("日期", 120);
            lvT.OwnerDraw = true;
            int[] headerH = new int[1];
            lvT.DrawColumnHeader += delegate(object s, DrawListViewColumnHeaderEventArgs e)
            {
                Rectangle r = e.Bounds;
                headerH[0] = r.Height;
                using (SolidBrush b = new SolidBrush(ColRowAlt))
                    e.Graphics.FillRectangle(b, r);
                using (Pen p = new Pen(ColBorder))
                    e.Graphics.DrawLine(p, r.Left, r.Bottom - 1, r.Right, r.Bottom - 1);
                TextRenderer.DrawText(e.Graphics, e.Header.Text, lvT.Font,
                    new Rectangle(r.X + 6, r.Y, r.Width - 8, r.Height), ColSubText,
                    TextFormatFlags.Left | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
            };
            lvT.DrawSubItem += delegate(object s, DrawListViewSubItemEventArgs e)
            {
                Rectangle r = e.Bounds;
                bool sel = e.Item.Selected;
                Color bg = sel ? ColCardSel1 : (e.Item.Index % 2 == 0 ? ColRow : ColRowAlt);
                using (SolidBrush b = new SolidBrush(bg))
                    e.Graphics.FillRectangle(b, r);
                if (sel)
                    using (SolidBrush ab = new SolidBrush(ColAccent))
                        e.Graphics.FillRectangle(ab, r.X, r.Y, 2, r.Height);
                Color fg = sel ? ColSelText : ColRowText;
                TextRenderer.DrawText(e.Graphics, e.SubItem.Text, lvT.Font,
                    new Rectangle(r.X + 6, r.Y, r.Width - 12, r.Height), fg,
                    TextFormatFlags.Left | TextFormatFlags.VerticalCenter | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
            };
            // v5.30：末列宽度自适应铺满控件宽，杜绝原生表头右侧白条
            Action fitCols = delegate
            {
                int w = lvT.ClientSize.Width;
                if (w > 100 && lvT.Columns.Count > 0)
                {
                    int other = 0;
                    for (int i = 0; i < lvT.Columns.Count - 1; i++) other += lvT.Columns[i].Width;
                    int last = Math.Max(60, w - other);
                    if (lvT.Columns[lvT.Columns.Count - 1].Width != last)
                        lvT.Columns[lvT.Columns.Count - 1].Width = last;
                }
            };
            lvT.SizeChanged += delegate { fitCols(); };
            lvT.HandleCreated += delegate { fitCols(); };

            Action<string, string> download = null;
            download = delegate(string ffTitle, string ffUrl)
            {
                string gname = game;
                if (gname == null)
                {
                    string normTitle = FlingNormalize(ffTitle);
                    if (normTitle.Length > 0)
                        foreach (Entry en in all)
                            if (FlingNormalize(en.Game) == normTitle) { gname = en.Game; break; }
                    if (gname == null)
                    {
                        gname = ffTitle;
                        int i = gname.IndexOf(" Trainer", StringComparison.OrdinalIgnoreCase);
                        if (i > 0) gname = gname.Substring(0, i);
                        // v5.31：点号转空格 + 去掉版本后缀，否则 Steam 封面检索匹配不到
                        gname = CleanGameName(gname);
                        gname = gname.Replace('.', ' ').Replace("  ", " ").Trim();
                    }
                }
                string folder = null;
                lock (all)
                    foreach (Entry en in all)
                        if (en.Game == gname) { folder = Path.GetDirectoryName(en.Path); break; }
                bool isNew = folder == null || !Directory.Exists(folder);
                if (isNew)
                {
                    DialogResult dr = DarkMsg.Show(dlg,
                        "本地没有「" + gname + "」的修改器目录。\r\n将在修改器目录下新建文件夹并下载该修改器，随后自动扫描登记并尝试获取封面，是否继续？",
                        "下载修改器", MessageBoxButtons.YesNo, MessageBoxIcon.Question);
                    if (dr != DialogResult.Yes) return;
                    try { Directory.CreateDirectory(Path.Combine(rootPath, gname)); }
                    catch (Exception ex)
                    {
                        DarkMsg.Show(dlg, "新建目录失败：" + ex.Message, "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                        return;
                    }
                    folder = Path.Combine(rootPath, gname);
                }
                string safeName = string.Join(".", ffTitle.Split(Path.GetInvalidFileNameChars()));
                if (safeName.Length == 0) safeName = "Trainer-FLiNG";
                string outPath = Path.Combine(folder, safeName);
                string referer = finalLink[0];

                ProgressForm pf = new ProgressForm(1, "正在下载：" + safeName, "完成");
                pf.WatchFile = outPath;
                string[] errBox = new string[1];
                string[] pathBox = new string[1];
                Thread th = new Thread(delegate()
                {
                    errBox[0] = DownloadFileCore(ffUrl, referer, outPath);
                    if (errBox[0] == null) pathBox[0] = FixTrainerExt(outPath);
                    try { pf.Report(1, safeName, errBox[0] == null ? 1 : 0); } catch { }
                    try { pf.Finish(); } catch { }
                });
                th.IsBackground = true;
                // v5.32 修复：漏了 th.Start() 导致下载线程从未启动，进度框一直假死
                th.Start();
                pf.ShowDialog(dlg);
                if (errBox[0] != null)
                {
                    DarkMsg.Show(dlg, "下载失败：" + errBox[0], "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    return;
                }
                // 用户提前关掉进度框时线程可能还没跑完，不能误报成功
                if (pathBox[0] == null) return;
                Cursor = Cursors.WaitCursor;
                try
                {
                    if (isNew)
                    {
                        Scan();
                        // v5.32：标记键用列表实际名称（按下载目录反查），保证徽章能对上
                        string markKey = gname;
                        foreach (Entry en in all)
                            if (string.Equals(Path.GetDirectoryName(en.Path) ?? "", folder, StringComparison.OrdinalIgnoreCase))
                            { markKey = en.Game; break; }
                        MarkRecent(markKey, "new");
                        ApplyFilter();
                    }
                    else
                    {
                        FlingInfo fi = GetFlingInfo(gname);
                        if (fi != null) { fi.HasUpdate = false; SaveFlingCache(); }
                        MarkRecent(gname, "upd");
                        Scan();
                        ApplyFilter();
                    }
                }
                finally { Cursor = Cursors.Default; }
                DarkMsg.Show(dlg, "已下载：" + Path.GetFileName(pathBox[0]) + "\r\n位置：" + folder,
                    "下载修改器", MessageBoxButtons.OK, MessageBoxIcon.Information);
                // v5.32：新游戏下载后，检索封面/平台信息前先征得用户同意，并显示进度与结果
                if (isNew && !File.Exists(CoverFile(gname)))
                {
                    DialogResult dr2 = DarkMsg.Show(dlg,
                        "是否现在联网检索「" + gname + "」的封面与平台信息？\r\n（检索失败可稍后右键该游戏选“获取/更新封面”重试）",
                        "检索封面", MessageBoxButtons.YesNo, MessageBoxIcon.Question);
                    if (dr2 == DialogResult.Yes)
                    {
                        ProgressForm pf2 = new ProgressForm(1, "正在检索封面：" + gname, "完成");
                        string cg = gname;
                        bool[] okBox = new bool[1];
                        Thread t2 = new Thread(delegate()
                        {
                            try { okBox[0] = TryFetchSteamCover(cg, cg); } catch { }
                            try { pf2.Report(1, cg, okBox[0] ? 1 : 0); } catch { }
                            try { pf2.Finish(); } catch { }
                        });
                        t2.IsBackground = true;
                        t2.Start();
                        pf2.ShowDialog(dlg);
                        if (okBox[0])
                        {
                            coverCache.Clear();
                            ApplyFilter();
                            StartPlatformScan();
                            DarkMsg.Show(dlg, "已获取「" + gname + "」的封面与平台信息。", "检索封面", MessageBoxButtons.OK, MessageBoxIcon.Information);
                        }
                        else
                        {
                            DarkMsg.Show(dlg, "检索封面失败，可能是网络不通。可稍后右键该游戏选“获取/更新封面”重试。",
                                "检索封面", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                        }
                    }
                }
            };

            load = delegate(string q)
            {
                if (q == null || q.Length == 0) return;
                bool isUrl = q.StartsWith("http", StringComparison.OrdinalIgnoreCase);
                lblTitle.Text = isUrl ? "正在加载 FLiNG 页面..." : "正在搜索 FLiNG：" + q + " ...";
                lvT.Items.Clear();
                finalLink[0] = null;
                Thread th = new Thread(delegate()
                {
                    FlingInfo fi = null;
                    List<FlingFile> fl = null;
                    string link = null;
                    try
                    {
                        if (isUrl)
                        {
                            link = q;
                            try { fl = FetchFlingFiles(link); } catch { fl = new List<FlingFile>(); }
                        }
                        else
                        {
                            fi = FetchFlingInfo(q);
                            link = fi != null ? fi.Link : null;
                            if (link != null && link.Length > 0)
                                try { fl = FetchFlingFiles(link); } catch { fl = new List<FlingFile>(); }
                        }
                    }
                    catch { }
                    try
                    {
                        if (dlg.IsDisposed) return;
                        dlg.BeginInvoke((MethodInvoker)delegate
                        {
                            finalLink[0] = link;
                            if (link == null || link.Length == 0)
                            {
                                lblTitle.Text = "没有在 FLiNG 上找到与「" + q + "」匹配的页面，可点“打开官方页面”用搜索页查找。";
                                return;
                            }
                            if (fi != null)
                            {
                                lock (flingInfo) flingInfo[q] = fi;
                                SaveFlingCache();
                            }
                            lblTitle.Text = fi != null
                                ? q + " · FLiNG 页面更新：" + (fi.Modified != DateTime.MinValue ? fi.Modified.ToString("yyyy-MM-dd") : "未知")
                                : "FLiNG 页面（链接模式）· 已加载文件列表";
                            if (fl == null || fl.Count == 0)
                            {
                                lblTitle.Text += " · 页面上没有解析到下载文件";
                                return;
                            }
                            lvT.BeginUpdate();
                            foreach (FlingFile ff in fl)
                            {
                                ListViewItem it = new ListViewItem(new string[]
                                {
                                    ff.Title,
                                    ff.Date != DateTime.MinValue ? ff.Date.ToString("yyyy-MM-dd") : ""
                                });
                                it.Tag = ff;
                                lvT.Items.Add(it);
                            }
                            lvT.EndUpdate();
                        });
                    }
                    catch { }
                });
                th.IsBackground = true;
                th.Start();
            };

            btnQ.Click += delegate { load(txtQ.Text.Trim()); };
            btnOpen.Click += delegate
            {
                string link = finalLink[0];
                if (link == null || link.Length == 0)
                {
                    string q = txtQ.Text.Trim();
                    if (q.Length > 0) link = "https://flingtrainer.com/?s=" + Uri.EscapeDataString(q);
                    else link = "https://flingtrainer.com";
                }
                try { Process.Start(link); } catch { }
            };
            lvT.Click += delegate
            {
                if (lvT.SelectedItems.Count == 0) return;
                FlingFile ff = (FlingFile)((ListViewItem)lvT.SelectedItems[0]).Tag;
                if (ff == null || ff.Url == null || ff.Url.Length == 0) return;
                download(ff.Title ?? "", ff.Url);
            };
            lvT.KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.KeyCode != Keys.Enter || lvT.SelectedItems.Count == 0) return;
                FlingFile ff = (FlingFile)((ListViewItem)lvT.SelectedItems[0]).Tag;
                if (ff != null && ff.Url != null && ff.Url.Length > 0) download(ff.Title ?? "", ff.Url);
            };

            dlg.Controls.Add(lblQ);
            dlg.Controls.Add(txtQ);
            dlg.Controls.Add(btnQ);
            dlg.Controls.Add(btnOpen);
            dlg.Controls.Add(lblHint);
            dlg.Controls.Add(lblTitle);
            dlg.Controls.Add(lvT);
            if (game == null || game.Length == 0)
                lblTitle.Text = "输入游戏名回车搜索，或粘贴 FLiNG 页面链接回车直达";
            load(game != null && game.Length > 0 ? game : txtQ.Text.Trim());
            dlg.ShowDialog(this);
        }

        // ---------- 筛选与显示 ----------
        private void UpdateDateRange()
        {
            dtpFrom.Visible = (cmbDate.SelectedIndex == 5);
            ApplyFilter();
        }

        private void ApplyFilter()
        {
            string text = txtSearch.Text.Trim().ToLowerInvariant();
            DateTime from = DateTime.MinValue;
            DateTime to = DateTime.MaxValue;
            switch (cmbDate.SelectedIndex)
            {
                case 1: from = DateTime.Now.AddDays(-7); break;
                case 2: from = DateTime.Now.AddDays(-30); break;
                case 3: from = DateTime.Now.AddDays(-90); break;
                case 4: from = new DateTime(DateTime.Now.Year, 1, 1); break;
                case 5: from = dtpFrom.Value.Date; to = DateTime.Now.AddDays(1); break;
            }

            current.Clear();
            foreach (Entry en in all)
            {
                if (en.Modified < from || en.Modified > to) continue;
                if (text.Length > 0 &&
                    en.Game.ToLowerInvariant().IndexOf(text) < 0 &&
                    en.Name.ToLowerInvariant().IndexOf(text) < 0) continue;
                current.Add(en);
            }

            switch (cmbSort.SelectedIndex)
            {
                case 0: current.Sort(delegate(Entry a, Entry b) { return string.Compare(a.Name, b.Name, StringComparison.OrdinalIgnoreCase); }); break;
                case 1: current.Sort(delegate(Entry a, Entry b) { return b.Modified.CompareTo(a.Modified); }); break;
                case 2: current.Sort(delegate(Entry a, Entry b) { return a.Modified.CompareTo(b.Modified); }); break;
                case 3: current.Sort(delegate(Entry a, Entry b) { return b.Size.CompareTo(a.Size); }); break;
            }

            Dictionary<string, int> counts = new Dictionary<string, int>();
            foreach (Entry en in current)
            {
                int c;
                counts.TryGetValue(en.Game, out c);
                counts[en.Game] = c + 1;
            }
            List<string> gl = new List<string>(counts.Keys);
            string prevSel = null;
            object selObj = lstGames.SelectedItem;
            if (selObj != null)
            {
                string ssel = selObj.ToString();
                if (!ssel.StartsWith("全部游戏"))
                {
                    int si = ssel.LastIndexOf("  (");
                    prevSel = si > 0 ? ssel.Substring(0, si) : ssel;
                }
            }
            gl.Sort(delegate(string a, string b)
            {
                // v5.32 修正：仅"已安装"（有 Steam/Epic/PC 安装标记）的游戏，新增/更新标记才置顶；
                // 未安装的游戏打标记后仍按原有规则排序（平台标记→更新徽章→名称），不置顶
                bool pa0 = GetPlatform(a) != null;
                bool pb0 = GetPlatform(b) != null;
                bool ma = GetRecentMark(a) != null && pa0;
                bool mb = GetRecentMark(b) != null && pb0;
                if (ma != mb) return ma ? -1 : 1;
                bool pa = pa0;
                bool pb = pb0;
                if (pa != pb) return pa ? -1 : 1;
                FlingInfo fa = GetFlingInfo(a);
                FlingInfo fb = GetFlingInfo(b);
                bool ua = fa != null && fa.HasUpdate && !fa.Seen;
                bool ub = fb != null && fb.HasUpdate && !fb.Seen;
                if (ua != ub) return ua ? -1 : 1;
                return string.Compare(a, b, StringComparison.OrdinalIgnoreCase);
            });

            lstGames.BeginUpdate();
            lstGames.Items.Clear();
            lstGames.Items.Add("全部游戏  (" + current.Count + ")");
            int selIdx = 0;
            for (int i = 0; i < gl.Count; i++)
            {
                lstGames.Items.Add(gl[i] + "  (" + counts[gl[i]] + ")");
                if (prevSel != null && gl[i] == prevSel) selIdx = i + 1;
            }
            lstGames.SelectedIndex = selIdx;
            lstGames.EndUpdate();
            lblGameCount.Text = "游戏列表 (" + gl.Count + ")";

            lblStatus.Text = rootPath + "    |    共 " + gl.Count + " 款游戏 / " + all.Count + " 个修改器文件，当前显示 " + current.Count + " 项";
        }

        private void ShowFiles()
        {
            // 文件列表恢复"运行/以管理员运行"显示及原按钮位置
            btnRun.Visible = true;
            chkAdmin.Visible = true;
            btnOpenDir.Location = new Point(102, 7);
            // 排序控件紧跟"打开修改器文件夹"右侧
            lblSort.Location = new Point(258, 12);
            cmbSort.Location = new Point(294, 8);
            string game = null;
            object sel = lstGames.SelectedItem;
            if (sel != null)
            {
                string s = sel.ToString();
                if (!s.StartsWith("全部游戏"))
                {
                    int idx = s.LastIndexOf("  (");
                    game = idx > 0 ? s.Substring(0, idx) : s;
                }
            }
            if (game == null) { ShowTiles(); return; }
            panelTiles.Visible = false;
            lvFiles.Visible = true;
            imageList.Images.Clear();
            imgIndex.Clear();
            // v5.32：同一游戏有多个修改器时，修改时间最新的一个标记为"最新版"，画"新"徽章
            latestTrainerPaths.Clear();
            {
                Dictionary<string, int> gc = new Dictionary<string, int>();
                Dictionary<string, DateTime> lm = new Dictionary<string, DateTime>();
                foreach (Entry en in all)
                {
                    int c;
                    gc.TryGetValue(en.Game, out c);
                    gc[en.Game] = c + 1;
                    DateTime prev;
                    if (!lm.TryGetValue(en.Game, out prev) || en.Modified > prev) lm[en.Game] = en.Modified;
                }
                foreach (Entry en in all)
                    if (gc[en.Game] >= 2 && en.Modified == lm[en.Game]) latestTrainerPaths.Add(en.Path);
            }
            lvFiles.BeginUpdate();
            lvFiles.Items.Clear();
            foreach (Entry en in current)
            {
                if (game != null && en.Game != game) continue;
                int imgIdx;
                if (!imgIndex.TryGetValue(en.Game, out imgIdx))
                {
                    imgIdx = imageList.Images.Count;
                    imgIndex[en.Game] = imgIdx;
                    imageList.Images.Add(ThumbBitmap(en.Game, 24));
                }
                ListViewItem it = new ListViewItem(en.Name, imgIdx);
                it.SubItems.Add(en.Modified.ToString("yyyy-MM-dd HH:mm"));
                it.SubItems.Add(FormatSize(en.Size));
                it.SubItems.Add(en.Game);
                it.Tag = en;
                lvFiles.Items.Add(it);
            }
            lvFiles.EndUpdate();
            // 最后一列填满到右边缘，避免表头行右侧露出系统白色空隙
            int avail = lvFiles.ClientSize.Width - 380 - 140 - 90;
            if (avail > 120) lvFiles.Columns[3].Width = avail;
        }

        // 全部游戏图标视图：只显示有修改器的游戏封面，不罗列修改器文件；点图标回到该游戏文件列表
        private void ShowTiles()
        {
            // 图块视图没有选中修改器，"运行/以管理员运行"无效，隐藏并把文件夹按钮左移补位
            btnRun.Visible = false;
            chkAdmin.Visible = false;
            btnOpenDir.Location = new Point(10, 7);
            // 图块视图：排序控件同样紧跟文件夹按钮右侧
            lblSort.Location = new Point(166, 12);
            cmbSort.Location = new Point(202, 8);
            lvFiles.Visible = false;
            panelTiles.Visible = true;
            panelTiles.SuspendLayout();
            panelTiles.Controls.Clear();
            for (int i = 1; i < lstGames.Items.Count; i++)
            {
                string s = lstGames.Items[i].ToString();
                int idx = s.LastIndexOf("  (");
                string game = idx > 0 ? s.Substring(0, idx) : s;
                string cntTxt = idx > 0 ? s.Substring(idx + 3) : "";
                string plat = GetPlatform(game);
                bool installed = plat != null;
                cntTxt = cntTxt.TrimStart('(').TrimEnd(')');
                if (installed) cntTxt += " · " + plat;

                Color nameCol = installed ? ColText : Color.FromArgb(150, 150, 150);
                Panel tile = new Panel { Width = 132, Height = 170, BackColor = ColPanel, Tag = i, Cursor = Cursors.Hand, Margin = new Padding(6) };
                TileBox pb = new TileBox { Image = GetCover(game), Width = 96, Height = 96, Location = new Point(18, 8), SizeMode = PictureBoxSizeMode.Zoom, Gray = !installed };
                string cn = MainForm.ChineseName(game);
                Label lbl = new Label { Text = cn != null ? cn : game, Size = new Size(124, 20), Location = new Point(4, 106), ForeColor = nameCol, TextAlign = ContentAlignment.TopCenter, Font = new Font("Microsoft YaHei UI", 9.75F, FontStyle.Bold) };
                Label lblEn = new Label { Text = cn != null ? game : "", Size = new Size(124, 16), Location = new Point(4, 127), ForeColor = nameCol, TextAlign = ContentAlignment.TopCenter };
                Label lbl2 = new Label { Text = cntTxt, Size = new Size(124, 18), Location = new Point(4, 146), ForeColor = ColSubText, TextAlign = ContentAlignment.MiddleCenter };
                tile.Controls.Add(pb);
                tile.Controls.Add(lbl);
                tile.Controls.Add(lblEn);
                tile.Controls.Add(lbl2);

                int selI = i;
                EventHandler pick = delegate { lstGames.SelectedIndex = selI; };
                tile.Click += pick;
                pb.Click += pick;
                lbl.Click += pick;
                lblEn.Click += pick;
                lbl2.Click += pick;

                // 更新徽章：与左侧列表同步（FLiNG 有新版本时封面右上角显示红标）
                FlingInfo fi = GetFlingInfo(game);
                if (fi != null && fi.HasUpdate && fi.Modified != DateTime.MinValue)
                {
                    Font bf = new Font("Microsoft YaHei UI", 7.5F, FontStyle.Bold);
                    string bt = "有新版本";
                    Size bs = TextRenderer.MeasureText(bt, bf);
                    Label badge = new Label
                    {
                        Text = bt,
                        Size = new Size(bs.Width + 10, 17),
                        Location = new Point(114 - bs.Width - 10, 12),
                        BackColor = installed ? Color.FromArgb(220, 38, 38) : Color.FromArgb(130, 130, 130),
                        ForeColor = Color.White,
                        Font = bf,
                        TextAlign = ContentAlignment.MiddleCenter
                    };
                    tileTip.SetToolTip(badge, "FLiNG 有新版本 " + fi.Modified.ToString("yyyy-MM-dd"));
                    tileTip.SetToolTip(tile, "FLiNG 有新版本 " + fi.Modified.ToString("yyyy-MM-dd"));
                    tile.Controls.Add(badge);
                    badge.BringToFront();
                    badge.Click += pick;
                }
                panelTiles.Controls.Add(tile);
            }
            panelTiles.ResumeLayout();
        }

        // 图标视图封面：未安装的游戏置灰显示
        private class TileBox : PictureBox
        {
            public bool Gray = false;
            protected override void OnPaint(PaintEventArgs e)
            {
                if (!Gray || Image == null) { base.OnPaint(e); return; }
                float v = 0.35f;
                ColorMatrix cm = new ColorMatrix(new float[][] {
                    new float[] { v,    0,    0,    0, 0    },
                    new float[] { 0,    v,    0,    0, 0    },
                    new float[] { 0,    0,    v,    0, 0    },
                    new float[] { 0,    0,    0, 0.55f, 0   },
                    new float[] { 0.15f, 0.15f, 0.15f, 0, 1 }
                });
                try
                {
                    // 按 Zoom 适配绘制，避免拉伸变形
                    double z = Math.Min((double)Width / Image.Width, (double)Height / Image.Height);
                    int dw = (int)(Image.Width * z), dh = (int)(Image.Height * z);
                    Rectangle dst = new Rectangle((Width - dw) / 2, (Height - dh) / 2, dw, dh);
                    using (ImageAttributes at = new ImageAttributes())
                    {
                        at.SetColorMatrix(cm);
                        e.Graphics.DrawImage(Image, dst, 0, 0, Image.Width, Image.Height, GraphicsUnit.Pixel, at);
                    }
                }
                catch { base.OnPaint(e); }
            }
        }

        // ---------- 运行 ----------
        private Entry SelectedEntry()
        {
            if (lvFiles.SelectedItems.Count == 0) return null;
            return (Entry)((ListViewItem)lvFiles.SelectedItems[0]).Tag;
        }

        // 运行目标：选中了某个修改器就用选中的；没选中就自动取当前游戏里修改时间最新的一个
        private Entry RunEntry()
        {
            Entry en = SelectedEntry();
            if (en != null) return en;
            string game = lstGames.SelectedGameName();
            if (game == null) return null;
            Entry best = null;
            foreach (Entry e2 in current)
                if (e2.Game == game && (best == null || e2.Modified > best.Modified)) best = e2;
            return best;
        }

        private void RunSelected()
        {
            Entry en = RunEntry();
            if (en == null) return;
            try
            {
                ProcessStartInfo psi = new ProcessStartInfo(en.Path);
                psi.WorkingDirectory = Path.GetDirectoryName(en.Path);
                psi.UseShellExecute = true;
                if (chkAdmin.Checked) psi.Verb = "runas";
                Process.Start(psi);
            }
            catch (Exception ex)
            {
                DarkMsg.Show(this, "无法运行:\r\n" + ex.Message, "修改器管理器", MessageBoxButtons.OK, MessageBoxIcon.Warning);
            }
        }

        private void OpenFolder()
        {
            Entry en = SelectedEntry();
            if (en == null) return;
            try
            {
                Process.Start("explorer.exe", "/select,\"" + en.Path + "\"");
            }
            catch { }
        }

        // ---------- 游戏列表（自绘，带缩略图） ----------
        private class GameListBox : ListBox
        {
            private MainForm owner;
            private int hoverIndex = -1;

            public GameListBox(MainForm owner)
            {
                this.owner = owner;
                DrawMode = DrawMode.OwnerDrawFixed;
                IntegralHeight = false;
                ItemHeight = 58;
                BorderStyle = BorderStyle.None;
                BackColor = ColPanel;
                ForeColor = ColText;
            }

            public string SelectedGameName()
            {
                if (SelectedIndex < 0) return null;
                string s = Items[SelectedIndex].ToString();
                if (s.StartsWith("全部游戏")) return null;
                int idx = s.LastIndexOf("  (");
                return idx > 0 ? s.Substring(0, idx) : s;
            }

            protected override void OnMouseMove(MouseEventArgs e)
            {
                base.OnMouseMove(e);
                int idx = -1;
                if (e.X >= 0 && e.X < Width && e.Y >= 0 && e.Y < Height)
                    idx = e.Y / ItemHeight;
                if (idx != hoverIndex)
                {
                    int old = hoverIndex;
                    hoverIndex = idx;
                    if (old >= 0 && old < Items.Count) Invalidate(new Rectangle(0, old * ItemHeight, Width, ItemHeight));
                    if (idx >= 0 && idx < Items.Count) Invalidate(new Rectangle(0, idx * ItemHeight, Width, ItemHeight));
                }
            }

            protected override void OnMouseLeave(EventArgs e)
            {
                base.OnMouseLeave(e);
                if (hoverIndex >= 0)
                {
                    int old = hoverIndex;
                    hoverIndex = -1;
                    if (old < Items.Count) Invalidate(new Rectangle(0, old * ItemHeight, Width, ItemHeight));
                }
            }

            protected override void OnDrawItem(DrawItemEventArgs e)
            {
                if (e.Index < 0 || e.Index >= Items.Count) return;
                Rectangle r = e.Bounds;
                bool selected = (e.State & DrawItemState.Selected) != 0;
                bool hover = (e.Index == hoverIndex) && !selected;

                if (selected)
                {
                    Rectangle gr = new Rectangle(r.X, r.Y, r.Width, r.Height);
                    using (LinearGradientBrush lg = new LinearGradientBrush(gr, ColCardSel1, ColCardSel2, 0f))
                        e.Graphics.FillRectangle(lg, gr);
                    using (SolidBrush ab = new SolidBrush(ColAccent))
                        e.Graphics.FillRectangle(ab, r.X, r.Y, 3, r.Height);
                }
                else
                {
                    Color bg = hover ? ColCardHover : ColCard;
                    using (SolidBrush b = new SolidBrush(bg))
                        e.Graphics.FillRectangle(b, r);
                }

                string text = Items[e.Index].ToString();
                string name = text;
                string sub = "";
                int idx = text.LastIndexOf("  (");
                if (idx > 0)
                {
                    name = text.Substring(0, idx);
                    sub = text.Substring(idx + 3).TrimEnd(')');
                }

                Rectangle thumb = new Rectangle(r.X + 12, r.Y + (r.Height - 42) / 2, 42, 42);

                // 两行显示：第一行中文名（粗体），第二行英文名（小字）；数量显示在右侧
                bool isAll = name.StartsWith("全部游戏");
                bool notInstalled = !isAll && owner.GetPlatform(name) == null;
                if (isAll) MainForm.DrawAllGamesIcon(e.Graphics, thumb);
                else owner.DrawCover(e.Graphics, thumb, name, notInstalled);
                string cn = isAll ? null : MainForm.ChineseName(name);
                string line1 = cn != null ? cn : name;
                string line2 = cn != null ? name : "";
                Color subColor = selected ? Color.FromArgb(210, 255, 255, 255) : (notInstalled ? Color.FromArgb(165, 165, 165) : ColSubText);

                Font nameFont = new Font("Microsoft YaHei UI", 9.75F, FontStyle.Bold);
                Font subFont = new Font("Microsoft YaHei UI", 8.25F);
                Rectangle textRect = isAll
                    ? new Rectangle(thumb.Right + 12, r.Y, r.Width - thumb.Right - 24 - 40, r.Height)
                    : new Rectangle(thumb.Right + 12, r.Y + 5, r.Width - thumb.Right - 24 - 40, 25);

                // v5.32：新增/更新徽章：第一行右侧胶囊（计数左边），游戏名过长时截断让位
                string markText = null; Color markCol = Color.Empty; int mw = 0;
                string markVal = isAll ? null : owner.GetRecentMark(name);
                if (markVal != null)
                {
                    string[] mp = markVal.Split('\t');
                    bool isUpd = mp.Length > 0 && mp[0] == "upd";
                    string dpart = mp.Length > 1 && mp[1].Length >= 10 ? mp[1].Substring(5) : "";
                    markText = (isUpd ? "更新 " : "新增 ") + dpart;
                    markCol = isUpd ? Color.FromArgb(0xE8, 0xA3, 0x3D) : Color.FromArgb(0x2F, 0x9E, 0x44);
                    Font mf = new Font("Microsoft YaHei UI", 8.25F, FontStyle.Bold);
                    mw = TextRenderer.MeasureText(e.Graphics, markText, mf).Width + 14;
                    mf.Dispose();
                    int msw = sub.Length > 0 ? TextRenderer.MeasureText(e.Graphics, sub, subFont).Width : 0;
                    int avail1 = (r.Right - 10 - msw - 8 - mw - 10) - textRect.X;
                    if (TextRenderer.MeasureText(e.Graphics, line1, nameFont).Width > avail1)
                    {
                        string t = line1;
                        while (t.Length > 1 && TextRenderer.MeasureText(e.Graphics, t + "...", nameFont).Width > avail1)
                            t = t.Substring(0, t.Length - 1);
                        line1 = t + "...";
                    }
                }

                TextRenderer.DrawText(e.Graphics, line1, nameFont, textRect, selected ? ColSelText : (notInstalled ? Color.FromArgb(150, 150, 150) : ColText),
                    TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix | TextFormatFlags.VerticalCenter);
                if (markText != null)
                {
                    Font mf2 = new Font("Microsoft YaHei UI", 8.25F, FontStyle.Bold);
                    int msw2 = sub.Length > 0 ? TextRenderer.MeasureText(e.Graphics, sub, subFont).Width : 0;
                    Rectangle mRect = new Rectangle(r.Right - 10 - msw2 - 8 - mw, r.Y + 9, mw, 17);
                    GraphicsState gs2 = e.Graphics.Save();
                    e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
                    using (GraphicsPath gp = RoundedRect(mRect, 8))
                    using (SolidBrush mb = new SolidBrush(markCol))
                        e.Graphics.FillPath(mb, gp);
                    e.Graphics.Restore(gs2);
                    TextRenderer.DrawText(e.Graphics, markText, mf2, mRect, Color.White,
                        TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                    mf2.Dispose();
                }
                Rectangle subRect = new Rectangle(textRect.X, r.Y + 32, textRect.Width + 40, 19);

                // 红点徽章：先预留徽章宽度，英文名过长时截断，保证徽章完整显示
                FlingInfo fi = owner.GetFlingInfo(name);
                string badge = null;
                int bw = 0;
                if (fi != null && fi.HasUpdate && fi.Modified != DateTime.MinValue)
                {
                    Font bf = new Font("Microsoft YaHei UI", 8.25F, FontStyle.Bold);
                    badge = "FLiNG 有新版本 " + fi.Modified.ToString("yyyy-MM-dd");
                    bw = TextRenderer.MeasureText(e.Graphics, badge, bf).Width + 16;
                    bf.Dispose();
                }
                if (badge != null)
                {
                    int avail = (r.Right - 10 - bw - 8) - subRect.X;
                    if (avail < 30) { badge = null; bw = 0; }
                    else if (line2.Length > 0 && TextRenderer.MeasureText(e.Graphics, line2, subFont).Width > avail)
                    {
                        string t = line2;
                        while (t.Length > 1 && TextRenderer.MeasureText(e.Graphics, t + "...", subFont).Width > avail)
                            t = t.Substring(0, t.Length - 1);
                        line2 = t + "...";
                    }
                }

                // 平台标记（Steam / Epic / PC）：画在第二行右侧；已有更新徽章时不重复画
                string plat = isAll ? null : owner.GetPlatform(name);
                Font tagFont = null;
                int tw = 0;
                if (plat != null && badge == null)
                {
                    tagFont = new Font("Microsoft YaHei UI", 8.25F, FontStyle.Bold);
                    tw = TextRenderer.MeasureText(e.Graphics, plat, tagFont).Width + 14;
                    if (line2.Length > 0)
                    {
                        int avail2 = (r.Right - 10 - tw - 8) - subRect.X;
                        if (TextRenderer.MeasureText(e.Graphics, line2, subFont).Width > avail2)
                        {
                            string t = line2;
                            while (t.Length > 1 && TextRenderer.MeasureText(e.Graphics, t + "...", subFont).Width > avail2)
                                t = t.Substring(0, t.Length - 1);
                            line2 = t + "...";
                        }
                    }
                }

                if (line2.Length > 0)
                {
                    TextRenderer.DrawText(e.Graphics, line2, subFont, subRect, subColor,
                        TextFormatFlags.NoPrefix | TextFormatFlags.VerticalCenter);
                }
                if (sub.Length > 0)
                {
                    int sw = TextRenderer.MeasureText(e.Graphics, sub, subFont).Width;
                    Rectangle cntRect = isAll
                        ? new Rectangle(r.Right - 10 - sw, r.Y, sw + 2, r.Height)
                        : new Rectangle(r.Right - 10 - sw, r.Y + 5, sw + 2, 25);
                    TextRenderer.DrawText(e.Graphics, sub, subFont, cntRect, subColor,
                        TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                }
                if (badge != null)
                {
                    Font badgeFont = new Font("Microsoft YaHei UI", 8.25F, FontStyle.Bold);
                    Rectangle bRect = new Rectangle(r.Right - 10 - bw, subRect.Y + 1, bw, 18);
                    GraphicsState gs = e.Graphics.Save();
                    e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
                    using (GraphicsPath gp = RoundedRect(bRect, 9))
                    using (SolidBrush bb = new SolidBrush(fi.Seen ? Color.FromArgb(0x6C, 0x75, 0x7D) : ColBadge))
                        e.Graphics.FillPath(bb, gp);
                    e.Graphics.Restore(gs);
                    TextRenderer.DrawText(e.Graphics, badge, badgeFont, bRect, Color.White,
                        TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                    badgeFont.Dispose();
                }
                else if (tagFont != null)
                {
                    Color tagBg, tagFg;
                    if (plat == "Steam") { tagBg = Color.FromArgb(0x66, 0xC0, 0xF4); tagFg = Color.FromArgb(0x1B, 0x28, 0x38); }
                    else if (plat == "Epic") { tagBg = Color.FromArgb(0xF2, 0xF2, 0xF2); tagFg = Color.FromArgb(0x2A, 0x2A, 0x2A); }
                    else { tagBg = Color.FromArgb(0x4C, 0xAF, 0x50); tagFg = Color.White; }
                    Rectangle tRect = new Rectangle(r.Right - 10 - tw, subRect.Y + 1, tw, 18);
                    GraphicsState gs = e.Graphics.Save();
                    e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
                    using (GraphicsPath gp = RoundedRect(tRect, 9))
                    using (SolidBrush tb = new SolidBrush(tagBg))
                        e.Graphics.FillPath(tb, gp);
                    e.Graphics.Restore(gs);
                    TextRenderer.DrawText(e.Graphics, plat, tagFont, tRect, tagFg,
                        TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                    tagFont.Dispose();
                }
                subFont.Dispose();
                nameFont.Dispose();
            }
        }
    }

    // ---------- 深色窗口辅助：让所有弹出窗口与主窗口外观统一 ----------
    internal static class DarkWin
    {
        [DllImport("user32.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int val, int size);

        // 让系统标题栏跟随深色/浅色主题（Win10 2004+ 生效，旧系统忽略不报错）
        internal static void ApplyTitleBar(Form f)
        {
            try
            {
                if (f == null || f.IsDisposed || !f.IsHandleCreated) return;
                int v = MainForm.IsDark ? 1 : 0;
                DwmSetWindowAttribute(f.Handle, 20, ref v, 4);
                DwmSetWindowAttribute(f.Handle, 19, ref v, 4);
            }
            catch { }
        }

        [DllImport("user32.dll")]
        private static extern bool ReleaseCapture();
        [DllImport("user32.dll")]
        private static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr w, IntPtr l);

        // v5.31：FixedDialog 弹出框 DWM 深色属性不生效（标题栏发白），
        // 改为无边框 + 自绘深色标题栏，任何系统下外观都统一
        internal static void AddTitleBar(Form f, string title, Action onClose)
        {
            try
            {
                Panel p = new Panel();
                p.Dock = DockStyle.Top;
                p.Height = 32;
                p.BackColor = Color.FromArgb(0x17, 0x17, 0x1C);
                Label t = new Label();
                t.Text = title ?? "";
                t.AutoSize = true;
                t.Location = new Point(10, 7);
                t.ForeColor = MainForm.ColText;
                t.Font = new Font("Microsoft YaHei UI", 9.5F);
                Button x = new Button();
                x.Text = "✕";
                x.Size = new Size(30, 24);
                x.Location = new Point(f.ClientSize.Width - 36, 4);
                x.Anchor = AnchorStyles.Top | AnchorStyles.Right;
                x.FlatStyle = FlatStyle.Flat;
                x.FlatAppearance.BorderSize = 0;
                x.BackColor = Color.FromArgb(0x17, 0x17, 0x1C);
                x.ForeColor = MainForm.ColText;
                x.Font = new Font("Microsoft YaHei UI", 8F);
                x.Click += delegate { if (onClose != null) onClose(); };
                p.Controls.Add(t);
                p.Controls.Add(x);
                MouseEventHandler drag = delegate { try { ReleaseCapture(); SendMessage(f.Handle, 0xA1, new IntPtr(2), IntPtr.Zero); } catch { } };
                p.MouseDown += drag;
                t.MouseDown += drag;
                f.Controls.Add(p);
                p.SizeChanged += delegate { try { x.Location = new Point(Math.Max(0, p.ClientSize.Width - 36), 4); } catch { } };
            }
            catch { }
        }
    }

    // 深色进度条：替代系统浅灰色 ProgressBar，与深色主题统一（圆头、主题色填充）
    public class DarkProgressBar : Control
    {
        private int maximum = 100;
        private int cur;
        public DarkProgressBar()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw, true);
            BackColor = MainForm.ColBg;
            Height = 12;
        }
        public int Maximum
        {
            get { return maximum; }
            set { maximum = Math.Max(1, value); Invalidate(); }
        }
        public int Value
        {
            get { return cur; }
            set { cur = Math.Max(0, Math.Min(value, maximum)); Invalidate(); }
        }
        protected override void OnPaint(PaintEventArgs e)
        {
            Rectangle r = ClientRectangle;
            if (r.Width <= 2 || r.Height <= 2) return;
            using (GraphicsPath gp = MainForm.RoundedRect(r, r.Height / 2))
            using (SolidBrush b = new SolidBrush(DarkVScroll.ColTrough))
                e.Graphics.FillPath(b, gp);
            int w = (int)((long)r.Width * cur / maximum);
            if (w > 0)
            {
                Rectangle fr = new Rectangle(0, 0, Math.Max(r.Height, w), r.Height);
                using (GraphicsPath gp = MainForm.RoundedRect(fr, fr.Height / 2))
                using (SolidBrush b = new SolidBrush(MainForm.ColAccent))
                    e.Graphics.FillPath(b, gp);
            }
        }
    }

    // 深色消息框：替代系统 MessageBox（签名兼容），标题栏/背景/按钮与主窗口统一
    internal static class DarkMsg
    {
        internal static DialogResult Show(IWin32Window owner, string text, string caption,
            MessageBoxButtons buttons, MessageBoxIcon icon)
        {
            using (DarkMsgForm f = new DarkMsgForm(text, caption, buttons, icon))
                return owner == null ? f.ShowDialog() : f.ShowDialog(owner);
        }
    }

    public class DarkMsgForm : Form
    {
        public DarkMsgForm(string text, string caption, MessageBoxButtons buttons, MessageBoxIcon icon)
        {
            Text = caption ?? "";
            FormBorderStyle = FormBorderStyle.None;
            MaximizeBox = false;
            MinimizeBox = false;
            ShowInTaskbar = false;
            StartPosition = FormStartPosition.CenterParent;
            BackColor = MainForm.ColBg;
            AutoScaleMode = AutoScaleMode.None;
            Font = new Font("Microsoft YaHei UI", 9.75F);

            Panel body = new Panel { Dock = DockStyle.Fill, BackColor = MainForm.ColBg };
            Label lbl = new Label();
            lbl.Text = text ?? "";
            lbl.AutoSize = true;
            lbl.MaximumSize = new Size(420, 0);
            lbl.ForeColor = MainForm.ColText;
            lbl.Location = new Point(64, 20);
            body.Controls.Add(lbl);

            body.Paint += delegate(object s, PaintEventArgs e) { DrawIcon(e.Graphics, icon); };

            List<Button> btns = new List<Button>();
            if (buttons == MessageBoxButtons.YesNo)
            {
                Button yes = MakeMsgBtn("是", true);
                yes.DialogResult = DialogResult.Yes;
                Button no = MakeMsgBtn("否", false);
                no.DialogResult = DialogResult.No;
                btns.Add(yes);
                btns.Add(no);
                AcceptButton = yes;
                CancelButton = no;
            }
            else
            {
                Button ok = MakeMsgBtn("确定", true);
                ok.DialogResult = DialogResult.OK;
                btns.Add(ok);
                AcceptButton = ok;
                CancelButton = ok;
            }
            foreach (Button b in btns) body.Controls.Add(b);

            // 修复：系统 MeasureText/GetPreferredSize 对含长文件名的文本折行高度不可靠（偏小），
            // 按钮会落进标签实际占区被长文本盖住；改为手动折行精确测量。
            // 注意：标签入表窗前 lbl.Font 是系统默认字体，必须显式用主题字体测量
            lbl.Font = Font;
            Size ts = MeasureWrapped(lbl.Text, lbl.Font, 420);
            int th = ts.Height;
            int twv = ts.Width;
            lbl.AutoSize = false;
            lbl.Size = new Size(420, th + 4);
            int bw = 84, bh = 30, gap = 12;
            int btnW = btns.Count * bw + (btns.Count - 1) * gap;
            int w = Math.Max(64 + twv + 24, btnW + 40);
            int h = 20 + th + 20 + bh + 16;
            int cw = Math.Max(w, 300);
            ClientSize = new Size(cw, h + 32);
            int bx = cw - 20 - btnW;
            int by = 20 + th + 20;
            for (int i = 0; i < btns.Count; i++) btns[i].SetBounds(bx + i * (bw + gap), by, bw, bh);
            Controls.Add(body);
            // 双保险：按钮置于标签之上，任何情况下都不被文本遮挡
            foreach (Button b in btns) body.Controls.SetChildIndex(b, 0);
            DarkWin.AddTitleBar(this, caption, delegate
            {
                DialogResult = (buttons == MessageBoxButtons.YesNo) ? DialogResult.No : DialogResult.OK;
                Close();
            });
        }

        // 手动折行测量：含长文件名的文本，系统 MeasureText/GetPreferredSize 的折行高度
        // 不可靠（偏小），会导致按钮被文本遮挡。这里按词/字贪心折行精确计算占区
        private static Size MeasureWrapped(string text, Font font, int width)
        {
            int lh = Math.Max(font.Height - 2, TextRenderer.MeasureText("国", font).Height);
            int lines = 0, maxw = 0;
            string[] segs = (text ?? string.Empty).Replace("\r\n", "\n").Replace("\r", "\n").Split('\n');
            foreach (string seg in segs)
            {
                if (seg.Length == 0) { lines++; continue; }
                // 拆 token：连续非 CJK 字符（英文单词/符号）一个 token，CJK 逐字一个 token，空格作断点
                List<string> toks = new List<string>();
                int i = 0;
                while (i < seg.Length)
                {
                    char c = seg[i];
                    if (c == ' ' || c == '\t') { i++; continue; }
                    if (c < 0x2E80)
                    {
                        int j = i;
                        while (j < seg.Length && seg[j] != ' ' && seg[j] != '\t' && seg[j] < 0x2E80) j++;
                        toks.Add(seg.Substring(i, j - i));
                        i = j;
                    }
                    else { toks.Add(c.ToString()); i++; }
                }
                string cur = string.Empty;
                foreach (string t in toks)
                {
                    string test = cur.Length == 0 ? t : cur + " " + t;
                    if (cur.Length > 0 && TextRenderer.MeasureText(test, font).Width > width)
                    {
                        maxw = Math.Max(maxw, TextRenderer.MeasureText(cur, font).Width);
                        lines++;
                        cur = t;
                    }
                    else cur = test;
                }
                maxw = Math.Max(maxw, TextRenderer.MeasureText(cur, font).Width);
                lines++;
            }
            return new Size(Math.Min(maxw, width), lines * lh + 2);
        }

        private static Button MakeMsgBtn(string txt, bool primary)
        {
            Button b = new Button();
            b.Text = txt;
            b.FlatStyle = FlatStyle.Flat;
            b.Size = new Size(84, 30);
            b.Font = new Font("Microsoft YaHei UI", 9F);
            b.FlatAppearance.BorderSize = 1;
            if (primary)
            {
                b.BackColor = MainForm.ColAccent;
                b.ForeColor = Color.White;
                b.FlatAppearance.BorderColor = MainForm.ColAccent;
                b.FlatAppearance.MouseOverBackColor = Color.FromArgb(0x2B, 0x9B, 0xFF);
                b.FlatAppearance.MouseDownBackColor = MainForm.ColCardSel2;
            }
            else
            {
                b.BackColor = MainForm.ColBtnBg;
                b.ForeColor = MainForm.ColText;
                b.FlatAppearance.BorderColor = MainForm.ColBtnBorder;
                b.FlatAppearance.MouseOverBackColor = MainForm.ColBtnHover;
                b.FlatAppearance.MouseDownBackColor = MainForm.ColBtnDown;
            }
            return b;
        }

        private void DrawIcon(Graphics g, MessageBoxIcon icon)
        {
            try
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                Rectangle r = new Rectangle(20, 22, 32, 32);
                if (icon == MessageBoxIcon.Warning || icon == MessageBoxIcon.Exclamation || icon == MessageBoxIcon.Error)
                {
                    Point[] tri = new Point[] { new Point(r.Left + 16, r.Top), new Point(r.Right, r.Bottom), new Point(r.Left, r.Bottom) };
                    using (SolidBrush b = new SolidBrush(Color.FromArgb(0xE8, 0xA3, 0x3D)))
                        g.FillPolygon(b, tri);
                    using (Font f = new Font("Microsoft YaHei UI", 11F, FontStyle.Bold))
                        TextRenderer.DrawText(g, "!", f, r, Color.FromArgb(0x1E, 0x1E, 0x23),
                            TextFormatFlags.Bottom | TextFormatFlags.HorizontalCenter);
                }
                else
                {
                    using (SolidBrush b = new SolidBrush(MainForm.ColAccent))
                        g.FillEllipse(b, r);
                    using (Font f = new Font("Georgia", 13F, FontStyle.Bold | FontStyle.Italic))
                        TextRenderer.DrawText(g, "i", f, r, Color.White,
                            TextFormatFlags.VerticalCenter | TextFormatFlags.HorizontalCenter);
                }
            }
            catch { }
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            DarkWin.ApplyTitleBar(this);
            // v5.31：个别弹出框创建时 DWM 深色属性不生效，显示时再补一次
            Shown += delegate { DarkWin.ApplyTitleBar(this); };
        }
    }

    // ---------- 获取封面进度窗口 ----------
    public class ProgressForm : Form
    {
        private Label lblItem;
        private DarkProgressBar bar;
        private Button btnCancel;
        private int total;
        private string okLabel;
        private System.Windows.Forms.Timer poll;
        public volatile bool Canceled;
        // v5.32：监视下载输出文件，实时显示已下载大小，避免进度条长时间不动被误认为卡死
        public string WatchFile;

        public ProgressForm(int total, string title, string okLabel)
        {
            this.total = total;
            this.okLabel = okLabel;
            Text = "获取游戏封面";
            FormBorderStyle = FormBorderStyle.None;
            MaximizeBox = false;
            MinimizeBox = false;
            ShowInTaskbar = false;
            StartPosition = FormStartPosition.CenterParent;
            ClientSize = new Size(420, 140);
            BackColor = MainForm.ColBg;
            AutoScaleMode = AutoScaleMode.None;

            Panel body = new Panel { Dock = DockStyle.Fill, BackColor = MainForm.ColBg };
            lblItem = new Label { Text = "", Location = new Point(16, 22), AutoSize = false, Size = new Size(388, 22), ForeColor = MainForm.ColSubText };
            bar = new DarkProgressBar { Location = new Point(16, 48), Size = new Size(388, 12), Maximum = Math.Max(1, total) };
            btnCancel = new Button { Text = "取消", Location = new Point(330, 76), Size = new Size(74, 26), FlatStyle = FlatStyle.Flat, BackColor = MainForm.ColBtnBg, ForeColor = MainForm.ColText };
            btnCancel.FlatAppearance.BorderColor = MainForm.ColBtnBorder;
            btnCancel.FlatAppearance.MouseOverBackColor = MainForm.ColBtnHover;
            btnCancel.FlatAppearance.MouseDownBackColor = MainForm.ColBtnDown;
            btnCancel.Click += delegate { Canceled = true; };

            body.Controls.Add(lblItem);
            body.Controls.Add(bar);
            body.Controls.Add(btnCancel);
            Controls.Add(body);
            DarkWin.AddTitleBar(this, title, delegate { Canceled = true; Close(); });
            poll = new System.Windows.Forms.Timer();
            poll.Interval = 500;
            poll.Tick += delegate
            {
                try
                {
                    if (WatchFile != null)
                    {
                        if (File.Exists(WatchFile))
                        {
                            long len = new FileInfo(WatchFile).Length;
                            lblItem.Text = len > 1048576
                                ? string.Format("下载中… 已接收 {0:0.0} MB", len / 1048576.0)
                                : string.Format("下载中… 已接收 {0} KB", len / 1024);
                        }
                        else lblItem.Text = "下载中… 正在连接服务器";
                    }
                }
                catch { }
            };
            poll.Start();
            FormClosed += delegate { try { poll.Stop(); } catch { } };
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            DarkWin.ApplyTitleBar(this);
            // v5.31：个别弹出框创建时 DWM 深色属性不生效，显示时再补一次
            Shown += delegate { DarkWin.ApplyTitleBar(this); };
        }

        public void Report(int done, string game, int ok)
        {
            try
            {
                BeginInvoke((MethodInvoker)delegate
                {
                    if (IsDisposed) return;
                    bar.Value = Math.Min(done, bar.Maximum);
                    string g = game;
                    if (g.Length > 24) g = g.Substring(0, 24) + "...";
                    lblItem.Text = string.Format("{0} / {1}（{2} {3}）  {4}", done, total, okLabel, ok, g);
                });
            }
            catch { }
        }

        public void Finish()
        {
            try
            {
                BeginInvoke((MethodInvoker)delegate
                {
                    if (!IsDisposed) Close();
                });
            }
            catch { }
        }
    }

    // ---------- 菜单配色（随主题） ----------
    public class DarkMenuColorTable : ProfessionalColorTable
    {
        public override Color MenuItemSelected { get { return MainForm.ColHoverBg; } }
        public override Color MenuItemSelectedGradientBegin { get { return MainForm.ColHoverBg; } }
        public override Color MenuItemSelectedGradientEnd { get { return MainForm.ColHoverBg; } }
        public override Color MenuItemBorder { get { return MainForm.ColBorder; } }
        public override Color MenuItemPressedGradientBegin { get { return MainForm.ColHoverBg; } }
        public override Color MenuItemPressedGradientEnd { get { return MainForm.ColHoverBg; } }
        public override Color MenuBorder { get { return MainForm.ColBorder; } }
        public override Color ToolStripDropDownBackground { get { return MainForm.ColInputBg; } }
        public override Color ToolStripGradientBegin { get { return MainForm.ColInputBg; } }
        public override Color ToolStripGradientMiddle { get { return MainForm.ColInputBg; } }
        public override Color ToolStripGradientEnd { get { return MainForm.ColInputBg; } }
        public override Color ImageMarginGradientBegin { get { return MainForm.ColInputBg; } }
        public override Color ImageMarginGradientMiddle { get { return MainForm.ColInputBg; } }
        public override Color ImageMarginGradientEnd { get { return MainForm.ColInputBg; } }
        public override Color SeparatorDark { get { return MainForm.ColBorder; } }
        public override Color SeparatorLight { get { return MainForm.ColBorder; } }
    }

    static class Program
    {
        [STAThread]
        static void Main()
        {
            // 启用 TLS 1.1/1.2/1.3（.NET Framework 默认协议太旧，Steam 等 HTTPS 接口会连不上）
            try
            {
                System.Net.ServicePointManager.SecurityProtocol =
                    SecurityProtocolType.Tls12 | SecurityProtocolType.Tls11 | SecurityProtocolType.Tls
                    | (SecurityProtocolType)12288; // Tls13（老版本运行时没有此枚举值，多一位无影响）
            }
            catch
            {
                try { System.Net.ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12; }
                catch { }
            }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new MainForm());
        }
    }
}