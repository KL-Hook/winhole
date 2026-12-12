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
    pub const MAX_RADIUS: i32 = 8192;

    #[derive(Debug, PartialEq, Eq)]
    pub struct Config {
        pub keys: [u32; 4],
        pub radius: i32,
        pub step: i32,
    }

    impl Default for Config {
        fn default() -> Self {
            Self {
                keys: [0x70, 0x71, 0x72, 0x1B],
                radius: 105,
                step: 25,
            }
        }
    }

    impl Config {
        pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
            let mut args = args.into_iter();
            let mut config = Self::default();
            while let Some(option) = args.next() {
                let value = args
                    .next()
                    .ok_or_else(|| format!("{option} 缺少参数值。"))?;
                match option.as_str() {
                    "--toggle" | "--invert" | "--pause" | "--exit" => {
                        let slot = match option.as_str() {
                            "--toggle" => 0,
                            "--invert" => 1,
                            "--pause" => 2,
                            _ => 3,
                        };
                        config.keys[slot] = hotkey(&value).ok_or_else(|| {
                            format!("{option} 的键值无效，请使用 F1–F24 或 Esc。")
                        })?;
                    }
                    "--radius" | "--step" => {
                        let number = value
                            .parse::<i32>()
                            .ok()
                            .filter(|n| (1..=MAX_RADIUS).contains(n))
                            .ok_or_else(|| format!("{option} 必须是 1–{MAX_RADIUS} 的整数。"))?;
                        if option == "--radius" {
                            config.radius = number;
                        } else {
                            config.step = number;
                        }
                    }
                    _ => return Err(format!("不支持的启动参数：{option}")),
                }
            }
            if (1..config.keys.len()).any(|i| config.keys[..i].contains(&config.keys[i])) {
                return Err("四个快捷键不能重复。".into());
            }
            Ok(config)
        }
    }

    fn hotkey(value: &str) -> Option<u32> {
        match value.trim().to_ascii_uppercase().as_str() {
            "ESC" | "ESCAPE" => Some(0x1B),
            name => {
                let n = name.strip_prefix('F')?.parse::<u8>().ok()?;
                (1..=24).contains(&n).then(|| 0x6F + u32::from(n))
            }
        }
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
                    keys: [0x87, 0x74, 0x75, 0x1B],
                    radius: 140,
                    step: 10
                })
            );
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
    const VK_F4: u32 = 0x73;
    // F4 优先作为穿透键；若用户已把 F4 分配给原有动作，则改用 Ctrl+F4。
    const MOD_CONTROL: u32 = 2;
    const MOD_SHIFT: u32 = 4;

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
    }

    // 低级鼠标回调与窗口消息都在当前线程分发；不要跨 Win32 调用持锁。
    static STATE: Mutex<Option<State>> = Mutex::new(None);
    fn state() -> MutexGuard<'static, Option<State>> {
        STATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn run() -> i32 {
        let config = match Config::parse(
            std::env::args_os()
                .skip(1)
                .map(|arg| arg.to_string_lossy().into_owned()),
        ) {
            Ok(config) => config,
            Err(message) => {
                fail(&message);
                return 1;
            }
        };
        let name = wide("Local\\WinHole.SingleInstance");
        let instance = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        let error = unsafe { GetLastError() };
        if instance == 0 {
            fail("无法建立单实例锁。");
            return 1;
        }
        let _instance = Instance(instance);
        if error == 183 {
            return 0;
        } // ERROR_ALREADY_EXISTS

        unsafe {
            // 同时避免 GetWindowRect 的 DPI 虚拟化和跨屏时光标与窗口坐标不一致。
            if SetThreadDpiAwarenessContext(-4) == 0 {
                SetThreadDpiAwarenessContext(-3);
            }
        }
        let keys = config.keys;
        *state() = Some(State {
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
        });
        let Some(tray) = Tray::new() else {
            fail("无法创建 WinHole 托盘窗口。");
            return 1;
        };
        for (i, vk) in keys[..3].iter().enumerate() {
            if unsafe { RegisterHotKey(0, i as i32 + 1, MOD_NOREPEAT, *vk) } == 0 {
                unregister_keys(i);
                fail("无法注册快捷键，请检查是否被其他程序占用。F12 由 Windows 保留。");
                return 1;
            }
        }
        let portal_modifier = if keys.contains(&VK_F4) || !register(HOTKEY_PORTAL, 0, VK_F4) {
            if register(HOTKEY_PORTAL, MOD_CONTROL, VK_F4) {
                Some(MOD_CONTROL)
            } else {
                None
            }
        } else {
            Some(0)
        };
        if let Some(modifier) = portal_modifier {
            if !register(HOTKEY_UNDO, modifier | MOD_SHIFT, VK_F4) {
                fail("撤销快捷键不可用，请从托盘清除固定孔。");
            }
        } else {
            fail("F4 和 Ctrl+F4 均不可用，无法使用固定穿透。");
        }
        let mut msg = Msg::default();
        let result = loop {
            let result = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
            if result <= 0 {
                break result;
            }
            match msg.message {
                WM_HOTKEY if msg.hwnd == 0 => handle_hotkey(msg.wparam),
                WM_TIMER if msg.hwnd == 0 => {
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
                )
            });
            if let Some((rectangular, locked, active, fixed, eraser)) = status {
                tray.set_status(rectangular, locked, active, fixed, eraser);
            }
        };
        disable();
        clear_fixed();
        unregister_keys(HOTKEY_UNDO);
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
            HOTKEY_EXIT => {
                if state().as_ref().is_some_and(|s| s.exit_registered) {
                    unsafe { PostQuitMessage(0) };
                }
            }
            HOTKEY_PORTAL => add_portal(),
            HOTKEY_UNDO => undo_portal(),
            _ => {}
        }
    }

    pub(super) fn tray_action(action: Action) {
        match action {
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
            register(HOTKEY_EXIT, 0, key)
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
            let delta = unsafe { (*(lparam as *const MouseHook)).mouse_data >> 16 } as i16;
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
