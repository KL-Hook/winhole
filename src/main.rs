//! WinHole：在光标所在窗口上挖一个可透视的圆孔。
//!
//! 行为对齐 Helgef 的 AutoHotkey 脚本（https://www.autohotkey.com/boards/viewtopic.php?f=6&t=30622）：
//! - `F1` 开关，`F2` 切换反色，`F3` 暂停，`Esc` 退出
//! - 开启后滚轮调整半径
//!
//! 与脚本的差异：`Esc` 只在开启时注册，避免长期占用其他程序的退出键。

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
mod win {
    use std::sync::{Mutex, MutexGuard};

    /// 初始半径、每次滚轮的步进、跟踪光标的周期，均与脚本一致。
    const RADIUS_START: i32 = 105;
    const RADIUS_STEP: i32 = 25;
    const TICK_MS: u32 = 40;

    const WM_HOTKEY: u32 = 0x0312;
    const WM_TIMER: u32 = 0x0113;
    const WM_MOUSEWHEEL: u32 = 0x020A;

    const WH_MOUSE_LL: i32 = 14;
    const HC_ACTION: i32 = 0;
    const RGN_DIFF: i32 = 4;
    const GA_ROOT: u32 = 2;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: isize = 0x0000_0008;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;

    const VK_ESCAPE: u32 = 0x1B;
    const VK_F1: u32 = 0x70;
    const VK_F2: u32 = 0x71;
    const VK_F3: u32 = 0x72;

    const HOTKEY_TOGGLE: i32 = 1;
    const HOTKEY_INVERT: i32 = 2;
    const HOTKEY_PAUSE: i32 = 3;
    const HOTKEY_EXIT: i32 = 4;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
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

    /// `MSLLHOOKSTRUCT`：滚轮增量在 `mouse_data` 的高 16 位。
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
        fn PostQuitMessage(exit_code: i32);
        fn SetTimer(hwnd: isize, id: usize, elapse: u32, callback: usize) -> usize;
        fn KillTimer(hwnd: isize, id: usize) -> i32;
        fn SetWindowsHookExW(id: i32, procedure: usize, module: isize, thread: u32) -> isize;
        fn UnhookWindowsHookEx(hook: isize) -> i32;
        fn CallNextHookEx(hook: isize, code: i32, wparam: usize, lparam: isize) -> isize;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn WindowFromPoint(point: Point) -> isize;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        fn SetWindowRgn(hwnd: isize, region: isize, redraw: i32) -> i32;
        fn IsWindow(hwnd: isize) -> i32;
        fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        fn SetWindowPos(
            hwnd: isize,
            insert_after: isize,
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
        fn CombineRgn(target: isize, source1: isize, source2: isize, mode: i32) -> i32;
        fn DeleteObject(object: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    /// 当前挖洞状态；句柄用 `isize` 存放，便于放进 `Mutex` 静态变量。
    struct Hole {
        hwnd: isize,
        radius: i32,
        inverted: bool,
        enabled: bool,
        paused: bool,
        topmost_before: bool,
        timer: usize,
        hook: isize,
    }

    static HOLE: Mutex<Hole> = Mutex::new(Hole {
        hwnd: 0,
        radius: RADIUS_START,
        inverted: false,
        enabled: false,
        paused: false,
        topmost_before: false,
        timer: 0,
        hook: 0,
    });

    fn state() -> MutexGuard<'static, Hole> {
        HOLE.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn run() -> i32 {
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let hook = SetWindowsHookExW(WH_MOUSE_LL, mouse_proc as *const () as usize, module, 0);
            if hook == 0 {
                fail("无法安装鼠标钩子，程序退出。");
                return 1;
            }
            state().hook = hook;
            for (id, vk) in [
                (HOTKEY_TOGGLE, VK_F1),
                (HOTKEY_INVERT, VK_F2),
                (HOTKEY_PAUSE, VK_F3),
            ] {
                if RegisterHotKey(0, id, 0, vk) == 0 {
                    fail("热键 F1/F2/F3 已被其他程序占用，程序退出。");
                    return 1;
                }
            }
            let mut msg = Msg::default();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                match msg.message {
                    WM_HOTKEY => handle_hotkey(msg.wparam as i32),
                    WM_TIMER => tick(),
                    _ => {}
                }
            }
            cleanup();
        }
        0
    }

    fn handle_hotkey(id: i32) {
        match id {
            HOTKEY_TOGGLE => {
                let enabled = state().enabled;
                if enabled {
                    disable();
                } else {
                    enable();
                }
            }
            // 脚本里 F2 会顺手解除暂停，这里保持一致。
            HOTKEY_INVERT => {
                let mut hole = state();
                if hole.enabled {
                    hole.inverted = !hole.inverted;
                    hole.paused = false;
                    let (hwnd, radius, inverted) = (hole.hwnd, hole.radius, hole.inverted);
                    drop(hole);
                    apply(hwnd, radius, inverted);
                }
            }
            HOTKEY_PAUSE => {
                let mut hole = state();
                if hole.enabled {
                    hole.paused = !hole.paused;
                }
            }
            HOTKEY_EXIT => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }

    /// 取光标下的顶层窗口，必要时临时置顶，然后开始挖洞。
    fn enable() {
        unsafe {
            let mut point = Point::default();
            if GetCursorPos(&mut point) == 0 {
                return;
            }
            let mut hwnd = WindowFromPoint(point);
            if hwnd == 0 {
                return;
            }
            hwnd = GetAncestor(hwnd, GA_ROOT);
            if hwnd == 0 {
                return;
            }
            let topmost_before = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST != 0;
            if !topmost_before {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            let timer = SetTimer(0, 0, TICK_MS, 0);
            let (radius, inverted) = {
                let mut hole = state();
                hole.hwnd = hwnd;
                hole.enabled = true;
                hole.paused = false;
                hole.topmost_before = topmost_before;
                hole.timer = timer;
                (hole.radius, hole.inverted)
            };
            apply(hwnd, radius, inverted);
            RegisterHotKey(0, HOTKEY_EXIT, 0, VK_ESCAPE);
        }
    }

    /// 恢复窗口形状与置顶状态，并停止跟踪。
    fn disable() {
        unsafe {
            let (hwnd, timer, topmost_before) = {
                let mut hole = state();
                hole.enabled = false;
                hole.paused = false;
                let values = (hole.hwnd, hole.timer, hole.topmost_before);
                hole.hwnd = 0;
                hole.timer = 0;
                values
            };
            if timer != 0 {
                KillTimer(0, timer);
            }
            if hwnd != 0 && IsWindow(hwnd) != 0 {
                // 传空区域表示恢复窗口原本的形状。
                SetWindowRgn(hwnd, 0, 1);
                if !topmost_before {
                    SetWindowPos(
                        hwnd,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            UnregisterHotKey(0, HOTKEY_EXIT);
        }
    }

    /// 退出前的统一清理。
    fn cleanup() {
        disable();
        let hook = {
            let mut hole = state();
            std::mem::replace(&mut hole.hook, 0)
        };
        unsafe {
            if hook != 0 {
                UnhookWindowsHookEx(hook);
            }
            UnregisterHotKey(0, HOTKEY_TOGGLE);
            UnregisterHotKey(0, HOTKEY_INVERT);
            UnregisterHotKey(0, HOTKEY_PAUSE);
        }
    }

    fn tick() {
        let (enabled, paused, hwnd, radius, inverted) = {
            let hole = state();
            (
                hole.enabled,
                hole.paused,
                hole.hwnd,
                hole.radius,
                hole.inverted,
            )
        };
        if !enabled || paused || hwnd == 0 {
            return;
        }
        if unsafe { IsWindow(hwnd) } == 0 {
            disable();
            return;
        }
        apply(hwnd, radius, inverted);
    }

    /// 把「窗口可见区域」设为整窗减去圆（洞透明），或只保留圆（反色）。
    ///
    /// `SetWindowRgn` 成功后区域归系统所有，不能再 `DeleteObject`。
    fn apply(hwnd: isize, radius: i32, inverted: bool) {
        unsafe {
            let mut rect = Rect::default();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return;
            }
            let mut point = Point::default();
            if GetCursorPos(&mut point) == 0 {
                return;
            }
            let x = point.x - rect.left;
            let y = point.y - rect.top;
            let circle = CreateEllipticRgn(x - radius, y - radius, x + radius, y + radius);
            if circle == 0 {
                return;
            }
            let region = if inverted {
                circle
            } else {
                let full = CreateRectRgn(0, 0, rect.right - rect.left, rect.bottom - rect.top);
                if full == 0 {
                    DeleteObject(circle);
                    return;
                }
                CombineRgn(full, full, circle, RGN_DIFF);
                DeleteObject(circle);
                full
            };
            if SetWindowRgn(hwnd, region, 1) == 0 {
                DeleteObject(region);
            }
        }
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code == HC_ACTION && wparam as u32 == WM_MOUSEWHEEL {
            // 低级鼠标钩子只会传入 MSLLHOOKSTRUCT。
            let info = unsafe { &*(lparam as *const MouseHook) };
            let steps = i32::from((info.mouse_data >> 16) as u16 as i16) / 120;
            if steps != 0 {
                let mut hole = state();
                if hole.enabled && !hole.paused {
                    hole.radius = (hole.radius + steps * RADIUS_STEP).max(1);
                    let (hwnd, radius, inverted) = (hole.hwnd, hole.radius, hole.inverted);
                    drop(hole);
                    apply(hwnd, radius, inverted);
                }
            }
        }
        unsafe { CallNextHookEx(0, code, wparam, lparam) }
    }

    fn fail(message: &str) {
        let text = wide(message);
        let caption = wide("WinHole");
        unsafe {
            MessageBoxW(0, text.as_ptr(), caption.as_ptr(), 0x10);
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
}
