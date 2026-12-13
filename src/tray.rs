//! 隐藏的顶层窗口接收托盘回调、Explorer 重启广播和外部 WM_CLOSE。

use std::marker::PhantomData;
use std::ptr::null;

pub enum Action {
    ToggleShape,
    ToggleLock,
    ToggleEraser,
    ToggleAutoFollow,
    ToggleVirtual,
    ClearPortals,
    Hotkey(usize),
    Stats,
    Layout(bool),
    EditConfig,
    Exit,
}

const WM_CLOSE: u32 = 0x0010;
const WM_RBUTTONUP: isize = 0x0205;
const WM_TRAY: u32 = 0x8001;
const ICON_ID: u32 = 1;
const NIM_ADD: u32 = 0;
const NIM_DELETE: u32 = 2;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
const IDI_APPLICATION: usize = 32512;

// 窗口额外空间中的两个 LONG，不保存指向 Rust 对象的指针。
const STATUS: i32 = 0;
const TASKBAR_CREATED: i32 = 4;
const RECTANGULAR: i32 = 1;
const LOCKED: i32 = 2;
const ACTIVE: i32 = 4;
const FIXED: i32 = 8;
const ERASER: i32 = 16;
const AUTO_FOLLOW: i32 = 32;
const VIRTUAL: i32 = 64;

#[repr(C)]
struct WndClassW {
    style: u32,
    procedure: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct NotifyIconDataW {
    size: u32,
    hwnd: isize,
    id: u32,
    flags: u32,
    callback_message: u32,
    icon: isize,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    timeout_or_version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u32; 4],
    balloon_icon: isize,
}

const _: () = {
    let win64 = size_of::<isize>() == 8;
    assert!(size_of::<WndClassW>() == if win64 { 72 } else { 40 });
    assert!(size_of::<NotifyIconDataW>() == if win64 { 976 } else { 956 });
};

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(operation: u32, data: *mut NotifyIconDataW) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn UnregisterClassW(class: *const u16, instance: isize) -> i32;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    pub(crate) fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *mut std::ffi::c_void,
    ) -> isize;
    pub(crate) fn DestroyWindow(hwnd: isize) -> i32;
    fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
    fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
    fn LoadIconW(instance: isize, name: *const u16) -> isize;
    fn CreateMenu() -> isize;
    fn GetMenu(hwnd: isize) -> isize;
    fn SetMenu(hwnd: isize, menu: isize) -> i32;
    fn GetWindowTextW(hwnd: isize, text: *mut u16, count: i32) -> i32;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
    fn DestroyMenu(menu: isize) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn TrackPopupMenu(
        menu: isize,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: isize,
        rect: *const std::ffi::c_void,
    ) -> i32;
    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub struct Tray {
    hwnd: isize,
    instance: isize,
    class: Vec<u16>,
    // DestroyWindow 必须在创建窗口的线程调用。
    _thread_bound: PhantomData<*mut ()>,
}

impl Tray {
    pub fn new(stress: bool) -> Option<Self> {
        let class = wide("WinHole.Tray");
        unsafe {
            let instance = GetModuleHandleW(null());
            let wc = WndClassW {
                style: 8, // CS_DBLCLKS
                procedure: wndproc,
                class_extra: 0,
                window_extra: 8,
                instance,
                icon: 0,
                cursor: 0,
                background: 7, // COLOR_WINDOWFRAME + 1，为预览留白和框选遮罩提供底色。
                menu_name: null(),
                class_name: class.as_ptr(),
            };
            if instance == 0 || RegisterClassW(&wc) == 0 {
                return None;
            }
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                instance,
                std::ptr::null_mut(),
            );
            if hwnd == 0 {
                UnregisterClassW(class.as_ptr(), instance);
                return None;
            }
            let tray = Self {
                hwnd,
                instance,
                class,
                _thread_bound: PhantomData,
            };
            if stress {
                return Some(tray);
            }
            let message = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            SetWindowLongW(hwnd, TASKBAR_CREATED, message as i32);
            notify(hwnd, NIM_ADD).then_some(tray)
        }
    }

    pub fn set_status(
        &self,
        rectangular: bool,
        locked: bool,
        active: bool,
        fixed: bool,
        eraser: bool,
        containers: (bool, bool),
    ) {
        let (auto_follow, virtual_active) = containers;
        let status = (rectangular as i32 * RECTANGULAR)
            | (locked as i32 * LOCKED)
            | (active as i32 * ACTIVE)
            | (fixed as i32 * FIXED)
            | (eraser as i32 * ERASER)
            | (auto_follow as i32 * AUTO_FOLLOW)
            | (virtual_active as i32 * VIRTUAL);
        unsafe {
            if GetWindowLongW(self.hwnd, STATUS) != status {
                SetWindowLongW(self.hwnd, STATUS, status);
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongW(self.hwnd, TASKBAR_CREATED, 0);
            notify(self.hwnd, NIM_DELETE);
            DestroyWindow(self.hwnd);
            UnregisterClassW(self.class.as_ptr(), self.instance);
        }
    }
}

fn notify(hwnd: isize, operation: u32) -> bool {
    unsafe {
        let mut data: NotifyIconDataW = std::mem::zeroed();
        data.size = size_of::<NotifyIconDataW>() as u32;
        data.hwnd = hwnd;
        data.id = ICON_ID;
        if operation == NIM_ADD {
            data.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            data.callback_message = WM_TRAY;
            // 系统共享图标，无需 DestroyIcon。
            data.icon = LoadIconW(0, IDI_APPLICATION as *const u16);
            if data.icon == 0 {
                return false;
            }
            for (unit, ch) in data
                .tip
                .iter_mut()
                .zip(concat!("WinHole v", env!("CARGO_PKG_VERSION")).encode_utf16())
            {
                *unit = ch;
            }
        }
        Shell_NotifyIconW(operation, &mut data) != 0
    }
}

fn popup(hwnd: isize) -> Option<Action> {
    const HOTKEY_BASE: usize = 100;
    const MF_CHECKED: u32 = 0x08;
    const MF_GRAYED: u32 = 0x01;
    const MF_SEPARATOR: u32 = 0x0800;
    const TPM_RIGHTBUTTON: u32 = 0x02;
    const TPM_NONOTIFY: u32 = 0x80;
    const TPM_RETURNCMD: u32 = 0x0100;

    unsafe {
        let mut point = Point { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let status = GetWindowLongW(hwnd, STATUS);
        let checked = |bit| if status & bit != 0 { MF_CHECKED } else { 0 };
        let eraser = status & ERASER != 0;
        let lock = checked(LOCKED)
            | if status & ACTIVE == 0 || eraser {
                MF_GRAYED
            } else {
                0
            };
        let menu = CreatePopupMenu();
        if menu == 0 {
            return None;
        }
        AppendMenuW(menu, checked(RECTANGULAR), 1, wide("矩形孔").as_ptr());
        AppendMenuW(menu, lock, 2, wide("锁定跟随孔").as_ptr());
        AppendMenuW(
            menu,
            checked(ERASER),
            5,
            wide("橡皮擦模式（按住左 Shift 涂抹）").as_ptr(),
        );
        AppendMenuW(
            menu,
            checked(AUTO_FOLLOW),
            6,
            wide("覆盖容器（自动跟随新窗口）").as_ptr(),
        );
        AppendMenuW(
            menu,
            checked(VIRTUAL),
            7,
            wide("虚拟窗口（绑定下一个前台主窗口）").as_ptr(),
        );
        let clear = if status & FIXED == 0 { MF_GRAYED } else { 0 };
        AppendMenuW(menu, clear, 4, wide("清除所有固定孔").as_ptr());
        let shortcuts = super::win::shortcut_labels();
        // 开孔、截图、窗口管理、传送门；退出沿用原菜单项。
        for group in [&[1, 2, 3, 5, 6][..], &[7, 13], &[8, 9, 10], &[11, 12]] {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            for &id in group {
                let Some((_, title)) = shortcuts.iter().find(|(key, _)| *key == id) else {
                    continue;
                };
                let mut label = title.clone();
                if matches!(id, 1 | 5 | 8 | 9 | 10 | 11 | 12) {
                    let pos = label.find('\t').unwrap_or(label.len());
                    label.insert_str(pos, "（2 秒后）");
                }
                AppendMenuW(menu, 0, HOTKEY_BASE + id, wide(&label).as_ptr());
            }
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, 0, 9, wide("保存当前布局").as_ptr());
        AppendMenuW(menu, 0, 10, wide("恢复已保存布局").as_ptr());
        AppendMenuW(menu, 0, 11, wide("性能统计").as_ptr());
        AppendMenuW(menu, 0, 8, wide("编辑配置").as_ptr());
        AppendMenuW(menu, 0, 3, wide("退出").as_ptr());
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        // 按 Win32 托盘菜单约定投递 WM_NULL，确保下次菜单能正常关闭。
        PostMessageW(hwnd, 0, 0, 0);
        DestroyMenu(menu);
        match command {
            1 => Some(Action::ToggleShape),
            2 => Some(Action::ToggleLock),
            3 => Some(Action::Exit),
            4 => Some(Action::ClearPortals),
            5 => Some(Action::ToggleEraser),
            6 => Some(Action::ToggleAutoFollow),
            7 => Some(Action::ToggleVirtual),
            11 => Some(Action::Stats),
            9 | 10 => Some(Action::Layout(command == 9)),
            8 => Some(Action::EditConfig),
            cmd if cmd > HOTKEY_BASE as i32 => Some(Action::Hotkey(cmd as usize - HOTKEY_BASE)),
            _ => None,
        }
    }
}

pub(crate) fn set_tabs(hwnd: isize, sources: &[isize], active: isize) {
    unsafe {
        let menu = CreateMenu();
        if menu == 0 {
            return;
        }
        for (i, &source) in sources.iter().enumerate() {
            let mut text = [0; 64];
            let len = GetWindowTextW(source, text.as_mut_ptr(), text.len() as i32);
            let title: String = String::from_utf16_lossy(&text[..len as usize])
                .chars()
                .take(12)
                .collect();
            let mark = if source == active { "▶ " } else { "" };
            let label = format!("{mark}{} {}", i + 1, title.replace('&', "&&"));
            AppendMenuW(menu, 0, i + 1, wide(&label).as_ptr());
        }
        AppendMenuW(menu, 0, 0xffff, wide("取出当前窗口").as_ptr());
        let old = GetMenu(hwnd);
        if SetMenu(hwnd, menu) == 0 {
            DestroyMenu(menu);
        } else if old != 0 {
            DestroyMenu(old);
        }
    }
}

pub(crate) fn create_live(selector: bool, gate: bool, [x, y, w, h]: [i32; 4]) -> isize {
    unsafe {
        let hwnd = CreateWindowExW(
            if selector { 0x0008_0088 } else { 8 },
            wide("WinHole.Tray").as_ptr(),
            wide("WinHole · 活体截图").as_ptr(),
            if selector || gate {
                0x8000_0000
            } else {
                0x00cf_0000
            },
            x,
            y,
            w,
            h,
            0,
            0,
            GetModuleHandleW(null()),
            std::ptr::null_mut(),
        );
        if hwnd != 0 {
            SetWindowLongW(hwnd, STATUS, if selector { -2 } else { -3 });
        }
        hwnd
    }
}

pub(crate) fn create_frame() -> isize {
    unsafe {
        // 使用原生标题栏、缩放边框、最大化和关闭按钮，不提供独立最小化。
        let frame = CreateWindowExW(
            0,
            wide("WinHole.Tray").as_ptr(),
            wide("WinHole · 虚拟窗口").as_ptr(),
            0x00cd_0000,
            i32::MIN,
            0,
            960,
            600,
            0,
            0,
            GetModuleHandleW(null()),
            std::ptr::null_mut(),
        );
        if frame != 0 {
            SetWindowLongW(frame, STATUS, -1);
        }
        frame
    }
}

unsafe extern "system" fn wndproc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    let result = std::panic::catch_unwind(|| {
        let status = unsafe { GetWindowLongW(hwnd, STATUS) };
        if matches!(status, -2 | -3) {
            return super::win::live::message(hwnd, status == -2, msg, wparam, lparam)
                .unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) });
        }
        if status == -1 {
            match msg {
                WM_CLOSE => super::win::close_frame(),
                0x0113 if wparam == 1 => super::win::frame_tick(hwnd),
                0x0003 | 0x0005 => {
                    unsafe { PostMessageW(hwnd, 0x0113, 1, 0) };
                }
                _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
            return 0;
        }
        match msg {
            WM_CLOSE => super::win::tray_action(Action::Exit),
            WM_TRAY if wparam == ICON_ID as usize && lparam == WM_RBUTTONUP => {
                if let Some(action) = popup(hwnd) {
                    super::win::tray_action(action);
                }
            }
            _ if msg >= 0xc000
                && msg == unsafe { GetWindowLongW(hwnd, TASKBAR_CREATED) as u32 } =>
            {
                notify(hwnd, NIM_ADD);
            }
            _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
        0
    });
    result.unwrap_or(0)
}
