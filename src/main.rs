//! Ctrl+Q 开一层跟随孔，加 1 开两层，再加 2 开三层；加 E 切换整窗穿透。
//! 滚轮调整半径。右键托盘图标开启虚拟窗口。
//! F4 在光标屏幕位置固定开孔，再按一次穿透下一层；Shift+F4 撤销最近一次。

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
mod geometry {
    pub(super) const MAX_RADIUS: i32 = 8192;

    #[cfg(windows)]
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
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

#[cfg(windows)]
mod win {
    use super::{
        geometry::resize,
        tray::{Action, Tray},
    };
    const RADIUS: i32 = 105;
    use std::{
        ptr::null,
        sync::{Mutex, MutexGuard},
    };

    const TICK_MS: u32 = 16;
    const WM_HOTKEY: u32 = 0x0312;
    const WM_TIMER: u32 = 0x0113;
    const WM_MOUSEWHEEL: usize = 0x020A;
    const MOD_NOREPEAT: u32 = 0x4000;
    const WH_MOUSE_LL: i32 = 14;
    const RGN_AND: i32 = 1;
    const RGN_DIFF: i32 = 4;
    const GA_ROOT: u32 = 2;
    const GW_OWNER: u32 = 4;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: i32 = 0x0000_0008;
    const WS_EX_LAYOUTRTL: i32 = 0x0040_0000;
    const TOP_FLAGS: u32 = 0x0013; // NOSIZE | NOMOVE | NOACTIVATE
    const FIXED_TICK_MS: u32 = 40;
    const TARGET_PROPERTY: &[u16] = &[
        87, 105, 110, 72, 111, 108, 101, 46, 84, 97, 114, 103, 101, 116, 0,
    ];
    const HOTKEY_EXIT: usize = 3;
    const HOTKEY_PORTAL: usize = 4;
    const HOTKEY_UNDO: usize = 5;
    use super::geometry::Point;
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

    #[repr(C)]
    struct KeyboardHook {
        vk: u32,
        scan: u32,
        flags: u32,
        time: u32,
        extra: usize,
    }

    #[repr(C)]
    struct LastInputInfo {
        size: u32,
        time: u32,
    }

    #[repr(C)]
    struct MonitorInfo {
        size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(exit_code: i32);
        fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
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
        fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
        fn EnumWindows(
            callback: unsafe extern "system" fn(isize, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetClassNameW(hwnd: isize, name: *mut u16, count: i32) -> i32;
        fn GetForegroundWindow() -> isize;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, command: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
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
        fn GetCurrentThreadId() -> u32;
        fn GetTickCount() -> u32;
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

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct RegionKey {
        center: Option<Point>,
        width: i32,
        height: i32,
        radius: i32,
    }

    struct FollowWindow {
        hwnd: isize,
        original: Option<Region>,
        backdrop: Backdrop,
        last_region: Option<RegionKey>,
    }

    struct Target {
        window: FollowWindow,
        layers: Vec<FollowWindow>,
        center: Option<Point>,
        held: bool,
        added_styles: i32,
        raised: bool,
        timer: usize,
        hook: isize,
    }

    #[derive(Clone, Copy)]
    struct Portal {
        id: u64,
        center: Point,
        radius: i32,
    }

    struct FixedWindow {
        hwnd: isize,
        original: Option<Region>,
        backdrop: Backdrop,
        last_rect: Rect,
        holes: Vec<Portal>,
    }

    struct State {
        fixed: Vec<FixedWindow>,
        fixed_timer: usize,
        portal_id: u64,
        exit_registered: bool,
        target: Option<Target>,
        radius: i32,
        wheel_remainder: i32,
        virtual_windows: Vec<VirtualWindow>,
        idle_timeout_secs: u32,
        idle_mode: u8,
        auto_window_mode: bool,
        idle_protected: bool,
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

    fn start_virtual(target: isize) -> Option<VirtualWindow> {
        unsafe {
            if target != 0 && !eligible(target) {
                return None;
            }
            let frame = super::tray::create_frame();
            if frame == 0 {
                return None;
            }
            let mut session = VirtualWindow {
                frame,
                target: 0,
                placement: Placement::default(),
                last: None,
            };
            if target != 0 && session.bind(target).is_err() {
                return None;
            }
            if SetTimer(frame, 1, 40, 0) == 0 {
                return None;
            }
            ShowWindow(frame, 5);
            Some(session)
        }
    }

    impl VirtualWindow {
        fn bind(&mut self, hwnd: isize) -> Result<(), &'static str> {
            unsafe {
                self.placement.length = size_of::<Placement>() as u32;
                if GetWindowPlacement(hwnd, &mut self.placement) == 0
                    || SetPropW(hwnd, virtual_property().as_ptr(), self.frame) == 0
                {
                    return Err("无法绑定窗口，请选择同权限的普通应用。");
                }
                self.target = hwnd;
                if IsZoomed(hwnd) != 0 {
                    ShowWindow(hwnd, 9);
                }
                Ok(())
            }
        }

        fn sync(&mut self) -> Result<(), &'static str> {
            unsafe {
                let fg = GetForegroundWindow();
                if self.target == 0 {
                    if !eligible(fg) {
                        return Ok(());
                    }
                    self.bind(fg)?;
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
        let session = state().as_mut().and_then(|s| {
            let index = s.virtual_windows.iter().position(|v| v.frame == frame)?;
            Some(s.virtual_windows.remove(index))
        });
        let Some(mut session) = session else {
            return;
        };
        if let Err(error) = session.sync() {
            drop(session);
            if !error.is_empty() {
                fail(error);
            }
            return;
        }
        if let Some(s) = state().as_mut() {
            s.virtual_windows.push(session);
        }
    }

    fn idle_milliseconds() -> Option<u32> {
        let mut info = LastInputInfo {
            size: size_of::<LastInputInfo>() as u32,
            time: 0,
        };
        unsafe {
            (GetLastInputInfo(&mut info) != 0).then(|| GetTickCount().wrapping_sub(info.time))
        }
    }

    fn work_area(hwnd: isize) -> Option<Rect> {
        let mut info = MonitorInfo {
            size: size_of::<MonitorInfo>() as u32,
            monitor: Rect::default(),
            work: Rect::default(),
            flags: 0,
        };
        unsafe {
            let monitor = MonitorFromWindow(hwnd, 2);
            (monitor != 0 && GetMonitorInfoW(monitor, &mut info) != 0).then_some(info.work)
        }
    }

    fn large_window(hwnd: isize) -> bool {
        let (Some(window), Some(work)) = (window_rect(hwnd), work_area(hwnd)) else {
            return false;
        };
        let window_area =
            i64::from(window.right - window.left) * i64::from(window.bottom - window.top);
        let work_area = i64::from(work.right - work.left) * i64::from(work.bottom - work.top);
        work_area > 0 && window_area * 5 > work_area * 4
    }

    unsafe extern "system" fn collect_window(hwnd: isize, data: isize) -> i32 {
        let request = unsafe { &mut *(data as *mut (bool, Vec<isize>)) };
        if (request.0 || large_window(hwnd)) && eligible(hwnd) {
            request.1.push(hwnd);
        }
        1
    }

    fn virtualize_windows(all: bool) {
        let mut request = (all, Vec::new());
        unsafe {
            EnumWindows(
                collect_window,
                &mut request as *mut (bool, Vec<isize>) as isize,
            )
        };
        let windows = request.1;
        if windows.is_empty() {
            return;
        }
        disable();
        clear_fixed();
        for hwnd in windows {
            if let Some(session) = start_virtual(hwnd)
                && let Some(s) = state().as_mut()
            {
                s.virtual_windows.push(session);
            }
        }
    }

    fn protection_tick() {
        let Some((auto, timeout_secs, idle_mode, already_protected)) = state().as_ref().map(|s| {
            (
                s.auto_window_mode,
                s.idle_timeout_secs,
                s.idle_mode,
                s.idle_protected,
            )
        }) else {
            return;
        };
        if auto {
            virtualize_windows(false);
        }
        if idle_mode == 0 || timeout_secs == 0 {
            if let Some(s) = state().as_mut() {
                s.idle_protected = false;
            }
            return;
        }
        let timeout_ms = timeout_secs.saturating_mul(1000);
        let Some(elapsed) = idle_milliseconds() else {
            return;
        };
        if elapsed < timeout_ms {
            if let Some(s) = state().as_mut() {
                s.idle_protected = false;
            }
            return;
        }
        if already_protected {
            return;
        }
        if let Some(s) = state().as_mut() {
            s.idle_protected = true;
        }
        CHORD.with(|chord| *chord.borrow_mut() = Chord::default());
        virtualize_windows(idle_mode == 2);
    }

    pub(super) fn close_frame_instance(frame: isize) {
        let session = state().as_mut().and_then(|s| {
            let index = s.virtual_windows.iter().position(|v| v.frame == frame)?;
            Some(s.virtual_windows.remove(index))
        });
        drop(session);
    }

    pub(super) fn close_frame() {
        let sessions = state()
            .as_mut()
            .map(|s| std::mem::take(&mut s.virtual_windows));
        drop(sessions);
    }
    fn eligible(hwnd: isize) -> bool {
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
                || GetWindow(hwnd, 4) != 0
                || GetPropW(hwnd, virtual_property().as_ptr()) != 0
                || alive(hwnd)
            {
                return false;
            }
            MonitorFromWindow(hwnd, 0) != 0
        }
    }
    // 低级鼠标回调与窗口消息都在当前线程分发；不要跨 Win32 调用持锁。
    static STATE: Mutex<Option<State>> = Mutex::new(None);
    fn state() -> MutexGuard<'static, Option<State>> {
        STATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    const MOD_SHIFT: u32 = 4;
    const WH_KEYBOARD_LL: i32 = 13;
    const WM_CHORD: u32 = 0x8001;
    const VK_Q: u32 = 0x51;
    const VK_CONTROL: i32 = 0x11;
    const VK_CONTROL_LEFT: u32 = 0xa2;
    const VK_CONTROL_RIGHT: u32 = 0xa3;
    const KEY_UP: u32 = 0x80;
    const CHORD_WHOLE: usize = 4;

    #[derive(Default)]
    struct Chord {
        action: usize,
        captured: u8,
    }

    thread_local! {
        static CHORD: std::cell::RefCell<Chord> = std::cell::RefCell::new(Chord::default());
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code == 0 {
            let key = unsafe { &*(lparam as *const KeyboardHook) };
            let released = key.flags & KEY_UP != 0;
            let bit = match key.vk {
                VK_Q => 1,
                0x31 => 2,
                0x32 => 4,
                0x45 => 8,
                _ => 0,
            };
            let (consume, action) = CHORD.with(|chord| {
                let mut chord = chord.borrow_mut();
                if released {
                    let consume = chord.captured & bit != 0;
                    chord.captured &= !bit;
                    let action = if (key.vk == VK_Q && consume)
                        || matches!(key.vk, VK_CONTROL_LEFT | VK_CONTROL_RIGHT)
                    {
                        std::mem::take(&mut chord.action)
                    } else {
                        0
                    };
                    return (consume, action);
                }
                if chord.captured & bit != 0 {
                    return (true, 0);
                }
                match key.vk {
                    VK_Q if unsafe { GetAsyncKeyState(VK_CONTROL) } < 0 => chord.action = 1,
                    0x31 if chord.action != 0 => chord.action = chord.action.max(2),
                    0x32 if chord.action >= 2 => chord.action = chord.action.max(3),
                    0x45 if chord.action != 0 => chord.action = CHORD_WHOLE,
                    _ => return (false, 0),
                }
                chord.captured |= bit;
                (true, 0)
            });
            if action != 0 {
                // 在消息循环里修改窗口，不阻塞键盘钩子。
                unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_CHORD, action, 0) };
            }
            if consume {
                return 1;
            }
        }
        unsafe { CallNextHookEx(0, code, wparam, lparam) }
    }
    const VK_F4: u32 = 0x73;
    const VK_ESCAPE: u32 = 0x1b;
    const VK_RETURN: i32 = 0x0d;

    pub(super) fn run() -> i32 {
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
        }
        unsafe {
            // 同时避免 GetWindowRect 的 DPI 虚拟化和跨屏时光标与窗口坐标不一致。
            if SetThreadDpiAwarenessContext(-4) == 0 {
                SetThreadDpiAwarenessContext(-3);
            }
        }
        let settings_dir =
            std::env::var_os("APPDATA").map(|dir| std::path::PathBuf::from(dir).join("WinHole"));
        let initial_radius = settings_dir
            .as_ref()
            .and_then(|dir| std::fs::read_to_string(dir.join("radius.txt")).ok())
            .and_then(|text| text.trim().parse::<i32>().ok())
            .filter(|r| (1..=super::geometry::MAX_RADIUS).contains(r))
            .unwrap_or(RADIUS);
        *state() = Some(State {
            fixed: Vec::new(),
            fixed_timer: 0,
            portal_id: 0,
            exit_registered: false,
            target: None,
            radius: initial_radius,
            wheel_remainder: 0,
            virtual_windows: Vec::new(),
            idle_timeout_secs: 60,
            idle_mode: 1,
            auto_window_mode: false,
            idle_protected: false,
        });
        let Some(tray) = Tray::new() else {
            fail("无法创建 WinHole 托盘窗口。");
            return 1;
        };
        let keys = [(HOTKEY_PORTAL, 0, VK_F4), (HOTKEY_UNDO, MOD_SHIFT, VK_F4)];
        for (id, mods, key) in keys {
            if !register(id, mods, key) {
                fail("无法注册快捷键，请检查按键是否被其他程序占用。");
                return 1;
            }
        }
        let keyboard = unsafe {
            SetWindowsHookExW(WH_KEYBOARD_LL, keyboard_proc, GetModuleHandleW(null()), 0)
        };
        if keyboard == 0 {
            fail("无法启用 Ctrl+Q 组合快捷键。");
            return 1;
        }
        let protection_timer = unsafe { SetTimer(0, 0, 250, 0) };
        if protection_timer == 0 {
            fail("无法启动窗口保护定时器。");
            return 1;
        }
        let mut msg = Msg::default();
        let result = loop {
            let result = unsafe { GetMessageW(&mut msg, 0, 0, 0) };
            if result <= 0 {
                break result;
            }
            match msg.message {
                WM_HOTKEY if msg.hwnd == 0 => handle_hotkey(msg.wparam),
                WM_CHORD if msg.hwnd == 0 => handle_chord(msg.wparam),
                WM_TIMER if msg.hwnd == 0 && msg.wparam == protection_timer => protection_tick(),
                WM_TIMER if msg.hwnd == 0 => {
                    let timers = state()
                        .as_ref()
                        .map(|s| (s.target.as_ref().map(|t| t.timer), s.fixed_timer));
                    if let Some((following, fixed)) = timers {
                        if following == Some(msg.wparam) {
                            refresh();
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
                    !s.fixed.is_empty(),
                    !s.virtual_windows.is_empty(),
                    s.idle_timeout_secs,
                    s.auto_window_mode,
                    s.idle_mode,
                )
            });
            if let Some((fixed, active, timeout, auto, idle_mode)) = status {
                tray.set_status(fixed, active, timeout, auto, idle_mode);
            }
        };
        unsafe {
            UnhookWindowsHookEx(keyboard);
            KillTimer(0, protection_timer);
        }
        close_frame();
        disable();
        clear_fixed();
        for (id, _, _) in keys {
            unsafe {
                UnregisterHotKey(0, id as i32);
            }
        }
        let radius = state().as_ref().map(|s| s.radius);
        if let (Some(dir), Some(radius)) = (settings_dir, radius.filter(|&r| r != initial_radius))
            && let Err(error) = std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(dir.join("radius.txt"), radius.to_string()))
        {
            fail(&format!("无法保存孔洞大小：{error}"));
        }
        i32::from(result < 0)
    }

    fn register(id: usize, modifiers: u32, key: u32) -> bool {
        unsafe { RegisterHotKey(0, id as i32, modifiers | MOD_NOREPEAT, key) != 0 }
    }

    fn handle_chord(action: usize) {
        let was_whole = state()
            .as_ref()
            .is_some_and(|s| s.target.as_ref().is_some_and(|t| t.timer == 0));
        disable();
        if action == CHORD_WHOLE {
            if !was_whole {
                enable(true, 1);
            }
            return;
        }
        let mut depth = 0;
        while depth < action {
            enable(false, action - depth);
            let current = state()
                .as_ref()
                .and_then(|s| s.target.as_ref())
                .map_or(0, |t| 1 + t.layers.len());
            if current <= depth {
                break;
            }
            depth = current;
        }
    }

    fn handle_hotkey(id: usize) {
        match id {
            HOTKEY_EXIT => {
                if state().as_ref().is_some_and(|s| s.exit_registered) {
                    disable();
                    clear_fixed();
                }
            }
            HOTKEY_PORTAL => add_portal(),
            HOTKEY_UNDO => undo_portal(),
            _ => {}
        }
    }

    pub(super) fn tray_action(action: Action) {
        match action {
            Action::ToggleVirtual => {
                if state()
                    .as_ref()
                    .is_some_and(|s| !s.virtual_windows.is_empty())
                {
                    close_frame();
                } else if let Some(session) = start_virtual(0) {
                    if let Some(s) = state().as_mut() {
                        s.virtual_windows.push(session);
                    }
                } else {
                    fail("无法创建虚拟窗口。");
                }
            }
            Action::ClearPortals => clear_fixed(),
            Action::ToggleAutoWindowMode => {
                if let Some(s) = state().as_mut() {
                    s.auto_window_mode = !s.auto_window_mode;
                }
            }
            Action::SetIdleTimeout(seconds) => {
                if let Some(s) = state().as_mut() {
                    s.idle_timeout_secs = seconds;
                    s.idle_protected = false;
                }
            }
            Action::SetIdleMode(mode) => {
                if let Some(s) = state().as_mut() {
                    s.idle_mode = mode;
                    s.idle_protected = false;
                }
            }
            Action::Exit => unsafe { PostQuitMessage(0) },
        }
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(hwnd: isize, attribute: u32, data: *mut i32, size: u32) -> i32;
        fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, data: *const i32, size: u32) -> i32;
    }

    const SYSTEM_BACKDROP_TYPE: u32 = 38;
    const BACKDROP_NONE: i32 = 1;

    #[derive(Default)]
    struct Backdrop {
        material: Option<i32>,
    }

    fn suspend_backdrop(hwnd: isize, following: bool) -> Backdrop {
        let mut class = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) } as usize;
        let explorer = class[..len]
            .iter()
            .copied()
            .eq("CabinetWClass".encode_utf16());
        if explorer && !following {
            return Backdrop::default();
        }
        let mut value = 0;
        let changed = unsafe {
            DwmGetWindowAttribute(hwnd, SYSTEM_BACKDROP_TYPE, &mut value, 4) >= 0
                && value != BACKDROP_NONE
                && DwmSetWindowAttribute(hwnd, SYSTEM_BACKDROP_TYPE, &BACKDROP_NONE, 4) >= 0
        };
        Backdrop {
            material: changed.then_some(value),
        }
    }

    fn restore_backdrop(hwnd: isize, previous: Backdrop) {
        if let Some(value) = previous.material
            && alive(hwnd)
        {
            unsafe {
                DwmSetWindowAttribute(hwnd, SYSTEM_BACKDROP_TYPE, &value, 4);
            }
        }
    }

    fn alive(hwnd: isize) -> bool {
        unsafe { GetPropW(hwnd, TARGET_PROPERTY.as_ptr()) == std::process::id() as isize }
    }

    const WS_EX_LAYERED: i32 = 0x80000;

    const WS_EX_TRANSPARENT: i32 = 0x20;

    fn remove_layer(hwnd: isize, added: i32) {
        if alive(hwnd) {
            unsafe {
                let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                SetWindowLongW(hwnd, GWL_EXSTYLE, style & !added);
            }
        }
    }

    fn prepare_layer(hwnd: isize) -> i32 {
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
            // 不覆盖应用自己的分层属性。
            if style & WS_EX_LAYERED != 0 || !alive(hwnd) {
                return 0;
            }
            let required = WS_EX_LAYERED | WS_EX_TRANSPARENT;
            let added = required & !style;
            SetWindowLongW(hwnd, GWL_EXSTYLE, style | required);
            if GetWindowLongW(hwnd, GWL_EXSTYLE) & required != required
                || SetLayeredWindowAttributes(hwnd, 0, 0, 2) == 0
            {
                remove_layer(hwnd, added);
                return 0;
            }
            added
        }
    }

    fn enable(whole_window: bool, remaining: usize) {
        unsafe {
            let mut point = Point::default();
            if !whole_window && state().as_ref().is_some_and(|s| s.target.is_some()) {
                if !refresh() {
                    return;
                }
                let Some(center) = state().as_ref().and_then(|s| s.target.as_ref()?.center) else {
                    return;
                };
                point = center;
            } else if GetCursorPos(&mut point) == 0 {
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

            let extending = state().as_ref().is_some_and(|s| s.target.is_some());
            if alive(hwnd) {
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
            if whole_window {
                let added_styles = prepare_layer(hwnd);
                if added_styles == 0 {
                    RemovePropW(hwnd, TARGET_PROPERTY.as_ptr());
                    fail("无法启用整窗穿透：窗口已有分层效果或系统拒绝设置透明度。");
                    return;
                }
                if let Some(s) = state().as_mut() {
                    s.target = Some(Target {
                        window: FollowWindow {
                            hwnd,
                            original,
                            backdrop: Backdrop::default(),
                            last_region: None,
                        },
                        layers: Vec::new(),
                        center: None,
                        held: false,
                        added_styles,
                        raised: false,
                        timer: 0,
                        hook: 0,
                    });
                }
                sync_exit_key();
                return;
            }
            let hook = if extending {
                0
            } else {
                SetWindowsHookExW(WH_MOUSE_LL, mouse_proc, GetModuleHandleW(null()), 0)
            };
            let timer = if hook != 0 {
                SetTimer(0, 0, TICK_MS, 0)
            } else {
                0
            };
            let raised = timer != 0
                && (GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST == 0)
                && SetWindowPos(hwnd, -1, 0, 0, 0, 0, TOP_FLAGS) != 0;
            let backdrop = suspend_backdrop(hwnd, true);
            let mut owners = Vec::new();
            let mut owner = GetWindow(hwnd, GW_OWNER);
            while owners.len() + 1 < remaining
                && (extending || timer != 0)
                && owner != 0
                && owner != hwnd
            {
                let mut owner_pid = 0;
                if GetWindowThreadProcessId(owner, &mut owner_pid) == 0
                    || owner_pid != pid
                    || alive(owner)
                {
                    break;
                }
                let Some(original) = Region::new(CreateRectRgn(0, 0, 0, 0)) else {
                    break;
                };
                let original = (GetWindowRgn(owner, original.0) != 0).then_some(original);
                if SetPropW(owner, TARGET_PROPERTY.as_ptr(), std::process::id() as isize) == 0 {
                    break;
                }
                owners.push(FollowWindow {
                    hwnd: owner,
                    original,
                    backdrop: suspend_backdrop(owner, true),
                    last_region: None,
                });
                owner = GetWindow(owner, GW_OWNER);
            }
            let window = FollowWindow {
                hwnd,
                original,
                backdrop,
                last_region: None,
            };
            if extending {
                if let Some(t) = state().as_mut().and_then(|s| s.target.as_mut()) {
                    t.layers.push(window);
                    t.layers.extend(owners);
                }
                refresh();
                return;
            }
            if let Some(s) = state().as_mut() {
                s.target = Some(Target {
                    window,
                    layers: owners,
                    center: None,
                    held: false,
                    added_styles: 0,
                    raised,
                    timer,
                    hook,
                });
            }
            if timer == 0 || !refresh() {
                disable();
                fail("无法在此窗口启用 WinHole。");
            } else {
                sync_exit_key();
            }
        }
    }

    /// 结束整窗穿透或跟随孔，保留独立的固定孔。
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
            for (index, window) in std::iter::once(t.window).chain(t.layers).enumerate() {
                let hwnd = window.hwnd;
                if !alive(hwnd) {
                    continue;
                }
                if window.last_region.is_some() {
                    restore_region(hwnd, window.original);
                }
                if index == 0 && t.added_styles != 0 {
                    remove_layer(hwnd, t.added_styles);
                }
                restore_backdrop(hwnd, window.backdrop);
                if index == 0 && alive(hwnd) && t.raised {
                    SetWindowPos(hwnd, -2, 0, 0, 0, 0, TOP_FLAGS);
                }
                if alive(hwnd) {
                    RemovePropW(hwnd, TARGET_PROPERTY.as_ptr());
                }
            }
        }
        sync_exit_key();
    }

    fn sync_exit_key() {
        let Some((active, registered)) = state()
            .as_ref()
            .map(|s| (s.target.is_some() || !s.fixed.is_empty(), s.exit_registered))
        else {
            return;
        };
        if active == registered {
            return;
        }
        let registered = if active {
            let registered = register(HOTKEY_EXIT, 0, VK_ESCAPE);
            if !registered {
                fail("无法注册恢复快捷键，可从托盘退出 WinHole 来恢复窗口。");
            }
            registered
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
            restore_backdrop(window.hwnd, window.backdrop);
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
                let (x, y) = super::geometry::screen_to_region(
                    hole.center.x,
                    hole.center.y,
                    if rtl { rect.right } else { rect.left },
                    rect.top,
                    rtl,
                );
                let r = hole.radius;
                let shape = CreateEllipticRgn(x - r, y - r, x + r, y + r);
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
        if state().as_ref().is_some_and(|s| {
            s.target
                .as_ref()
                .is_some_and(|t| t.window.hwnd == hwnd || t.layers.iter().any(|w| w.hwnd == hwnd))
        }) {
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
                    backdrop: suspend_backdrop(hwnd, false),
                    last_rect: rect,
                    holes: vec![hole],
                };
                if apply_fixed(&window, rect) {
                    fixed.push(window);
                } else if alive(hwnd) {
                    restore_backdrop(hwnd, window.backdrop);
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

    fn refresh() -> bool {
        let Some((primary, radius)) = state()
            .as_ref()
            .and_then(|s| s.target.as_ref().map(|t| (t.window.hwnd, s.radius)))
        else {
            return false;
        };
        if !alive(primary) {
            disable();
            return false;
        }
        let held = unsafe { GetAsyncKeyState(VK_RETURN) } < 0;
        let mut point = Point::default();
        if unsafe { GetCursorPos(&mut point) } == 0 {
            return false;
        }
        let windows: Vec<_> = {
            let mut guard = state();
            let Some(t) = guard.as_mut().and_then(|s| s.target.as_mut()) else {
                return false;
            };
            if held && t.held {
                point = t.center.unwrap_or(point);
            }
            t.held = held;
            t.center = Some(point);
            std::iter::once(&t.window)
                .chain(&t.layers)
                .map(|w| (w.hwnd, w.original.as_ref().map(|r| r.0), w.last_region))
                .collect()
        };
        for (hwnd, original, previous) in windows {
            let Some(key) = update_follow_window(hwnd, original, previous, point, radius) else {
                if hwnd == primary {
                    return false;
                }
                continue;
            };
            if previous != Some(key)
                && let Some(t) = state().as_mut().and_then(|s| s.target.as_mut())
                && let Some(window) = std::iter::once(&mut t.window)
                    .chain(&mut t.layers)
                    .find(|w| w.hwnd == hwnd)
            {
                window.last_region = Some(key);
            }
        }
        true
    }

    fn update_follow_window(
        hwnd: isize,
        original: Option<isize>,
        previous: Option<RegionKey>,
        point: Point,
        radius: i32,
    ) -> Option<RegionKey> {
        if !alive(hwnd) {
            return None;
        }
        let rect = window_rect(hwnd)?;
        unsafe {
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let rtl = GetWindowLongW(hwnd, GWL_EXSTYLE) & WS_EX_LAYOUTRTL != 0;
            let (x, y) = super::geometry::screen_to_region(
                point.x,
                point.y,
                if rtl { rect.right } else { rect.left },
                rect.top,
                rtl,
            );
            let center =
                (x + radius > 0 && x - radius < width && y + radius > 0 && y - radius < height)
                    .then_some(Point { x, y });
            let key = RegionKey {
                center,
                width,
                height,
                radius: center.map_or(0, |_| radius),
            };
            if previous == Some(key) {
                return Some(key);
            }
            let region = Region::new(CreateRectRgn(0, 0, width, height))?;
            if let Some(original) = original
                && CombineRgn(region.0, region.0, original, RGN_AND) == 0
            {
                return None;
            }
            if let Some(Point { x, y }) = center {
                let shape = Region::new(CreateEllipticRgn(
                    x - radius,
                    y - radius,
                    x + radius,
                    y + radius,
                ))?;
                if CombineRgn(region.0, region.0, shape.0, RGN_DIFF) == 0 {
                    return None;
                }
            }
            (alive(hwnd) && region.apply(hwnd)).then_some(key)
        }
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code == 0 && wparam == WM_MOUSEWHEEL {
            let event = unsafe { &*(lparam as *const MouseHook) };
            let delta = (event.mouse_data >> 16) as i16;
            if let Some(s) = state().as_mut().filter(|s| s.target.is_some()) {
                s.radius = resize(s.radius, 25, &mut s.wheel_remainder, delta);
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
