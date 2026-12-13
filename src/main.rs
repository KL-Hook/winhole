//! WinHole：在光标所在窗口上挖一个可透视的孔。
//!
//! 默认 F1 开关、F2 反色、F3 暂停，启用时 Esc 退出。滚轮调整半径。
//! F4 在光标屏幕位置固定开孔，再按一次穿透下一层；Shift+F4 撤销最近一次。
//! 右键单击托盘图标可切换形状、锁定跟随孔、清除固定孔或退出。
//! 托盘可切换橡皮擦模式；F1 选择窗口后按住左 Shift 移动鼠标，轨迹会自动愈合。
//! 支持启动参数 --toggle、--invert、--pause、--exit、--radius、--step。

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("WinHole 仅支持 Windows。");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    std::process::exit(win::run());
}

#[cfg(windows)]
mod tray;

#[cfg(any(windows, test))]
mod config {
    use std::{
        fs,
        io::{ErrorKind, Write},
        path::{Path, PathBuf},
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct LayoutRow {
        pub kind: i32,
        pub source: isize,
        pub marker: isize,
        pub bounds: [i32; 4],
        pub initial: [i32; 4],
        pub crop: [i32; 4],
    }

    impl LayoutRow {
        pub fn encode(self) -> String {
            let mut line = format!("{} {} {}", self.kind, self.source, self.marker);
            for n in self.bounds.into_iter().chain(self.initial).chain(self.crop) {
                line.push_str(&format!(" {n}"));
            }
            line.push('\n');
            line
        }
        pub fn decode(text: &str) -> Option<Vec<Self>> {
            let mut lines = text.lines();
            if lines.next()? != "WinHole-1" {
                return None;
            }
            let mut rows = Vec::new();
            for line in lines {
                let mut fields = line.split_ascii_whitespace();
                let kind = fields.next()?.parse().ok()?;
                let source = fields.next()?.parse().ok()?;
                let marker = fields.next()?.parse().ok()?;
                let mut next = || fields.next()?.parse::<i32>().ok();
                let mut rect = || Some([next()?, next()?, next()?, next()?]);
                let bounds = rect()?;
                let initial = rect()?;
                let crop = rect()?;
                let [x, y, w, h] = bounds;
                let valid = |[l, t, r, b]: [i32; 4]| l >= 0 && t >= 0 && r > l && b > t;
                if fields.next().is_some()
                    || !matches!(kind, 0..=7)
                    || source == 0
                    || marker < 0
                    || (marker == 0 && kind > 2)
                    || x.unsigned_abs() > 1000000
                    || y.unsigned_abs() > 1000000
                    || !(1..=32768).contains(&w)
                    || !(1..=32768).contains(&h)
                    || !valid(initial)
                    || !valid(crop)
                    || rows.len() >= 256
                {
                    return None;
                }
                rows.push(Self {
                    kind,
                    source,
                    marker,
                    bounds,
                    initial,
                    crop,
                });
            }
            (!rows.is_empty()).then_some(rows)
        }
    }

    #[test]
    fn layout_round_trip_and_invalid_data() {
        let row = LayoutRow {
            kind: 1,
            source: 123,
            marker: 45,
            bounds: [-1500, 80, 200, 200],
            initial: [0, 0, i32::MAX, i32::MAX],
            crop: [25, 30, 100, 160],
        };
        let text = format!("WinHole-1\n{}", row.encode());
        assert_eq!(LayoutRow::decode(&text), Some(vec![row]));
        for bad in [
            text.replace("200 200", "0 200"),
            text.replace("100 160", "10 160"),
            text.replace("WinHole-1", "WinHole-2"),
            format!("{text}1 2"),
        ] {
            assert!(LayoutRow::decode(&bad).is_none());
        }
    }

    pub fn refresh_ms(active: bool, idle_ms: u128) -> u32 {
        if !active {
            250
        } else if idle_ms >= 1500 {
            80
        } else {
            16
        }
    }
    pub fn retry_ms(failures: u8) -> Option<u64> {
        [250, 500, 1000].get(failures as usize).copied()
    }
    #[test]
    fn refresh_policy() {
        assert_eq!(refresh_ms(false, 0), 250);
        assert_eq!(refresh_ms(true, 1500), 80);
        assert_eq!(refresh_ms(true, 0), 16);
    }
    #[test]
    fn bounded_recovery() {
        assert_eq!(
            (0..5).map(retry_ms).collect::<Vec<_>>(),
            [Some(250), Some(500), Some(1000), None, None]
        );
    }

    pub fn stress_rounds(mut args: impl Iterator<Item = String>) -> Option<u32> {
        let n = match args.next() {
            Some(s) => s.parse().ok()?,
            None => 50,
        };
        ((1..=1000).contains(&n) && args.next().is_none()).then_some(n)
    }
    #[test]
    fn stress_limits() {
        let parse = |s: &str| stress_rounds(s.split_whitespace().map(str::to_owned));
        assert_eq!(parse(""), Some(50));
        assert_eq!(parse("1000"), Some(1000));
        for s in ["0", "1001", "-1", "x", "2 3"] {
            assert_eq!(parse(s), None);
        }
    }
    pub const MAX_RADIUS: i32 = 8192;
    const CTRL: u32 = 2;
    const SHIFT: u32 = 4;
    const MODIFIERS: [(&str, u32); 3] = [("Ctrl", CTRL), ("Alt", 1), ("Shift", SHIFT)];

    // 与 HOTKEY id - 1 对齐。
    const NAMES: [&str; 13] = [
        "toggle",
        "invert",
        "pause",
        "exit",
        "portal",
        "undo",
        "live",
        "bag",
        "game",
        "pocket",
        "gate",
        "copy-gate",
        "desktop",
    ];
    pub const LABELS: [&str; 13] = [
        "开孔开关",
        "反色",
        "暂停/恢复",
        "退出/取消",
        "固定开孔",
        "撤销固定孔",
        "活体截图",
        "窗口背包",
        "游戏小窗",
        "口袋窗口",
        "空间传送门",
        "复制传送门",
        "桌面框选",
    ];

    #[derive(Debug, PartialEq, Eq)]
    pub struct Config {
        pub keys: [(u32, u32); 13],
        pub radius: i32,
        pub step: i32,
    }

    impl Default for Config {
        fn default() -> Self {
            Self {
                keys: [
                    (0, 0x70),
                    (0, 0x71),
                    (0, 0x72),
                    (0, 0x1B),
                    (0, 0x73),
                    (SHIFT, 0x73),
                    (0, 0x74),
                    (0, 0x75),
                    (0, 0x76),
                    (0, 0x77),
                    (0, 0x78),
                    (SHIFT, 0x78),
                    (SHIFT, 0x74),
                ],
                radius: 105,
                step: 25,
            }
        }
    }

    impl Config {
        pub fn load(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
            Self::load_from(&config_path()?, args)
        }

        fn load_from(path: &Path, args: impl IntoIterator<Item = String>) -> Result<Self, String> {
            let text = match fs::read_to_string(path) {
                Ok(text) => text,
                Err(e) if e.kind() == ErrorKind::NotFound => return Self::parse(args),
                Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
            };
            Self::merge(&text, args)
        }

        pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
            Self::merge("", args)
        }

        fn merge(text: &str, args: impl IntoIterator<Item = String>) -> Result<Self, String> {
            let mut config = Self::default();
            let mut explicit = [false; 13];
            let mut set = |name: &str, value: &str| -> Result<(), String> {
                if name == "radius" || name == "step" {
                    let number = value
                        .parse::<i32>()
                        .ok()
                        .filter(|n| (1..=MAX_RADIUS).contains(n))
                        .ok_or_else(|| format!("{name} 必须是 1–{MAX_RADIUS} 的整数。"))?;
                    if name == "radius" {
                        config.radius = number;
                    } else {
                        config.step = number;
                    }
                } else {
                    let i = NAMES
                        .iter()
                        .position(|&n| n == name)
                        .ok_or_else(|| format!("未知配置项：{name}"))?;
                    config.keys[i] = hotkey(value).ok_or_else(|| {
                        format!(
                            "{name} 快捷键无效，请使用 F1–F24 或 Esc，可搭配 Ctrl、Alt、Shift。"
                        )
                    })?;
                    explicit[i] = true;
                }
                Ok(())
            };
            for (index, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
                let line = raw.split([';', '#']).next().unwrap_or_default().trim();
                if line.is_empty() || line.eq_ignore_ascii_case("[WinHole]") {
                    continue;
                }
                let n = index + 1;
                let (name, value) = line
                    .split_once('=')
                    .ok_or_else(|| format!("winhole.ini 第 {n} 行：应为 名称=值。"))?;
                set(&name.trim().to_ascii_lowercase(), value.trim())
                    .map_err(|e| format!("winhole.ini 第 {n} 行：{e}"))?;
            }
            let mut args = args.into_iter();
            while let Some(option) = args.next() {
                let name = option
                    .strip_prefix("--")
                    .ok_or_else(|| format!("不支持的启动参数：{option}"))?;
                let value = args
                    .next()
                    .ok_or_else(|| format!("{option} 缺少参数值。"))?;
                set(name, &value)?;
            }
            // 仅未配置的辅助动作让位，不调整显式绑定或前四个主键。
            for i in 4..config.keys.len() {
                if !explicit[i]
                    && config
                        .keys
                        .iter()
                        .enumerate()
                        .any(|(j, key)| j != i && *key == config.keys[i])
                {
                    config.keys[i].0 |= CTRL;
                }
            }
            for (i, &key) in config.keys.iter().enumerate() {
                if let Some(j) = config.keys[..i].iter().position(|&k| k == key) {
                    return Err(format!(
                        "{}和{}的快捷键重复：{}。",
                        LABELS[j],
                        LABELS[i],
                        key_name(key)
                    ));
                }
            }
            Ok(config)
        }
    }

    fn hotkey(value: &str) -> Option<(u32, u32)> {
        let mut parts = value.split('+').map(str::trim);
        let vk = match parts.next_back()?.to_ascii_uppercase().as_str() {
            "ESC" | "ESCAPE" => 0x1B,
            name => {
                let n = name.strip_prefix('F')?.parse::<u32>().ok()?;
                if !(1..=24).contains(&n) {
                    return None;
                }
                0x6F + n
            }
        };
        let mut mods = 0;
        for part in parts {
            let (_, bit) = MODIFIERS
                .into_iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(part))?;
            if mods & bit != 0 {
                return None;
            }
            mods |= bit;
        }
        Some((mods, vk))
    }

    pub fn key_name((mods, vk): (u32, u32)) -> String {
        let mut result = String::new();
        for (name, bit) in MODIFIERS {
            if mods & bit != 0 {
                result.push_str(name);
                result.push('+');
            }
        }
        match vk {
            0x1B => result.push_str("Esc"),
            0x70..=0x87 => result.push_str(&format!("F{}", vk - 0x6F)),
            _ => result.push('?'),
        }
        result
    }

    pub(super) fn config_path() -> Result<PathBuf, String> {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("WinHole").join("winhole.ini"))
            .ok_or_else(|| "APPDATA 未设置或不是绝对路径。".into())
    }

    fn ensure_template(path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut file = match fs::File::create_new(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists && path.is_file() => return Ok(()),
            Err(e) => return Err(e),
        };
        let defaults = Config::default();
        let mut text = format!(
            "\u{feff}; 请用 UTF-8 保存，重启 WinHole 生效。启动参数优先。\r\n\
            ; 去掉行首分号以修改默认值。快捷键：F1–F24 或 Esc，可加 Ctrl、Alt、Shift，如 Ctrl+Alt+F10。\r\n\
            ; 未指定的辅助快捷键冲突时会尝试加 Ctrl。\r\n[WinHole]\r\n\
            ; 初始半径和滚轮步长（1–{MAX_RADIUS}）\r\n;radius={}\r\n;step={}\r\n",
            defaults.radius, defaults.step
        );
        for (i, name) in NAMES.iter().enumerate() {
            text.push_str(&format!(
                ";{name}={} ; {}\r\n",
                key_name(defaults.keys[i]),
                LABELS[i]
            ));
        }
        file.write_all(text.as_bytes())
    }

    #[cfg(windows)]
    pub fn edit() -> Result<(), String> {
        use std::os::windows::ffi::OsStringExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
        }
        let path = config_path()?;
        ensure_template(&path).map_err(|e| format!("创建 {} 失败：{e}", path.display()))?;
        let mut buf = [0u16; 260];
        // 使用系统目录绝对路径，不经 shell 或 PATH 查找。
        let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return Err("无法获取系统目录。".into());
        }
        let dir = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]));
        std::process::Command::new(dir.join("notepad.exe"))
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("启动记事本失败：{e}"))
    }

    pub fn desktop_crop([l, t, r, b]: [i32; 4], [x, y, u, v]: [i32; 4]) -> Option<[i32; 4]> {
        if x.min(u) < l || x.max(u) > r || y.min(v) < t || y.max(v) > b {
            return None;
        }
        Some([x.min(u) - l, y.min(v) - t, x.max(u) - l, y.max(v) - t])
    }

    // 相邻屏共用同一个取整后的边界，避免缩放时出现一像素缝隙。
    pub fn screen_tile(
        [l, t, r, b]: [i32; 4],
        [x, y, u, v]: [i32; 4],
        [a, c, d, e]: [i32; 4],
    ) -> Option<([i32; 4], [i32; 4])> {
        let (i, j, k, m) = (l.max(x), t.max(y), r.min(u), b.min(v));
        if i >= k || j >= m || a >= d || c >= e {
            return None;
        }
        let map = |offset: i32, span: i32, length: i32| {
            ((i64::from(offset) * i64::from(length) + i64::from(span) / 2) / i64::from(span)) as i32
        };
        let dx = |p| a + map(p - x, u - x, d - a);
        let dy = |p| c + map(p - y, v - y, e - c);
        let dst = [dx(i), dy(j), dx(k), dy(m)];
        (dst[0] < dst[2] && dst[1] < dst[3]).then_some(([i - l, j - t, k - l, m - t], dst))
    }

    #[test]
    fn mixed_screens_share_scaled_edge() {
        let crop = [-300, -50, 300, 350];
        let dst = [10, 20, 311, 220];
        assert_eq!(
            screen_tile([-1920, -100, 0, 980], crop, dst),
            Some(([1620, 50, 1920, 450], [10, 20, 161, 220]))
        );
        assert_eq!(
            screen_tile([0, 0, 2560, 1440], crop, dst),
            Some(([0, 0, 300, 350], [161, 45, 311, 220]))
        );
        assert_eq!(screen_tile([300, 0, 500, 500], crop, dst), None);
    }
    #[test]
    fn stacked_screens_and_reverse_selection() {
        let crop = desktop_crop([-100, -1080, 1920, 1080], [500, 100, 0, -200]).unwrap();
        let dst = [0, 0, 250, 150];
        assert_eq!(
            screen_tile([0, 0, 1920, 1080], crop, dst),
            Some(([100, 880, 600, 1080], [0, 0, 250, 100]))
        );
        assert_eq!(
            screen_tile([100, 1080, 2020, 2160], crop, dst),
            Some(([0, 0, 500, 100], [0, 100, 250, 150]))
        );
    }

    #[test]
    fn desktop_selection_uses_one_monitor() {
        let left = [-1920, -100, 0, 980];
        assert_eq!(
            desktop_crop(left, [-50, 400, -1920, -100]),
            Some([0, 0, 1870, 500])
        );
        assert_eq!(
            desktop_crop(left, [-1920, -100, 0, 980]),
            Some([0, 0, 1920, 1080])
        );
        assert_eq!(desktop_crop(left, [-100, 20, 50, 400]), None);
    }

    pub fn preview_fit(w: i32, h: i32, width: i32, height: i32) -> Option<[i32; 4]> {
        if w.min(h).min(width).min(height) <= 0 {
            return None;
        }
        let scale = (width as f64 / w as f64).min(height as f64 / h as f64);
        let dx = ((w as f64 * scale).round() as i32).max(1);
        let dy = ((h as f64 * scale).round() as i32).max(1);
        let x = (width - dx) / 2;
        let y = (height - dy) / 2;
        Some([x, y, x + dx, y + dy])
    }

    pub fn viewport(
        src: [i32; 4],
        dst: [i32; 4],
        bounds: [i32; 2],
        anchor: [i32; 2],
        delta: [i32; 2],
        wheel: i16,
    ) -> Option<[i32; 4]> {
        let mut out = src;
        let mut scale = 1.25_f64.powf(-f64::from(wheel) / 120.0);
        for i in 0..2 {
            let span = src[i + 2] - src[i];
            if span <= 0 || span > bounds[i] || dst[i] >= dst[i + 2] {
                return None;
            }
            scale = scale.min(bounds[i] as f64 / span as f64);
        }
        for i in 0..2 {
            let length = src[i + 2] - src[i];
            let size = (length as f64 * scale).round() as i32;
            if size < 2 {
                return None;
            }
            let offset = ((anchor[i] - dst[i]) as f64 * (length - size) as f64
                - delta[i] as f64 * length as f64)
                / (dst[i + 2] - dst[i]) as f64;
            out[i] = (src[i] as f64 + offset)
                .round()
                .clamp(0., (bounds[i] - size) as f64) as i32;
            out[i + 2] = out[i] + size;
        }
        Some(out)
    }

    #[test]
    fn zoom_at_pointer_and_pan_to_edge() {
        let r = [0, 0, 800, 400];
        let d = [0, 50, 400, 250];
        let z = viewport(r, d, [800, 400], [100, 150], [0, 0], 120).unwrap();
        assert_eq!(z, [40, 40, 680, 360]);
        assert_eq!(
            viewport(z, d, [800, 400], [100, 150], [0, 0], -120),
            Some(r)
        );
        assert_eq!(
            viewport(z, d, [800, 400], [100, 150], [-500, 500], 0),
            Some([160, 0, 800, 320])
        );
        assert_eq!(viewport(r, [0; 4], [800, 400], [0; 2], [0; 2], 120), None);
    }

    // 使用半开矩形；右、下边界向上取整，避免缩放后漏掉边缘像素。
    pub fn map_region(
        source: [i32; 4],
        display: [i32; 4],
        selection: [i32; 4],
    ) -> Option<[i32; 4]> {
        let mut result = [0; 4];
        for i in 0..2 {
            let j = i + 2;
            let lo = selection[i].min(selection[j]).max(display[i]);
            let hi = selection[i].max(selection[j]).min(display[j]);
            if lo >= hi || source[i] >= source[j] {
                return None;
            }
            let span = i64::from(display[j] - display[i]);
            let scale = i64::from(source[j] - source[i]);
            let offset = |v: i32| i64::from(v - display[i]) * scale;
            result[i] = source[i] + (offset(lo) / span) as i32;
            result[j] = source[i] + ((offset(hi) + span - 1) / span) as i32;
        }
        Some(result)
    }

    #[test]
    fn nested_crop_clips_and_reverses() {
        let src = [100, 200, 900, 600];
        let view = [0, 50, 400, 250];
        let crop = map_region(src, view, [300, 150, 100, -20]).unwrap();
        assert_eq!(crop, [300, 200, 700, 400]);
        assert_eq!(
            map_region(crop, view, [0, 50, 200, 150]),
            Some([300, 200, 500, 300])
        );
        assert_eq!(map_region(src, view, [0, 0, 400, 50]), None);
        assert_eq!(map_region(src, view, [1, 60, 1, 80]), None);
    }

    #[test]
    fn scaled_pixel_bounds() {
        let src = [10, 20, 13, 23];
        let view = [-5, 0, 0, 5];
        assert_eq!(map_region(src, view, [-1, 4, 0, 5]), Some([12, 22, 13, 23]));
        assert_eq!(map_region(src, view, [0, 4, 1, 5]), None);
        assert_eq!(
            map_region(src, view, [-4, 1, -3, 2]),
            Some([10, 20, 12, 22])
        );
    }

    pub fn pocket_bounds(screen: [i32; 4], window: [i32; 4], expanded: bool) -> [i32; 4] {
        let [left, top, right, bottom] = screen;
        let [x, y, r, b] = window;
        let (w, h) = if expanded { (560, 346) } else { (192, 139) };
        let w = w.min(right - left);
        let h = h.min(bottom - top);
        // 靠近屏幕哪侧就固定哪侧，展开后光标仍在窗口内。
        let x = if x - left < right - r { x } else { r - w };
        let y = if y - top < bottom - b { y } else { b - h };
        [x.clamp(left, right - w), y.clamp(top, bottom - h), w, h]
    }

    pub fn pocket_slot([left, top, right, bottom]: [i32; 4], occupied: &[[i32; 4]]) -> [i32; 4] {
        let x0 = (right - 208).max(left);
        let y0 = (top + 16).min(bottom - 139).max(top);
        for x in (left..=x0).rev().step_by(208) {
            for y in (y0..=bottom - 139).step_by(155) {
                if occupied
                    .iter()
                    .all(|&[l, t, r, b]| x >= r || x + 192 <= l || y >= b || y + 139 <= t)
                {
                    return [x, y, 192, 139];
                }
            }
        }
        [x0, y0, 192, 139]
    }

    #[test]
    fn pocket_slots_wrap_on_negative_monitor() {
        let screen = [-800, 0, 0, 300];
        assert_eq!(pocket_slot(screen, &[]), [-208, 16, 192, 139]);
        assert_eq!(
            pocket_slot(screen, &[[-208, 16, -16, 155]]),
            [-416, 16, 192, 139]
        );
        assert_eq!(
            pocket_slot([0, 0, 800, 600], &[[592, 16, 784, 155]]),
            [592, 171, 192, 139]
        );
    }

    #[test]
    fn pocket_preserves_nearest_corner() {
        let screen = [-1920, 0, 0, 1080];
        assert_eq!(
            pocket_bounds(screen, [-202, 931, -10, 1070], true),
            [-570, 724, 560, 346]
        );
        assert_eq!(
            pocket_bounds(screen, [-570, 724, -10, 1070], false),
            [-202, 931, 192, 139]
        );
        assert_eq!(
            pocket_bounds(screen, [-1930, -5, -1738, 134], true),
            [-1920, 0, 560, 346]
        );
    }

    pub fn gate_square([x, y, r, b]: [i32; 4]) -> [i32; 4] {
        let side = (r - x).min(b - y);
        let left = x + (r - x - side) / 2;
        let top = y + (b - y - side) / 2;
        [left, top, left + side, top + side]
    }

    #[test]
    fn gate_maps_centered_crop() {
        let crop = gate_square([100, 50, 1700, 950]);
        assert_eq!(crop, [450, 50, 1350, 950]);
        assert_eq!(
            map_region(crop, [0, 0, 300, 300], [150, 150, 151, 151]),
            Some([900, 500, 903, 503])
        );
        assert_eq!(gate_square([20, 30, 120, 231]), [20, 80, 120, 180]);
    }

    pub fn recovery_values(raw: [isize; 10]) -> Option<[i32; 10]> {
        // 零表示缺失；窗口属性保存无符号位模式加一，保留负坐标。
        if raw
            .iter()
            .any(|&v| v <= 0 || v as u64 > u32::MAX as u64 + 1)
        {
            return None;
        }
        let fields = raw.map(|v| (v - 1) as i32);
        let [flags, show, _, _, _, _, l, t, r, b] = fields;
        (matches!(show, 1..=3) && flags & !7 == 0 && r.checked_sub(l)? > 0 && b.checked_sub(t)? > 0)
            .then_some(fields)
    }

    #[test]
    fn recovery_requires_complete_valid_placement() {
        let fields = [0, 3, -1, -1, 0, 0, -1920, -50, -500, 700];
        let mut raw = fields.map(|v| v as u32 as isize + 1);
        assert_eq!(recovery_values(raw), Some(fields));
        raw[9] = raw[7];
        assert_eq!(recovery_values(raw), None);
        raw[9] = 701;
        raw[0] = 0;
        assert_eq!(recovery_values(raw), None);
    }

    pub fn mouse_coords(x: i32, y: i32) -> Option<isize> {
        let x = i16::try_from(x).ok()? as u16;
        let y = i16::try_from(y).ok()? as u16;
        Some(((y as isize) << 16) | x as isize)
    }

    #[test]
    fn signed_mouse_positions() {
        for (x, y) in [(-1920, 120), (-8, -30), (32767, -32768)] {
            let lp = mouse_coords(x, y).unwrap();
            assert_eq!((lp as i16 as i32, (lp >> 16) as i16 as i32), (x, y));
        }
        assert_eq!(mouse_coords(32768, 0), None);
    }

    #[test]
    fn fits_live_preview() {
        assert_eq!(preview_fit(1600, 900, 800, 600), Some([0, 75, 800, 525]));
        assert_eq!(preview_fit(50, 100, 400, 400), Some([100, 0, 300, 400]));
        assert_eq!(preview_fit(-10, 100, 400, 400), None);
    }

    pub fn overlay_opening(screen: [i32; 4], window: [i32; 4]) -> Option<[i32; 4]> {
        let [left, top, right, bottom] = screen;
        let [x, y, end_x, end_y] = window;
        // 全屏时也保留三像素边缘。
        let x = x.max(left + 3);
        let y = y.max(top + 3);
        let end_x = end_x.min(right - 3);
        let end_y = end_y.min(bottom - 3);
        (x < end_x && y < end_y).then_some([x - left, y - top, end_x - left, end_y - top])
    }

    #[test]
    fn overlay_clips_to_monitor_and_preserves_fullscreen_border() {
        let screen = [-1920, 0, 0, 1080];
        assert_eq!(overlay_opening(screen, screen), Some([3, 3, 1917, 1077]));
        assert_eq!(
            overlay_opening(screen, [-500, 10, 200, 400]),
            Some([1420, 10, 1917, 400])
        );
        assert_eq!(overlay_opening(screen, [10, 10, 100, 100]), None);
    }

    pub fn screen_to_region(x: i32, y: i32, origin_x: i32, top: i32, rtl: bool) -> (i32, i32) {
        (if rtl { origin_x - 1 - x } else { x - origin_x }, y - top)
    }

    #[test]
    fn fixed_portal_coordinates_after_window_moves() {
        // 光标所在屏幕点不变，窗口移动后在窗口区域中的偏移随之变化。
        assert_eq!(screen_to_region(-300, 120, -420, 20, false), (120, 100));
        assert_eq!(screen_to_region(-300, 120, -400, 40, false), (100, 80));
        assert_eq!(screen_to_region(-300, 120, -100, 40, true), (199, 80));
    }

    pub fn resize(radius: i32, step: i32, remainder: &mut i32, delta: i16) -> i32 {
        let total = *remainder + i32::from(delta);
        *remainder = total % 120;
        (radius + total / 120 * step).clamp(1, MAX_RADIUS)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn parse(args: &[&str]) -> Result<Config, String> {
            Config::parse(args.iter().map(|arg| (*arg).to_owned()))
        }

        #[test]
        fn defaults_and_launcher_options() {
            assert_eq!(parse(&[]), Ok(Config::default()));
            assert_eq!(
                parse(&[
                    "--toggle", " f24 ", "--invert", "F5", "--pause", "F6", "--exit", "esc",
                    "--radius", "140", "--step", "10"
                ]),
                Ok(Config {
                    keys: [
                        (0, 0x87),
                        (0, 0x74),
                        (0, 0x75),
                        (0, 0x1B),
                        (0, 0x73),
                        (4, 0x73),
                        (2, 0x74),
                        (2, 0x75),
                        (0, 0x76),
                        (0, 0x77),
                        (0, 0x78),
                        (4, 0x78),
                        (4, 0x74),
                    ],
                    radius: 140,
                    step: 10
                })
            );
        }

        #[test]
        fn all_bindings_and_modifiers() {
            assert_eq!(
                Config::default().keys.map(key_name),
                [
                    "F1", "F2", "F3", "Esc", "F4", "Shift+F4", "F5", "F6", "F7", "F8", "F9",
                    "Shift+F9", "Shift+F5"
                ]
            );
            for (i, name) in NAMES.iter().enumerate() {
                let cfg = parse(&[&format!("--{name}"), " shift + ALT + ctrl + f24 "]).unwrap();
                assert_eq!(cfg.keys[i], (7, 0x87));
                assert_eq!(key_name(cfg.keys[i]), "Ctrl+Alt+Shift+F24");
            }
            assert_eq!(hotkey("Alt+Escape"), Some((1, 0x1B)));
            for value in ["Ctrl+Ctrl+F1", "F0", "Ctrl++Esc", "Win+F1", "F1+F2", "Alt"] {
                assert_eq!(hotkey(value), None);
            }
        }

        #[test]
        fn conflicts_after_overrides() {
            assert!(parse(&["--invert", "F5", "--live", "F5"]).is_err());
            assert!(parse(&["--invert", "F5", "--pause", "Ctrl+F5"]).is_err());
            let cfg = Config::merge("invert=F1\nstep=1", ["--invert".into(), "F5".into()]).unwrap();
            assert_eq!(cfg.keys[6], (2, 0x74));
            assert_eq!(cfg.step, 1);
            assert!(
                Config::merge("; ok\nstep=0", [])
                    .unwrap_err()
                    .contains("第 2 行")
            );
        }

        #[test]
        fn file_defaults_template_and_cli_priority() {
            let dir = std::env::temp_dir().join(format!("winhole-config-{}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("winhole.ini");
            assert_eq!(Config::load_from(&path, []), Ok(Config::default()));
            assert!(!path.exists());
            ensure_template(&path).unwrap();
            assert_eq!(
                Config::load_from(&path, ["--invert".into(), "F5".into()]),
                parse(&["--invert", "F5"])
            );
            let text = "\u{feff}[WinHole]\r\nradius = 123 ; 注释\ncopy-gate=Alt+Esc\ndesktop=F10";
            fs::write(&path, text).unwrap();
            ensure_template(&path).unwrap();
            let cfg = Config::load_from(&path, ["--desktop".into(), "Ctrl+F11".into()]).unwrap();
            assert_eq!(cfg.radius, 123);
            assert_eq!(cfg.keys[11], (1, 0x1B));
            assert_eq!(cfg.keys[12], (2, 0x7A));
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            fs::remove_file(path).unwrap();
            fs::remove_dir(dir).unwrap();
        }

        #[test]
        fn rejects_invalid_duplicate_or_incomplete_options() {
            for args in [
                ["--exit", "F1"],
                ["--toggle", "Escape"],
                ["--invert", "F25"],
                ["--radius", "0"],
                ["--step", "8193"],
                ["--shape", "square"],
            ] {
                assert!(parse(&args).is_err(), "{args:?}");
            }
            assert!(parse(&["--radius"]).is_err());
        }

        #[test]
        fn fractional_wheel_motion_and_limits() {
            let mut rest = 0;
            let mut r = resize(105, 25, &mut rest, 60);
            assert_eq!((r, rest), (105, 60));
            r = resize(r, 25, &mut rest, 90);
            assert_eq!((r, rest), (130, 30));
            r = resize(r, 25, &mut rest, -30);
            assert_eq!((r, rest), (130, 0));
            r = resize(r, 25, &mut rest, -270);
            assert_eq!((r, rest), (80, -30));
            assert_eq!(resize(r, 25, &mut rest, -90), 55);
            assert_eq!(resize(1, 25, &mut rest, -120), 1);
            assert_eq!(resize(MAX_RADIUS, 25, &mut rest, 120), MAX_RADIUS);
        }
    }
}

#[cfg(any(windows, test))]
mod eraser {
    use std::{collections::VecDeque, time::Instant};

    const MAX_MARKS: usize = 256;
    const HOLD_MS: u128 = 700;
    const HEAL_MS: u128 = 850;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct Mark {
        pub x: i32,
        pub y: i32,
        pub radius: i32,
        pub rectangular: bool,
    }

    #[derive(Default)]
    pub struct Stroke {
        marks: VecDeque<(Mark, Instant)>,
        drawing: bool,
    }

    impl Stroke {
        pub fn update(&mut self, now: Instant, brush: Option<Mark>) -> Vec<Mark> {
            while self
                .marks
                .front()
                .is_some_and(|&(_, at)| now.duration_since(at).as_millis() >= HOLD_MS + HEAL_MS)
            {
                self.marks.pop_front();
            }
            if let Some(brush) = brush {
                match self.marks.back_mut().filter(|_| self.drawing) {
                    Some((previous, at)) if *previous == brush => *at = now,
                    Some((previous, _)) => {
                        let previous = *previous;
                        let dx = i64::from(brush.x) - i64::from(previous.x);
                        let dy = i64::from(brush.y) - i64::from(previous.y);
                        let spacing = i64::from((previous.radius.min(brush.radius) / 3).max(1));
                        let steps = ((dx.abs().max(dy.abs()) + spacing - 1) / spacing).max(1);
                        // 光标跳得太远时只保留末段，避免一次刷新生成过多区域。
                        for step in (steps - MAX_MARKS as i64 + 1).max(1)..=steps {
                            let remaining = steps - step;
                            self.push(
                                Mark {
                                    x: (i64::from(brush.x) - dx * remaining / steps) as i32,
                                    y: (i64::from(brush.y) - dy * remaining / steps) as i32,
                                    ..brush
                                },
                                now,
                            );
                        }
                    }
                    None => self.push(brush, now),
                }
            }
            self.drawing = brush.is_some();
            self.marks
                .iter()
                .filter_map(|&(mut mark, at)| {
                    let healing = now.duration_since(at).as_millis().saturating_sub(HOLD_MS);
                    // 以 32 毫秒为一档更新半径，避免每帧都重建窗口区域。
                    let left = HEAL_MS - healing / 32 * 32;
                    mark.radius = (mark.radius as u128 * left / HEAL_MS) as i32;
                    (mark.radius > 0).then_some(mark)
                })
                .collect()
        }

        fn push(&mut self, mark: Mark, now: Instant) {
            if self.marks.len() == MAX_MARKS {
                self.marks.pop_front();
            }
            self.marks.push_back((mark, now));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        fn brush(x: i32) -> Mark {
            Mark {
                x,
                y: 0,
                radius: 30,
                rectangular: false,
            }
        }

        #[test]
        fn joins_samples_but_not_separate_strokes() {
            let mut stroke = Stroke::default();
            let now = Instant::now();
            stroke.update(now, Some(brush(0)));
            let marks = stroke.update(now, Some(brush(30)));
            assert_eq!(
                marks.iter().map(|m| m.x).collect::<Vec<_>>(),
                [0, 10, 20, 30]
            );
            stroke.update(now, None);
            let marks = stroke.update(now, Some(brush(200)));
            assert_eq!(marks.len(), 5);
            assert_eq!(marks[4].x, 200);
        }

        #[test]
        fn stationary_brush_stays_open_then_heals() {
            let mut stroke = Stroke::default();
            let now = Instant::now();
            let held = now + Duration::from_millis(HOLD_MS as u64);
            stroke.update(now, Some(brush(0)));
            assert_eq!(stroke.update(held, Some(brush(0)))[0].radius, 30);
            assert!(stroke.update(held + Duration::from_secs(1), None)[0].radius < 30);
            assert!(
                stroke
                    .update(held + Duration::from_secs(2), None)
                    .is_empty()
            );
        }

        #[test]
        fn large_jumps_are_bounded() {
            let mut stroke = Stroke::default();
            let now = Instant::now();
            stroke.update(now, Some(brush(0)));
            let marks = stroke.update(now, Some(brush(100_000)));
            assert_eq!(marks.len(), MAX_MARKS);
            assert_eq!(marks[MAX_MARKS - 1].x, 100_000);
        }
    }
}

#[cfg(windows)]
mod win {
    mod capture;
    mod diagnostics;
    pub(crate) mod live;
    use super::{
        config::{Config, resize, screen_to_region},
        eraser::{Mark, Stroke},
        tray::{Action, Tray},
    };
    use std::{
        ptr::null,
        sync::{Mutex, MutexGuard},
        time::Instant,
    };

    const TICK_MS: u32 = 16;
    const WM_HOTKEY: u32 = 0x0312;
    const WM_TIMER: u32 = 0x0113;
    const WM_MOUSEWHEEL: usize = 0x020A;
    const MOD_NOREPEAT: u32 = 0x4000;
    const WH_MOUSE_LL: i32 = 14;
    const RGN_AND: i32 = 1;
    const RGN_DIFF: i32 = 4;
    const RGN_COPY: i32 = 5;
    const VK_LSHIFT: i32 = 0xA0;
    const GA_ROOT: u32 = 2;
    const WM_FOLLOW: u32 = 0x8002;
    const EVENT_FOREGROUND: u32 = 3;
    const EVENT_CREATE: u32 = 0x8000;
    const EVENT_SHOW: u32 = 0x8002;

    #[repr(C)]
    #[derive(Default)]
    struct MonitorInfo {
        size: u32,
        bounds: Rect,
        work: Rect,
        flags: u32,
    }
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: i32 = 0x0000_0008;
    const WS_EX_LAYOUTRTL: i32 = 0x0040_0000;
    const TOP_FLAGS: u32 = 0x0013; // NOSIZE | NOMOVE | NOACTIVATE
    const FIXED_TICK_MS: u32 = 40;
    const TARGET_PROPERTY: &[u16] = &[
        87, 105, 110, 72, 111, 108, 101, 46, 84, 97, 114, 103, 101, 116, 0,
    ];
    const HOTKEY_EXIT: usize = 4;
    const HOTKEY_PORTAL: usize = 5;
    const HOTKEY_UNDO: usize = 6;
    const HOTKEY_LIVE: usize = 7;
    const HOTKEY_BAG: usize = 8;
    const HOTKEY_GAME: usize = 9;
    const HOTKEY_POCKET: usize = 10;
    const HOTKEY_GATE: usize = 11;
    const HOTKEY_COPY_GATE: usize = 12;
    const HOTKEY_DESKTOP: usize = 13;
    const MOD_CONTROL: u32 = 2;

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        point: Point,
        private: u32,
    }
    #[repr(C)]
    struct MouseHook {
        point: Point,
        mouse_data: u32,
        flags: u32,
        time: u32,
        extra: usize,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(exit_code: i32);
        fn SetTimer(hwnd: isize, id: usize, elapse: u32, callback: usize) -> usize;
        fn KillTimer(hwnd: isize, id: usize) -> i32;
        fn SetWindowsHookExW(
            id: i32,
            callback: unsafe extern "system" fn(i32, usize, isize) -> isize,
            module: isize,
            thread: u32,
        ) -> isize;
        fn UnhookWindowsHookEx(hook: isize) -> i32;
        fn CallNextHookEx(hook: isize, code: i32, wparam: usize, lparam: isize) -> isize;
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn WindowFromPoint(point: Point) -> isize;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn GetDesktopWindow() -> isize;
        fn GetShellWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetForegroundWindow() -> isize;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, command: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
        fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        fn SetWinEventHook(
            min: u32,
            max: u32,
            module: isize,
            callback: unsafe extern "system" fn(isize, u32, isize, i32, i32, u32, u32),
            pid: u32,
            tid: u32,
            flags: u32,
        ) -> isize;
        fn UnhookWinEvent(hook: isize) -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn GetWindowRgn(hwnd: isize, region: isize) -> i32;
        fn SetWindowRgn(hwnd: isize, region: isize, redraw: i32) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn SetPropW(hwnd: isize, name: *const u16, data: isize) -> i32;
        fn GetPropW(hwnd: isize, name: *const u16) -> isize;
        fn RemovePropW(hwnd: isize, name: *const u16) -> isize;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> isize;
        fn CreateEllipticRgn(left: i32, top: i32, right: i32, bottom: i32) -> isize;
        fn CombineRgn(target: isize, first: isize, second: isize, mode: i32) -> i32;
        fn DeleteObject(object: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(attributes: *const (), owned: i32, name: *const u16) -> isize;
        fn GetLastError() -> u32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    struct Region(isize);
    impl Region {
        fn new(handle: isize) -> Option<Self> {
            if handle == 0 {
                None
            } else {
                Some(Self(handle))
            }
        }

        fn apply(mut self, hwnd: isize) -> bool {
            if unsafe { SetWindowRgn(hwnd, self.0, 1) } == 0 {
                return false;
            }
            self.0 = 0; // 成功时 GDI 区域的所有权移交给系统。
            true
        }
    }
    impl Drop for Region {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { DeleteObject(self.0) };
            }
        }
    }
    struct Instance(isize);
    impl Drop for Instance {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    #[derive(PartialEq, Eq)]
    struct RegionKey {
        center: Point,
        width: i32,
        height: i32,
        radius: i32,
        inverted: bool,
        rectangular: bool,
    }

    #[derive(PartialEq, Eq)]
    enum AppliedRegion {
        Follow(RegionKey),
        Eraser {
            width: i32,
            height: i32,
            marks: Vec<Mark>,
        },
    }

    struct Target {
        hwnd: isize,
        original: Option<Region>,
        raised: bool,
        timer: usize,
        hook: isize,
        anchor: Option<Point>,
        last_region: Option<AppliedRegion>,
        stroke: Stroke,
    }

    #[derive(Clone, Copy)]
    struct Portal {
        id: u64,
        center: Point,
        radius: i32,
        rectangular: bool,
    }

    struct FixedWindow {
        hwnd: isize,
        original: Option<Region>,
        last_rect: Rect,
        holes: Vec<Portal>,
    }

    struct State {
        pending_action: Option<(usize, usize)>,
        shortcuts: [Option<(u32, u32)>; HOTKEY_DESKTOP],
        fixed: Vec<FixedWindow>,
        fixed_timer: usize,
        portal_id: u64,
        exit_registered: bool,
        target: Option<Target>,
        config: Config,
        radius: i32,
        wheel_remainder: i32,
        inverted: bool,
        paused: bool,
        rectangular: bool,
        eraser: bool,
        overlay: Option<Overlay>,
        virtual_window: Option<VirtualWindow>,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Placement {
        length: u32,
        flags: u32,
        show: u32,
        min: Point,
        max: Point,
        normal: Rect,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowPlacement(hwnd: isize, placement: *mut Placement) -> i32;
        fn SetWindowPlacement(hwnd: isize, placement: *const Placement) -> i32;
        fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn ClientToScreen(hwnd: isize, point: *mut Point) -> i32;
        fn GetWindow(hwnd: isize, cmd: u32) -> isize;
        fn IsZoomed(hwnd: isize) -> i32;
    }

    struct VirtualWindow {
        frame: isize,
        target: isize,
        placement: Placement,
        last: Option<Rect>,
    }

    impl Drop for VirtualWindow {
        fn drop(&mut self) {
            unsafe {
                KillTimer(self.frame, 1);
                if GetPropW(self.target, virtual_property().as_ptr()) == self.frame {
                    RemovePropW(self.target, virtual_property().as_ptr());
                    if SetWindowPlacement(self.target, &self.placement) == 0 {
                        fail("无法恢复目标窗口，请手动调整窗口大小。");
                    }
                }
                super::tray::DestroyWindow(self.frame);
            }
        }
    }

    fn virtual_property() -> Vec<u16> {
        wide("WinHole.VirtualFrame")
    }

    fn start_virtual() -> Option<VirtualWindow> {
        unsafe {
            let frame = super::tray::create_frame();
            if frame == 0 {
                return None;
            }
            let session = VirtualWindow {
                frame,
                target: 0,
                placement: Placement::default(),
                last: None,
            };
            if SetTimer(frame, 1, 40, 0) == 0 {
                return None;
            }
            ShowWindow(frame, 5);
            Some(session)
        }
    }

    impl VirtualWindow {
        fn sync(&mut self) -> Result<(), &'static str> {
            unsafe {
                let fg = GetForegroundWindow();
                if self.target == 0 {
                    if foreground_bounds(fg).is_none() || GetWindow(fg, 4) != 0 || alive(fg) {
                        return Ok(());
                    }
                    self.placement.length = size_of::<Placement>() as u32;
                    if GetWindowPlacement(fg, &mut self.placement) == 0
                        || SetPropW(fg, virtual_property().as_ptr(), self.frame) == 0
                    {
                        return Err("无法绑定窗口，请选择同权限的普通应用。");
                    }
                    self.target = fg;
                    if IsZoomed(fg) != 0 {
                        ShowWindow(fg, 9);
                    }
                }
                if GetPropW(self.target, virtual_property().as_ptr()) != self.frame {
                    return Err("");
                }
                if IsIconic(self.frame) != 0 || IsIconic(self.target) != 0 {
                    return Ok(());
                }
                let mut client = Rect::default();
                let mut origin = Point::default();
                if GetClientRect(self.frame, &mut client) == 0
                    || ClientToScreen(self.frame, &mut origin) == 0
                    || client.right <= 12
                    || client.bottom <= 12
                {
                    return Ok(());
                }
                let area = Rect {
                    left: origin.x + 5,
                    top: origin.y + 5,
                    right: origin.x + client.right - 5,
                    bottom: origin.y + client.bottom - 5,
                };
                let error = "无法同步虚拟窗口，已停止该模式。";
                if fg == self.target
                    && GetWindow(self.target, 2) != self.frame
                    && GetWindowLongW(self.target, GWL_EXSTYLE) & WS_EX_TOPMOST == 0
                {
                    SetWindowPos(self.frame, self.target, 0, 0, 0, 0, TOP_FLAGS);
                }
                let changed = self.last != Some(area);
                if changed {
                    let outer = window_rect(self.frame).ok_or(error)?;
                    let border = Region::new(CreateRectRgn(
                        0,
                        0,
                        outer.right - outer.left,
                        outer.bottom - outer.top,
                    ))
                    .ok_or(error)?;
                    let inside = Region::new(CreateRectRgn(
                        area.left - outer.left,
                        area.top - outer.top,
                        area.right - outer.left,
                        area.bottom - outer.top,
                    ))
                    .ok_or(error)?;
                    if CombineRgn(border.0, border.0, inside.0, RGN_DIFF) == 0
                        || !border.apply(self.frame)
                    {
                        return Err(error);
                    }
                }
                // 外框获得焦点时把目标放到其后，避免其他应用夹在中间。
                let raise = fg == self.frame
                    && GetWindow(self.frame, 2) != self.target
                    && GetWindowLongW(self.target, GWL_EXSTYLE) & WS_EX_TOPMOST == 0;
                if changed || raise || window_rect(self.target) != Some(area) {
                    if IsZoomed(self.target) != 0 {
                        ShowWindow(self.target, 9);
                    }
                    let flags = 0x0010 | 0x0200 | if raise { 0 } else { 4 };
                    if SetWindowPos(
                        self.target,
                        self.frame,
                        area.left,
                        area.top,
                        area.right - area.left,
                        area.bottom - area.top,
                        flags,
                    ) == 0
                    {
                        return Err(error);
                    }
                    self.last = Some(area);
                }
                Ok(())
            }
        }
    }

    pub(super) fn frame_tick(frame: isize) {
        let session = state().as_mut().and_then(|s| s.virtual_window.take());
        let Some(mut session) = session else {
            return;
        };
        if frame == session.frame
            && let Err(error) = session.sync()
        {
            drop(session);
            if !error.is_empty() {
                fail(error);
            }
            return;
        }
        if let Some(s) = state().as_mut() {
            s.virtual_window = Some(session);
        }
    }

    pub(super) fn close_frame() {
        let session = state().as_mut().and_then(|s| s.virtual_window.take());
        drop(session);
    }

    struct Overlay {
        hwnd: isize,
        hooks: [isize; 2],
        timer: usize,
        last: Option<(isize, Rect, Rect)>,
    }

    impl Drop for Overlay {
        fn drop(&mut self) {
            unsafe {
                for hook in self.hooks {
                    if hook != 0 {
                        UnhookWinEvent(hook);
                    }
                }
                if self.timer != 0 {
                    KillTimer(0, self.timer);
                }
                super::tray::DestroyWindow(self.hwnd);
            }
        }
    }

    unsafe extern "system" fn follow_event(
        hook: isize,
        event: u32,
        hwnd: isize,
        object: i32,
        child: i32,
        _: u32,
        _: u32,
    ) {
        if hwnd != 0
            && object == 0
            && child == 0
            && matches!(event, EVENT_FOREGROUND | EVENT_CREATE | EVENT_SHOW)
        {
            // 非进程内回调在注册线程执行，延后到主循环处理，避免重入。
            unsafe { PostMessageW(0, WM_FOLLOW, hook as usize, hwnd) };
        }
    }

    impl Overlay {
        fn new() -> Option<Self> {
            unsafe {
                // 分层、鼠标穿透、工具窗口、不激活；STATIC 的黑色矩形作为遮罩。
                let hwnd = super::tray::CreateWindowExW(
                    0x0808_00a0,
                    wide("STATIC").as_ptr(),
                    null(),
                    0x8000_0004,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    GetModuleHandleW(null()),
                    std::ptr::null_mut(),
                );
                if hwnd == 0 {
                    return None;
                }
                let mut overlay = Self {
                    hwnd,
                    hooks: [0; 2],
                    timer: 0,
                    last: None,
                };
                if SetLayeredWindowAttributes(hwnd, 0, 160, 2) == 0 {
                    return None;
                }
                // WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
                overlay.hooks = [
                    SetWinEventHook(EVENT_FOREGROUND, EVENT_FOREGROUND, 0, follow_event, 0, 0, 2),
                    SetWinEventHook(EVENT_CREATE, EVENT_SHOW, 0, follow_event, 0, 0, 2),
                ];
                overlay.timer = SetTimer(0, 0, 50, 0);
                if overlay.timer == 0 || overlay.hooks.contains(&0) {
                    return None;
                }
                Some(overlay)
            }
        }
    }

    fn foreground_bounds(hwnd: isize) -> Option<(Rect, Rect)> {
        unsafe {
            let mut pid = 0;
            if hwnd == 0
                || hwnd == GetDesktopWindow()
                || hwnd == GetShellWindow()
                || GetAncestor(hwnd, GA_ROOT) != hwnd
                || IsWindowVisible(hwnd) == 0
                || IsIconic(hwnd) != 0
                || GetWindowThreadProcessId(hwnd, &mut pid) == 0
                || pid == std::process::id()
                || GetWindowLongW(hwnd, GWL_EXSTYLE) & 0x0800_0080 != 0
            {
                return None;
            }
            let rect = window_rect(hwnd)?;
            let mut info = MonitorInfo {
                size: size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(MonitorFromWindow(hwnd, 0), &mut info) == 0 {
                return None;
            }
            let screen = info.bounds;
            let [left, top, right, bottom] = super::config::overlay_opening(
                [screen.left, screen.top, screen.right, screen.bottom],
                [rect.left, rect.top, rect.right, rect.bottom],
            )?;
            Some((
                screen,
                Rect {
                    left,
                    top,
                    right,
                    bottom,
                },
            ))
        }
    }

    fn update_overlay(event: Option<(usize, isize)>) {
        let Some((overlay, hooks, last)) = state()
            .as_ref()
            .and_then(|s| s.overlay.as_ref())
            .map(|o| (o.hwnd, o.hooks, o.last))
        else {
            return;
        };
        let hwnd = unsafe { GetForegroundWindow() };
        if let Some((hook, candidate)) = event
            && (!hooks.contains(&(hook as isize)) || candidate != hwnd)
        {
            return;
        }
        let bounds = foreground_bounds(hwnd);
        let next = bounds.map(|(screen, rect)| (hwnd, screen, rect));
        if next == last {
            return;
        }
        unsafe {
            if bounds.is_none() {
                ShowWindow(overlay, 0);
            }
            if let Some((screen, rect)) = bounds {
                let w = screen.right - screen.left;
                let h = screen.bottom - screen.top;
                let Some(mask) = Region::new(CreateRectRgn(0, 0, w, h)) else {
                    return;
                };
                let Some(hole) =
                    Region::new(CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom))
                else {
                    return;
                };
                if CombineRgn(mask.0, mask.0, hole.0, RGN_DIFF) == 0
                    || !mask.apply(overlay)
                    || SetWindowPos(overlay, -1, screen.left, screen.top, w, h, 0x0050) == 0
                {
                    return;
                }
            }
        }
        if let Some(o) = state().as_mut().and_then(|s| s.overlay.as_mut()) {
            o.last = next;
        }
    }

    // 低级鼠标回调与窗口消息都在当前线程分发；不要跨 Win32 调用持锁。
    static STATE: Mutex<Option<State>> = Mutex::new(None);
    fn state() -> MutexGuard<'static, Option<State>> {
        STATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn run() -> i32 {
        let watcher =
            std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--watch-storage"));
        if watcher {
            // 等待主进程退出后再竞争单实例锁。主进程已退出时直接尝试恢复。
            let Some(pid) = std::env::args_os()
                .nth(2)
                .and_then(|s| s.to_str()?.parse::<u32>().ok())
            else {
                return 1;
            };
            let handle = unsafe { OpenProcess(0x0010_0000, 0, pid) };
            if handle != 0 {
                let parent = Instance(handle);
                unsafe {
                    WaitForSingleObject(parent.0, u32::MAX);
                }
            }
        }
        let name = wide("Local\\WinHole.SingleInstance");
        let instance = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        let error = unsafe { GetLastError() };
        if instance == 0 {
            fail("无法建立单实例锁。");
            return 1;
        }
        let _instance = Instance(instance);
        if error == 183 {
            return if std::env::args_os().nth(1).as_deref()
                == Some(std::ffi::OsStr::new("--stress"))
            {
                3
            } else {
                0
            };
        } // ERROR_ALREADY_EXISTS

        unsafe {
            // 同时避免 GetWindowRect 的 DPI 虚拟化和跨屏时光标与窗口坐标不一致。
            if SetThreadDpiAwarenessContext(-4) == 0 {
                SetThreadDpiAwarenessContext(-3);
            }
        }
        let stress =
            std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--stress"));
        if watcher {
            live::recover_storage();
            return 0;
        }
        let rounds = if stress {
            match crate::config::stress_rounds(
                std::env::args_os()
                    .skip(2)
                    .map(|v| v.to_string_lossy().into_owned()),
            ) {
                Some(n) => Some(n),
                None => return 2,
            }
        } else {
            None
        };
        let diagnostics = diagnostics::Session::start(stress);
        if !stress {
            live::recover_storage();
        }
        // 先恢复窗口，配置错误不能阻断守护进程。
        let config = if stress {
            Config::default()
        } else {
            match Config::load(
                std::env::args_os()
                    .skip(1)
                    .map(|s| s.to_string_lossy().into_owned()),
            ) {
                Ok(c) => c,
                Err(message) => {
                    fail(&message);
                    return 1;
                }
            }
        };
        let keys = config.keys;
        *state() = Some(State {
            pending_action: None,
            shortcuts: [None; HOTKEY_DESKTOP],
            fixed: Vec::new(),
            fixed_timer: 0,
            portal_id: 0,
            exit_registered: false,
            target: None,
            radius: config.radius,
            config,
            wheel_remainder: 0,
            inverted: false,
            paused: false,
            rectangular: false,
            eraser: false,
            overlay: None,
            virtual_window: None,
        });
        let Some(tray) = Tray::new(stress) else {
            if stress {
                return 1;
            }
            fail("无法创建 WinHole 托盘窗口。");
            return 1;
        };
        if let Some(n) = rounds {
            return diagnostics.stress(n);
        }
        let defaults = Config::default();
        for (index, &(mods, key)) in keys.iter().enumerate() {
            let id = index + 1;
            if id == HOTKEY_EXIT {
                continue;
            }
            let fallback = (mods | MOD_CONTROL, key);
            let actual = if register(id, mods, key) {
                Some((mods, key))
            } else if id > HOTKEY_EXIT
                && keys[index] == defaults.keys[index]
                && !keys.contains(&fallback)
                && register(id, fallback.0, key)
            {
                Some(fallback)
            } else {
                None
            };
            if let Some(s) = state().as_mut() {
                s.shortcuts[index] = actual;
            }
        }
        let mut msg = Msg::default();
        let result = loop {
            let result = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
            if result <= 0 {
                break result;
            }
            match msg.message {
                WM_HOTKEY if msg.hwnd == 0 => {
                    cancel_pending();
                    handle_hotkey(msg.wparam)
                }
                WM_FOLLOW if msg.hwnd == 0 => update_overlay(Some((msg.wparam, msg.lparam))),
                WM_TIMER if msg.hwnd == 0 && diagnostics.tick(msg.wparam) => {}
                WM_TIMER if msg.hwnd == 0 && live::refresh(msg.wparam) => {}
                WM_TIMER if msg.hwnd == 0 => {
                    let pending = state().as_ref().and_then(|s| s.pending_action);
                    if let Some((timer, id)) = pending
                        && timer == msg.wparam
                    {
                        cancel_pending();
                        handle_hotkey(id);
                    }
                    let overlay_timer = state()
                        .as_ref()
                        .and_then(|s| s.overlay.as_ref())
                        .map(|o| o.timer);
                    if overlay_timer == Some(msg.wparam) {
                        update_overlay(None);
                    }
                    let timers = state()
                        .as_ref()
                        .map(|s| (s.target.as_ref().map(|t| t.timer), s.fixed_timer));
                    if let Some((following, fixed)) = timers {
                        if following == Some(msg.wparam) {
                            tick();
                        }
                        if fixed == msg.wparam {
                            update_fixed();
                        }
                    }
                }
                _ => {
                    unsafe { DispatchMessageW(&msg) };
                }
            }
            let status = state().as_ref().map(|s| {
                (
                    s.rectangular,
                    s.target.as_ref().is_some_and(|t| t.anchor.is_some()),
                    s.target.is_some(),
                    !s.fixed.is_empty(),
                    s.eraser,
                    s.overlay.is_some(),
                    s.virtual_window.is_some(),
                )
            });
            if let Some((rectangular, locked, active, fixed, eraser, auto, virtual_active)) = status
            {
                tray.set_status(
                    rectangular,
                    locked,
                    active,
                    fixed,
                    eraser,
                    (auto, virtual_active),
                );
            }
        };
        close_frame();
        let overlay = state().as_mut().and_then(|s| s.overlay.take());
        drop(overlay);
        disable();
        clear_fixed();
        live::cleanup();
        cancel_pending();
        unregister_keys(HOTKEY_DESKTOP);
        i32::from(result < 0)
    }

    fn register(id: usize, modifiers: u32, key: u32) -> bool {
        unsafe { RegisterHotKey(0, id as i32, modifiers | MOD_NOREPEAT, key) != 0 }
    }

    fn unregister_keys(count: usize) {
        for id in 1..=count {
            unsafe { UnregisterHotKey(0, id as i32) };
        }
    }

    fn handle_hotkey(id: usize) {
        match id {
            1 => {
                let active = state().as_ref().is_some_and(|s| s.target.is_some());
                if active {
                    disable();
                } else {
                    enable();
                }
            }
            2 => {
                if let Some(s) = state().as_mut().filter(|s| s.target.is_some() && !s.eraser) {
                    s.inverted = !s.inverted;
                    s.paused = false;
                }
                tick();
            }
            3 => {
                if let Some(s) = state().as_mut().filter(|s| s.target.is_some()) {
                    s.paused = !s.paused;
                }
                tick();
            }
            HOTKEY_EXIT if live::cancel() => {}
            HOTKEY_EXIT => {
                if state().as_ref().is_some_and(|s| s.exit_registered) {
                    unsafe { PostQuitMessage(0) };
                }
            }
            HOTKEY_PORTAL => add_portal(),
            HOTKEY_UNDO => undo_portal(),
            HOTKEY_LIVE => live::select(false),
            HOTKEY_DESKTOP => live::select(true),
            HOTKEY_BAG => live::backpack(),
            HOTKEY_GAME => live::floating(false),
            HOTKEY_POCKET => live::floating(true),
            HOTKEY_GATE => live::gate(false),
            HOTKEY_COPY_GATE => live::gate(true),
            _ => {}
        }
    }

    pub(super) fn shortcut_labels() -> Vec<(usize, String)> {
        let guard = state();
        let Some(s) = guard.as_ref() else {
            return Vec::new();
        };
        crate::config::LABELS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let binding = if i + 1 == HOTKEY_EXIT {
                    crate::config::key_name(s.config.keys[i])
                } else {
                    s.shortcuts[i]
                        .map(crate::config::key_name)
                        .unwrap_or_else(|| "未注册".into())
                };
                (i + 1, format!("{name}\t{binding}"))
            })
            .collect()
    }

    fn cancel_pending() {
        if let Some((timer, _)) = state().as_mut().and_then(|s| s.pending_action.take()) {
            unsafe {
                KillTimer(0, timer);
            }
        }
    }

    pub(super) fn tray_action(action: Action) {
        cancel_pending();
        match action {
            Action::Stats => unsafe {
                MessageBoxW(
                    0,
                    wide(&live::stats()).as_ptr(),
                    wide("WinHole · 性能统计").as_ptr(),
                    0x40,
                );
            },
            Action::Layout(save) => match live::layout(save) {
                Ok(text) => unsafe {
                    MessageBoxW(
                        0,
                        wide(&text).as_ptr(),
                        wide("WinHole · 布局").as_ptr(),
                        0x40,
                    );
                },
                Err(error) => fail(&error),
            },
            Action::EditConfig => {
                if let Err(error) = crate::config::edit() {
                    fail(&error);
                }
            }
            Action::Hotkey(
                id @ (1 | HOTKEY_PORTAL | HOTKEY_BAG | HOTKEY_GAME | HOTKEY_POCKET | HOTKEY_GATE
                | HOTKEY_COPY_GATE),
            ) => {
                let timer = unsafe { SetTimer(0, 0, 2000, 0) };
                if timer == 0 {
                    fail("无法启动托盘操作计时器。");
                } else if let Some(s) = state().as_mut() {
                    s.pending_action = Some((timer, id));
                }
            }
            Action::Hotkey(id) => handle_hotkey(id),
            Action::ToggleShape => {
                if let Some(s) = state().as_mut() {
                    s.rectangular = !s.rectangular;
                }
                refresh(true);
            }
            Action::ToggleEraser => {
                if let Some(s) = state().as_mut() {
                    s.eraser = !s.eraser;
                    s.paused = false;
                    if let Some(t) = &mut s.target {
                        t.stroke = Stroke::default();
                    }
                }
                refresh(true);
            }
            Action::ToggleLock => {
                let previous = state()
                    .as_ref()
                    .filter(|s| !s.eraser)
                    .and_then(|s| s.target.as_ref())
                    .map(|t| {
                        let center = match &t.last_region {
                            Some(AppliedRegion::Follow(key)) => Some(key.center),
                            _ => None,
                        };
                        (t.anchor, center)
                    });
                let Some((anchor, center)) = previous else {
                    return;
                };
                if let Some(t) = state().as_mut().and_then(|s| s.target.as_mut()) {
                    t.anchor = if anchor.is_some() { None } else { center };
                }
                refresh(true);
            }
            Action::ToggleVirtual => {
                if state().as_ref().is_some_and(|s| s.virtual_window.is_some()) {
                    close_frame();
                } else if let Some(session) = start_virtual() {
                    if let Some(s) = state().as_mut() {
                        s.virtual_window = Some(session);
                    }
                } else {
                    fail("无法创建虚拟窗口。");
                }
            }
            Action::ToggleAutoFollow => {
                let previous = state().as_mut().and_then(|s| s.overlay.take());
                if previous.is_none() {
                    let Some(overlay) = Overlay::new() else {
                        fail("无法启动覆盖容器。");
                        return;
                    };
                    if let Some(s) = state().as_mut() {
                        s.overlay = Some(overlay);
                    }
                    update_overlay(None);
                }
            }
            Action::ClearPortals => clear_fixed(),
            Action::Exit => unsafe { PostQuitMessage(0) },
        }
    }

    fn alive(hwnd: isize) -> bool {
        unsafe { GetPropW(hwnd, TARGET_PROPERTY.as_ptr()) == std::process::id() as isize }
    }

    fn enable() {
        unsafe {
            let mut point = Point::default();
            if GetCursorPos(&mut point) == 0 {
                return;
            }
            let child = WindowFromPoint(point);
            if child == 0 {
                return;
            }
            let hwnd = GetAncestor(child, 2); // GA_ROOT
            let mut pid = 0;
            if hwnd == 0
                || hwnd == GetDesktopWindow()
                || hwnd == GetShellWindow()
                || GetWindowThreadProcessId(hwnd, &mut pid) == 0
                || pid == std::process::id()
            {
                return;
            }

            if state()
                .as_ref()
                .is_some_and(|s| s.fixed.iter().any(|w| w.hwnd == hwnd))
            {
                return;
            }
            let Some(original) = Region::new(CreateRectRgn(0, 0, 0, 0)) else {
                return;
            };
            let original = (GetWindowRgn(hwnd, original.0) != 0).then_some(original);
            if SetPropW(hwnd, TARGET_PROPERTY.as_ptr(), std::process::id() as isize) == 0 {
                fail("无法修改该窗口，请选择普通权限运行的窗口。");
                return;
            }
            let hook = SetWindowsHookExW(WH_MOUSE_LL, mouse_proc, GetModuleHandleW(null()), 0);
            let timer = if hook != 0 {
                SetTimer(0, 0, TICK_MS, 0)
            } else {
                0
            };
            let raised = timer != 0
                && (GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST == 0)
                && SetWindowPos(hwnd, -1, 0, 0, 0, 0, TOP_FLAGS) != 0;
            if let Some(s) = state().as_mut() {
                s.radius = s.config.radius;
                s.paused = false;
                s.target = Some(Target {
                    hwnd,
                    original,
                    raised,
                    timer,
                    hook,
                    anchor: None,
                    last_region: None,
                    stroke: Stroke::default(),
                });
            }
            if timer == 0 || !refresh(false) {
                disable();
                fail("无法在此窗口启用 WinHole。");
            } else {
                sync_exit_key();
            }
        }
    }

    /// 结束跟随孔，保留独立的固定孔。
    fn disable() {
        let target = if let Some(s) = state().as_mut() {
            s.wheel_remainder = 0;
            s.target.take()
        } else {
            None
        };
        let Some(t) = target else {
            return;
        };
        unsafe {
            if t.timer != 0 {
                KillTimer(0, t.timer);
            }
            if t.hook != 0 {
                UnhookWindowsHookEx(t.hook);
            }
            if alive(t.hwnd) {
                if t.last_region.is_some() {
                    restore_region(t.hwnd, t.original);
                }
                if alive(t.hwnd) && t.raised {
                    SetWindowPos(t.hwnd, -2, 0, 0, 0, 0, TOP_FLAGS);
                }
                if alive(t.hwnd) {
                    RemovePropW(t.hwnd, TARGET_PROPERTY.as_ptr());
                }
            }
        }
        sync_exit_key();
    }

    fn sync_exit_key() {
        let Some((active, registered, key)) = state().as_ref().map(|s| {
            (
                s.target.is_some() || !s.fixed.is_empty(),
                s.exit_registered,
                s.config.keys[3],
            )
        }) else {
            return;
        };
        if active == registered {
            return;
        }
        let registered = if active {
            register(HOTKEY_EXIT, key.0, key.1)
        } else {
            unsafe { UnregisterHotKey(0, HOTKEY_EXIT as i32) };
            false
        };
        if let Some(s) = state().as_mut() {
            s.exit_registered = registered;
        }
    }

    fn restore_region(hwnd: isize, original: Option<Region>) {
        if let Some(region) = original {
            region.apply(hwnd);
        } else {
            unsafe { SetWindowRgn(hwnd, 0, 1) };
        }
    }

    fn release_fixed(window: FixedWindow) {
        if alive(window.hwnd) {
            restore_region(window.hwnd, window.original);
            if alive(window.hwnd) {
                unsafe { RemovePropW(window.hwnd, TARGET_PROPERTY.as_ptr()) };
            }
        }
    }

    fn window_rect(hwnd: isize) -> Option<Rect> {
        let mut rect = Rect::default();
        (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
    }

    fn apply_fixed(window: &FixedWindow, rect: Rect) -> bool {
        unsafe {
            let Some(region) = Region::new(CreateRectRgn(
                0,
                0,
                rect.right - rect.left,
                rect.bottom - rect.top,
            )) else {
                return false;
            };
            if let Some(original) = &window.original
                && CombineRgn(region.0, region.0, original.0, RGN_AND) == 0
            {
                return false;
            }
            let rtl = GetWindowLongW(window.hwnd, GWL_EXSTYLE) & WS_EX_LAYOUTRTL != 0;
            for hole in &window.holes {
                let (x, y) = super::config::screen_to_region(
                    hole.center.x,
                    hole.center.y,
                    if rtl { rect.right } else { rect.left },
                    rect.top,
                    rtl,
                );
                let r = hole.radius;
                let shape = if hole.rectangular {
                    CreateRectRgn(x - r, y - r, x + r, y + r)
                } else {
                    CreateEllipticRgn(x - r, y - r, x + r, y + r)
                };
                let Some(shape) = Region::new(shape) else {
                    return false;
                };
                if CombineRgn(region.0, region.0, shape.0, RGN_DIFF) == 0 {
                    return false;
                }
            }
            alive(window.hwnd) && region.apply(window.hwnd)
        }
    }

    fn add_portal() {
        // 在命中测试前同步已移动窗口的区域，避免选中本应已穿透的层。
        update_fixed();
        let mut center = Point::default();
        let hwnd = unsafe {
            if GetCursorPos(&mut center) == 0 {
                return;
            }
            let child = WindowFromPoint(center);
            if child == 0 {
                return;
            }
            GetAncestor(child, 2)
        };
        let mut pid = 0;
        if unsafe {
            hwnd == 0
                || hwnd == GetDesktopWindow()
                || hwnd == GetShellWindow()
                || GetWindowThreadProcessId(hwnd, &mut pid) == 0
                || pid == std::process::id()
        } {
            return;
        }
        if state()
            .as_ref()
            .is_some_and(|s| s.target.as_ref().is_some_and(|t| t.hwnd == hwnd))
        {
            return;
        }
        let Some(rect) = window_rect(hwnd) else {
            return;
        };
        let (hole, mut fixed) = {
            let mut guard = state();
            let Some(s) = guard.as_mut() else {
                return;
            };
            s.portal_id += 1;
            (
                Portal {
                    id: s.portal_id,
                    center,
                    radius: s.radius,
                    rectangular: s.rectangular,
                },
                std::mem::take(&mut s.fixed),
            )
        };
        fixed.retain(|w| alive(w.hwnd));
        if let Some(window) = fixed.iter_mut().find(|w| w.hwnd == hwnd) {
            window.holes.push(hole);
            if apply_fixed(window, rect) {
                window.last_rect = rect;
            } else {
                window.holes.pop();
            }
        } else if let Some(original) = Region::new(unsafe { CreateRectRgn(0, 0, 0, 0) }) {
            let original = (unsafe { GetWindowRgn(hwnd, original.0) } != 0).then_some(original);
            if unsafe { SetPropW(hwnd, TARGET_PROPERTY.as_ptr(), std::process::id() as isize) } != 0
            {
                let window = FixedWindow {
                    hwnd,
                    original,
                    last_rect: rect,
                    holes: vec![hole],
                };
                if apply_fixed(&window, rect) {
                    fixed.push(window);
                } else if alive(hwnd) {
                    unsafe { RemovePropW(hwnd, TARGET_PROPERTY.as_ptr()) };
                }
            }
        }
        replace_fixed(fixed);
    }

    fn replace_fixed(fixed: Vec<FixedWindow>) {
        let empty = fixed.is_empty();
        let timer = if let Some(s) = state().as_mut() {
            s.fixed = fixed;
            s.fixed_timer
        } else {
            return;
        };
        if empty && timer != 0 {
            unsafe { KillTimer(0, timer) };
            if let Some(s) = state().as_mut() {
                s.fixed_timer = 0;
            }
        } else if !empty && timer == 0 {
            let timer = unsafe { SetTimer(0, 0, FIXED_TICK_MS, 0) };
            if timer == 0 {
                clear_fixed();
                fail("无法启动固定孔定时器，已还原窗口。");
                return;
            }
            if let Some(s) = state().as_mut() {
                s.fixed_timer = timer;
            }
        }
        sync_exit_key();
    }

    fn take_fixed() -> Vec<FixedWindow> {
        state()
            .as_mut()
            .map_or_else(Vec::new, |s| std::mem::take(&mut s.fixed))
    }

    fn clear_fixed() {
        for window in take_fixed() {
            release_fixed(window);
        }
        replace_fixed(Vec::new());
    }

    fn undo_portal() {
        let mut fixed = take_fixed();
        fixed.retain(|w| alive(w.hwnd));
        if let Some((index, _)) = fixed
            .iter()
            .enumerate()
            .max_by_key(|(_, w)| w.holes.last().map(|h| h.id))
        {
            if fixed[index].holes.len() == 1 {
                release_fixed(fixed.remove(index));
            } else {
                let window = &mut fixed[index];
                if let Some(hole) = window.holes.pop() {
                    if let Some(rect) =
                        window_rect(window.hwnd).filter(|rect| apply_fixed(window, *rect))
                    {
                        window.last_rect = rect;
                    } else {
                        window.holes.push(hole);
                    }
                }
            }
        }
        replace_fixed(fixed);
    }

    fn update_fixed() {
        let mut fixed = take_fixed();
        fixed.retain_mut(|window| {
            if !alive(window.hwnd) {
                return false;
            }
            if let Some(rect) = window_rect(window.hwnd)
                && rect != window.last_rect
                && apply_fixed(window, rect)
            {
                window.last_rect = rect;
            }
            true
        });
        replace_fixed(fixed);
    }

    fn tick() {
        refresh(false);
    }

    fn refresh(force: bool) -> bool {
        let snapshot = state().as_ref().and_then(|s| {
            s.target.as_ref().map(|t| {
                (
                    t.hwnd,
                    t.original.as_ref().map(|r| r.0),
                    t.anchor,
                    s.radius,
                    s.inverted,
                    s.rectangular,
                    s.paused,
                    s.eraser,
                )
            })
        });
        let Some((hwnd, original, anchor, radius, inverted, rectangular, paused, eraser)) =
            snapshot
        else {
            return false;
        };
        if !alive(hwnd) {
            disable();
            return false;
        }
        if eraser {
            return refresh_eraser(hwnd, original, radius, rectangular, paused);
        }
        if paused && !force {
            return true;
        }
        unsafe {
            let mut rect = Rect::default();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return false;
            }
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let center = match anchor {
                Some(center) => center,
                None => {
                    let mut point = Point::default();
                    if GetCursorPos(&mut point) == 0 {
                        return false;
                    }
                    let x = if GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_LAYOUTRTL != 0 {
                        rect.right - 1 - point.x
                    } else {
                        point.x - rect.left
                    };
                    Point {
                        x,
                        y: point.y - rect.top,
                    }
                }
            };
            let key = AppliedRegion::Follow(RegionKey {
                center,
                width,
                height,
                radius,
                inverted,
                rectangular,
            });
            if state()
                .as_ref()
                .and_then(|s| s.target.as_ref())
                .and_then(|t| t.last_region.as_ref())
                == Some(&key)
            {
                return true;
            }
            let Point { x, y } = center;
            let shape = if rectangular {
                CreateRectRgn(x - radius, y - radius, x + radius, y + radius)
            } else {
                CreateEllipticRgn(x - radius, y - radius, x + radius, y + radius)
            };
            let Some(shape) = Region::new(shape) else {
                return false;
            };
            let Some(region) = Region::new(CreateRectRgn(0, 0, width, height)) else {
                return false;
            };
            if let Some(original) = original
                && CombineRgn(region.0, region.0, original, RGN_AND) == 0
            {
                return false;
            }
            if CombineRgn(
                region.0,
                region.0,
                shape.0,
                if inverted { RGN_AND } else { RGN_DIFF },
            ) == 0
                || !alive(hwnd)
                || !region.apply(hwnd)
            {
                return false;
            }
            if let Some(t) = state().as_mut().and_then(|s| s.target.as_mut()) {
                t.last_region = Some(key);
            }
            true
        }
    }

    fn refresh_eraser(
        hwnd: isize,
        original: Option<isize>,
        radius: i32,
        rectangular: bool,
        paused: bool,
    ) -> bool {
        let Some(rect) = window_rect(hwnd) else {
            return false;
        };
        let mut cursor = Point::default();
        let brush = unsafe {
            if !paused
                && GetAsyncKeyState(VK_LSHIFT) < 0
                && GetCursorPos(&mut cursor) != 0
                && (rect.left..rect.right).contains(&cursor.x)
                && (rect.top..rect.bottom).contains(&cursor.y)
            {
                let rtl = GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_LAYOUTRTL != 0;
                let (x, y) = screen_to_region(
                    cursor.x,
                    cursor.y,
                    if rtl { rect.right } else { rect.left },
                    rect.top,
                    rtl,
                );
                Some(Mark {
                    x,
                    y,
                    radius,
                    rectangular,
                })
            } else {
                None
            }
        };
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let key = {
            let mut guard = state();
            let Some(t) = guard.as_mut().and_then(|s| s.target.as_mut()) else {
                return false;
            };
            let marks = t.stroke.update(Instant::now(), brush);
            // 窗口已恢复时，尺寸变化无需再次应用区域。
            let (width, height) = if marks.is_empty() {
                (0, 0)
            } else {
                (width, height)
            };
            if marks.is_empty() && t.last_region.is_none() {
                return true;
            }
            let key = AppliedRegion::Eraser {
                width,
                height,
                marks,
            };
            if t.last_region.as_ref() == Some(&key) {
                return true;
            }
            key
        };
        let AppliedRegion::Eraser { marks, .. } = &key else {
            unreachable!();
        };
        let applied = unsafe {
            if marks.is_empty() && original.is_none() {
                alive(hwnd) && SetWindowRgn(hwnd, 0, 1) != 0
            } else {
                let Some(region) = Region::new(CreateRectRgn(0, 0, width, height)) else {
                    return false;
                };
                if let Some(original) = original {
                    let mode = if marks.is_empty() { RGN_COPY } else { RGN_AND };
                    if CombineRgn(region.0, original, region.0, mode) == 0 {
                        return false;
                    }
                }
                for &Mark {
                    x,
                    y,
                    radius,
                    rectangular,
                } in marks
                {
                    let shape = if rectangular {
                        CreateRectRgn(x - radius, y - radius, x + radius, y + radius)
                    } else {
                        CreateEllipticRgn(x - radius, y - radius, x + radius, y + radius)
                    };
                    let Some(shape) = Region::new(shape) else {
                        return false;
                    };
                    if CombineRgn(region.0, region.0, shape.0, RGN_DIFF) == 0 {
                        return false;
                    }
                }
                alive(hwnd) && region.apply(hwnd)
            }
        };
        if applied && let Some(t) = state().as_mut().and_then(|s| s.target.as_mut()) {
            t.last_region = Some(key);
        }
        applied
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code == 0 && wparam == WM_MOUSEWHEEL {
            let event = unsafe { &*(lparam as *const MouseHook) };
            if live::over_preview(event.point) {
                return unsafe { CallNextHookEx(0, code, wparam, lparam) };
            }
            let delta = (event.mouse_data >> 16) as i16;
            if let Some(s) = state().as_mut().filter(|s| s.target.is_some() && !s.paused) {
                s.radius = resize(s.radius, s.config.step, &mut s.wheel_remainder, delta);
            }
        }
        unsafe { CallNextHookEx(0, code, wparam, lparam) }
    }

    fn fail(message: &str) {
        let text = wide(message);
        let caption = wide("WinHole");
        unsafe { MessageBoxW(0, text.as_ptr(), caption.as_ptr(), 0x10) };
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain([0]).collect()
    }
}
