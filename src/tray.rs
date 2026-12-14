//! 隐藏的顶层窗口接收托盘回调、Explorer 重启广播和外部 WM_CLOSE。

use std::marker::PhantomData;
use std::ptr::null;

pub enum Action {
    ToggleVirtual,
    ToggleAutoWindowMode,
    ClearPortals,
    SetIdleTimeout(u32),
    SetIdleMode(u8),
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
const FIXED: i32 = 1;
const VIRTUAL: i32 = 2;
const AUTO_WINDOW: i32 = 4;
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
    fn CreateWindowExW(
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
    pub fn new() -> Option<Self> {
        let class = wide("WinHole.Tray");
        unsafe {
            let instance = GetModuleHandleW(null());
            let wc = WndClassW {
                style: 0,
                procedure: wndproc,
                class_extra: 0,
                window_extra: 8,
                instance,
                icon: 0,
                cursor: 0,
                background: 7,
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
            let message = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            SetWindowLongW(hwnd, TASKBAR_CREATED, message as i32);
            notify(hwnd, NIM_ADD).then_some(tray)
        }
    }

    pub fn set_status(
        &self,
        fixed: bool,
        virtual_active: bool,
        idle_timeout_secs: u32,
        auto_window_mode: bool,
        idle_mode: u8,
    ) {
        let timeout = match idle_timeout_secs {
            20 => 0,
            40 => 1,
            180 => 3,
            _ => 2,
        };
        let status = (fixed as i32 * FIXED)
            | (virtual_active as i32 * VIRTUAL)
            | (auto_window_mode as i32 * AUTO_WINDOW)
            | (timeout << 3)
            | ((idle_mode as i32) << 5);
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
    const MF_CHECKED: u32 = 0x08;
    const MF_GRAYED: u32 = 0x01;
    const MF_POPUP: u32 = 0x10;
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
        let checked = |selected| if selected { MF_CHECKED } else { 0 };
        let menu = CreatePopupMenu();
        let idle_menu = CreatePopupMenu();
        let timeout_menu = CreatePopupMenu();
        if menu == 0 || idle_menu == 0 || timeout_menu == 0 {
            for handle in [menu, idle_menu, timeout_menu] {
                if handle != 0 {
                    DestroyMenu(handle);
                }
            }
            return None;
        }

        AppendMenuW(
            menu,
            checked(status & VIRTUAL != 0),
            7,
            wide("虚拟窗口（绑定下一个前台主窗口）").as_ptr(),
        );
        AppendMenuW(
            menu,
            checked(status & AUTO_WINDOW != 0),
            8,
            wide("大屏自动虚拟化（超过 80%）").as_ptr(),
        );

        let idle_mode = (status >> 5) & 3;
        for (id, mode, text) in [
            (30, 0, "关闭"),
            (31, 1, "仅大屏窗口（超过 80%）"),
            (32, 2, "所有窗口"),
        ] {
            AppendMenuW(
                idle_menu,
                checked(idle_mode == mode),
                id,
                wide(text).as_ptr(),
            );
        }
        AppendMenuW(idle_menu, MF_SEPARATOR, 0, null());
        let timeout = (status >> 3) & 3;
        for (id, index, text) in [
            (20, 0, "20 秒"),
            (21, 1, "40 秒"),
            (22, 2, "1 分钟"),
            (23, 3, "3 分钟"),
        ] {
            AppendMenuW(
                timeout_menu,
                checked(timeout == index),
                id,
                wide(text).as_ptr(),
            );
        }
        AppendMenuW(
            idle_menu,
            MF_POPUP,
            timeout_menu as usize,
            wide("计时时间").as_ptr(),
        );
        let mode_text = match idle_mode {
            1 => "仅大屏窗口",
            2 => "所有窗口",
            _ => "关闭",
        };
        AppendMenuW(
            menu,
            MF_POPUP,
            idle_menu as usize,
            wide(&format!("无操作虚拟化（{mode_text}）")).as_ptr(),
        );

        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let clear = if status & FIXED == 0 { MF_GRAYED } else { 0 };
        AppendMenuW(menu, clear, 4, wide("清除所有固定孔").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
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
            3 => Some(Action::Exit),
            4 => Some(Action::ClearPortals),
            7 => Some(Action::ToggleVirtual),
            8 => Some(Action::ToggleAutoWindowMode),
            20 => Some(Action::SetIdleTimeout(20)),
            21 => Some(Action::SetIdleTimeout(40)),
            22 => Some(Action::SetIdleTimeout(60)),
            23 => Some(Action::SetIdleTimeout(180)),
            30 => Some(Action::SetIdleMode(0)),
            31 => Some(Action::SetIdleMode(1)),
            32 => Some(Action::SetIdleMode(2)),
            _ => None,
        }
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
        if status == -1 {
            match msg {
                WM_CLOSE => super::win::close_frame_instance(hwnd),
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
