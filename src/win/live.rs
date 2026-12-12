use super::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

// dwmapi.h 使用单字节对齐，opacity 后没有填充。
#[repr(C, packed)]
struct Properties {
    flags: u32,
    destination: Rect,
    source: Rect,
    opacity: u8,
    visible: i32,
    client_only: i32,
}

const _: () = assert!(size_of::<Properties>() == 45);

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmRegisterThumbnail(dest: isize, src: isize, thumbnail: *mut isize) -> i32;
    fn DwmUnregisterThumbnail(thumbnail: isize) -> i32;
    fn DwmUpdateThumbnailProperties(thumbnail: isize, props: *const Properties) -> i32;
    fn DwmQueryThumbnailSourceSize(thumbnail: isize, size: *mut Point) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowTextW(hwnd: isize, title: *const u16) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SetCapture(hwnd: isize) -> isize;
    fn ReleaseCapture() -> i32;
    fn SetCursor(cursor: isize) -> isize;
    fn LoadCursorW(instance: isize, name: *const u16) -> isize;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn ScreenToClient(hwnd: isize, point: *mut Point) -> i32;
    fn ChildWindowFromPointEx(hwnd: isize, point: Point, flags: u32) -> isize;
    fn IsWindowEnabled(hwnd: isize) -> i32;
    fn IsWindow(hwnd: isize) -> i32;
}

#[derive(Clone, Copy)]
struct Preview {
    source: isize,
    thumbnail: isize,
    crop: Rect,
    layout: Option<(Rect, Rect)>,
}

thread_local! {
    // 背包仅为当前标签注册 DWM 缩略图。
    static GAME: Cell<isize> = const {Cell::new(0)};
    static POCKET: Cell<isize> = const {Cell::new(0)};
    static EXPANDED: Cell<bool> = const {Cell::new(false)};
    static BAG: Cell<isize> = const { Cell::new(0) };
    static TABS: RefCell<Vec<isize>> = const {RefCell::new(Vec::new())};
    static SELECTOR: Cell<isize> = const { Cell::new(0) };
    static START: Cell<Option<Point>> = const { Cell::new(None) };
    static PREVIEWS: RefCell<HashMap<isize, Preview>> = RefCell::new(HashMap::new());
}

fn update(hwnd: isize) -> bool {
    let Some(p) = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied()) else {
        return false;
    };
    unsafe {
        if IsWindow(p.source) == 0 {
            return false;
        }
        if IsIconic(p.source) != 0 || IsIconic(hwnd) != 0 {
            return true;
        }
        let mut client = Rect::default();
        let mut size = Point::default();
        if GetClientRect(hwnd, &mut client) == 0
            || DwmQueryThumbnailSourceSize(p.thumbnail, &mut size) < 0
        {
            return false;
        }
        let mut source = p.crop;
        source.right = source.right.min(size.x);
        source.bottom = source.bottom.min(size.y);
        let destination = crate::config::preview_fit(
            source.right - source.left,
            source.bottom - source.top,
            client.right,
            client.bottom,
        );
        let [left, top, right, bottom] = destination.unwrap_or_default();
        let dest = Rect {
            left,
            top,
            right,
            bottom,
        };
        let layout = (source, dest);
        if p.layout == Some(layout) {
            return true;
        }
        let props = Properties {
            flags: if destination.is_some() { 1 | 2 | 8 } else { 8 },
            destination: dest,
            source,
            opacity: 255,
            visible: destination.is_some() as i32,
            client_only: 0,
        };
        if DwmUpdateThumbnailProperties(p.thumbnail, &props) < 0 {
            return false;
        }
        PREVIEWS.with_borrow_mut(|all| {
            if let Some(view) = all.get_mut(&hwnd) {
                view.layout = Some(layout);
            }
        });
        true
    }
}

fn mapped(hwnd: isize, selection: [i32; 4]) -> Option<(isize, Rect)> {
    if !update(hwnd) {
        return None;
    }
    let p = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied())?;
    let (src, dest) = p.layout?;
    let bounds = |r: Rect| [r.left, r.top, r.right, r.bottom];
    let [left, top, right, bottom] =
        crate::config::map_region(bounds(src), bounds(dest), selection)?;
    Some((
        p.source,
        Rect {
            left,
            top,
            right,
            bottom,
        },
    ))
}

fn preview(start: Point, end: Point) -> Result<(), &'static str> {
    unsafe {
        let source = GetAncestor(WindowFromPoint(start), GA_ROOT);
        // 再裁剪时直接绑定原窗口，父预览关闭后新区域仍能刷新。
        if PREVIEWS.with_borrow(|all| all.contains_key(&source)) {
            let mut origin = Point::default();
            if ClientToScreen(source, &mut origin) == 0 {
                return Ok(());
            }
            let selection = [
                start.x - origin.x,
                start.y - origin.y,
                end.x - origin.x,
                end.y - origin.y,
            ];
            return match mapped(source, selection) {
                Some((original, crop)) => open_region(original, crop),
                None => Ok(()),
            };
        }
        let mut pid = 0;
        let invalid = "请从普通应用窗口内开始框选。";
        if source == 0
            || source == GetDesktopWindow()
            || source == GetShellWindow()
            || GetWindowThreadProcessId(source, &mut pid) == 0
            || pid == std::process::id()
        {
            return Err(invalid);
        }
        let rect = window_rect(source).ok_or(invalid)?;
        let crop = Rect {
            left: start.x.min(end.x).max(rect.left) - rect.left,
            top: start.y.min(end.y).max(rect.top) - rect.top,
            right: start.x.max(end.x).min(rect.right) - rect.left,
            bottom: start.y.max(end.y).min(rect.bottom) - rect.top,
        };
        open_region(source, crop)
    }
}

fn open_region(source: isize, crop: Rect) -> Result<(), &'static str> {
    open_view(
        source,
        crop,
        [
            i32::MIN,
            0,
            (crop.right - crop.left + 16).clamp(180, 960),
            (crop.bottom - crop.top + 40).clamp(100, 720),
        ],
        "活体截图",
        true,
    )
    .map(|_| ())
}

const FULL: Rect = Rect {
    left: 0,
    top: 0,
    right: i32::MAX,
    bottom: i32::MAX,
};

fn open_view(
    source: isize,
    crop: Rect,
    bounds: [i32; 4],
    title: &str,
    activate: bool,
) -> Result<isize, &'static str> {
    unsafe {
        if crop.right - crop.left < 2 || crop.bottom - crop.top < 2 {
            return Ok(0);
        }
        let hwnd = crate::tray::create_live(false, bounds);
        if hwnd == 0 {
            return Err("无法创建实时预览窗口。");
        }
        let mut thumbnail = 0;
        if DwmRegisterThumbnail(hwnd, source, &mut thumbnail) < 0 {
            crate::tray::DestroyWindow(hwnd);
            return Err("无法预览该窗口，请检查桌面合成或选择其他窗口。");
        }
        PREVIEWS.with_borrow_mut(|all| {
            all.insert(
                hwnd,
                Preview {
                    source,
                    thumbnail,
                    crop,
                    layout: None,
                },
            )
        });
        // 画面由 DWM 刷新；定时器只检查源窗口生命周期与尺寸。
        if !update(hwnd) || SetTimer(hwnd, 1, 250, 0) == 0 {
            crate::tray::DestroyWindow(hwnd);
            return Err("无法启动实时预览。");
        }
        let title: Vec<_> = format!("WinHole · {title}")
            .encode_utf16()
            .chain([0])
            .collect();
        SetWindowTextW(hwnd, title.as_ptr());
        ShowWindow(hwnd, if activate { 5 } else { 4 });
        Ok(hwnd)
    }
}

fn refresh_tabs(hwnd: isize, requested: Option<isize>, close: bool) {
    let Some(current) = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied()) else {
        return;
    };
    let mut tabs = TABS.with_borrow(Clone::clone);
    let before = tabs.len();
    tabs.retain(|&s| !(close && s == current.source) && unsafe { IsWindow(s) != 0 });
    if requested.is_none() && tabs.len() == before {
        return;
    }
    if let Some(s) = requested
        && !tabs.contains(&s)
    {
        tabs.push(s);
    }
    let Some(&first) = tabs.first() else {
        unsafe {
            crate::tray::DestroyWindow(hwnd);
        }
        return;
    };
    let source = requested.unwrap_or(if tabs.contains(&current.source) {
        current.source
    } else {
        first
    });
    if source != current.source {
        let mut thumbnail = 0;
        unsafe {
            if DwmRegisterThumbnail(hwnd, source, &mut thumbnail) < 0 {
                if !tabs.contains(&current.source) {
                    crate::tray::DestroyWindow(hwnd);
                }
                fail("无法切换到该窗口。");
                return;
            }
            PREVIEWS.with_borrow_mut(|all| {
                all.insert(
                    hwnd,
                    Preview {
                        source,
                        thumbnail,
                        layout: None,
                        ..current
                    },
                )
            });
            DwmUnregisterThumbnail(current.thumbnail);
        }
    }
    TABS.set(tabs.clone());
    crate::tray::set_tabs(hwnd, &tabs, source);
    update(hwnd);
}

pub(super) fn backpack() {
    let source = unsafe { GetForegroundWindow() };
    let mut hwnd = BAG.get();
    if source == hwnd && hwnd != 0 {
        let next = PREVIEWS
            .with_borrow(|all| all.get(&hwnd).map(|p| p.source))
            .and_then(|active| {
                TABS.with_borrow(|tabs| {
                    tabs.iter()
                        .position(|&s| s == active)
                        .map(|i| tabs[(i + 1) % tabs.len()])
                })
            });
        refresh_tabs(hwnd, next, false);
        return;
    }
    if foreground_bounds(source).is_none() {
        fail("请先激活要加入背包的应用窗口。");
        return;
    }
    if hwnd == 0 {
        hwnd = match open_view(source, FULL, [i32::MIN, 0, 760, 480], "窗口背包", true) {
            Ok(h) => h,
            Err(e) => {
                fail(e);
                return;
            }
        };
        BAG.set(hwnd);
    }
    refresh_tabs(hwnd, Some(source), false);
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, 9);
        }
        SetForegroundWindow(hwnd);
    }
}

pub(super) fn floating(pocket: bool) {
    let slot = if pocket { &POCKET } else { &GAME };
    if slot.get() != 0 {
        unsafe {
            crate::tray::DestroyWindow(slot.get());
        }
        return;
    }
    let source = unsafe { GetForegroundWindow() };
    let Some((screen, _)) = foreground_bounds(source) else {
        fail("请先激活游戏或应用窗口。");
        return;
    };
    let (title, w, h) = if pocket {
        ("口袋窗口", 192, 139)
    } else {
        ("游戏小窗", 496, 310)
    };
    match open_view(
        source,
        FULL,
        [screen.right - w - 16, screen.top + 16, w, h],
        title,
        false,
    ) {
        Ok(hwnd) => slot.set(hwnd),
        Err(e) => fail(e),
    }
}

fn pocket_tick(hwnd: isize, clicked: bool) {
    unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 || GetAsyncKeyState(1) < 0 && !clicked {
            return;
        }
        let Some(r) = window_rect(hwnd) else {
            return;
        };
        let mut pt = Point::default();
        if GetCursorPos(&mut pt) == 0 {
            return;
        }
        let near = clicked
            || (pt.x >= r.left - 8
                && pt.x < r.right + 8
                && pt.y >= r.top - 8
                && pt.y < r.bottom + 8);
        if near == EXPANDED.get() {
            return;
        }
        let mut info = MonitorInfo {
            size: size_of::<MonitorInfo>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(MonitorFromWindow(hwnd, 2), &mut info) == 0 {
            return;
        }
        let s = info.bounds;
        let [x, y, w, h] = crate::config::pocket_bounds(
            [s.left, s.top, s.right, s.bottom],
            [r.left, r.top, r.right, r.bottom],
            near,
        );
        if SetWindowPos(hwnd, 0, x, y, w, h, 0x14) != 0 {
            EXPANDED.set(near);
        }
    }
}

pub(crate) fn cleanup() {
    cancel();
    let windows = PREVIEWS.with_borrow(|all| all.keys().copied().collect::<Vec<_>>());
    for hwnd in windows {
        unsafe {
            crate::tray::DestroyWindow(hwnd);
        }
    }
}

pub(crate) fn cancel() -> bool {
    let hwnd = SELECTOR.replace(0);
    if hwnd == 0 {
        return false;
    }
    unsafe {
        crate::tray::DestroyWindow(hwnd);
    }
    true
}

pub(crate) fn select() {
    if cancel() {
        return;
    }
    unsafe {
        let hwnd = crate::tray::create_live(true, [76, 77, 78, 79].map(|i| GetSystemMetrics(i)));
        if hwnd == 0 || SetLayeredWindowAttributes(hwnd, 0, 105, 2) == 0 {
            if hwnd != 0 {
                crate::tray::DestroyWindow(hwnd);
            }
            fail("无法启动框选。");
            return;
        }
        SELECTOR.set(hwnd);
        ShowWindow(hwnd, 5);
        SetForegroundWindow(hwnd);
    }
}

fn click_source(hwnd: isize, lp: isize) {
    let x = lp as i16 as i32;
    let y = (lp >> 16) as i16 as i32;
    let Some((source, pixel)) = mapped(hwnd, [x, y, x + 1, y + 1]) else {
        return;
    };
    let Some(rect) = window_rect(source) else {
        return;
    };
    let screen = Point {
        x: rect.left + pixel.left,
        y: rect.top + pixel.top,
    };
    unsafe {
        if IsIconic(source) != 0 || IsWindowVisible(source) == 0 || IsWindowEnabled(source) == 0 {
            return;
        }
        let mut target = source;
        // 按客户区逐层定位子控件，不能用 WindowFromPoint，否则可能命中预览本身。
        loop {
            let mut point = screen;
            if ScreenToClient(target, &mut point) == 0 {
                return;
            }
            let child = ChildWindowFromPointEx(target, point, 1 | 4);
            if child == 0 || IsWindowEnabled(child) == 0 {
                return;
            }
            if child == target {
                if point.x > i16::MAX as i32 || point.y > i16::MAX as i32 {
                    return;
                }
                let coords = (point.y as isize) << 16 | point.x as isize;
                if PostMessageW(target, 0x0201, 1, coords) != 0 {
                    PostMessageW(target, 0x0202, 0, coords);
                }
                return;
            }
            target = child;
        }
    }
}

pub(crate) fn message(
    hwnd: isize,
    selector: bool,
    msg: u32,
    wp: usize,
    lp: isize,
) -> Option<isize> {
    unsafe {
        match msg {
            0x0002 => {
                if selector {
                    SELECTOR.set(0);
                    START.set(None);
                } else if let Some(p) = PREVIEWS.with_borrow_mut(|all| all.remove(&hwnd)) {
                    if BAG.get() == hwnd {
                        BAG.set(0);
                        TABS.set(Vec::new());
                    }
                    if GAME.get() == hwnd {
                        GAME.set(0);
                    }
                    if POCKET.get() == hwnd {
                        POCKET.set(0);
                        EXPANDED.set(false);
                    }
                    KillTimer(hwnd, 1);
                    DwmUnregisterThumbnail(p.thumbnail);
                }
            }
            0x0111 if BAG.get() == hwnd => {
                let id = wp & 0xffff;
                if id == 0xffff {
                    refresh_tabs(hwnd, None, true);
                } else if let Some(source) =
                    TABS.with_borrow(|tabs| tabs.get(id.wrapping_sub(1)).copied())
                {
                    refresh_tabs(hwnd, Some(source), false);
                }
            }
            0x0005 | 0x0113 if !selector => {
                if msg == 0x0113 && POCKET.get() == hwnd {
                    pocket_tick(hwnd, false);
                }
                if msg == 0x0113 && BAG.get() == hwnd {
                    refresh_tabs(hwnd, None, false);
                }
                if PREVIEWS.with_borrow(|all| all.contains_key(&hwnd)) && !update(hwnd) {
                    crate::tray::DestroyWindow(hwnd);
                }
            }
            0x0201 if !selector && wp & 0x0008 != 0 => click_source(hwnd, lp),
            0x0201 if POCKET.get() == hwnd && !EXPANDED.get() => pocket_tick(hwnd, true),
            _ if !selector => return None,
            0x0020 => {
                SetCursor(LoadCursorW(0, 32515usize as *const u16));
                return Some(1);
            }
            0x0204 | 0x001f | 0x0008 => {
                cancel();
            }
            0x0100 if wp == 27 => {
                cancel();
            }
            0x0215 if START.get().is_some() => {
                cancel();
            }
            0x0201 => {
                let mut start = Point::default();
                if GetCursorPos(&mut start) != 0 {
                    START.set(Some(start));
                    SetCapture(hwnd);
                }
            }
            0x0200 | 0x0202 => {
                let start = START.get()?;
                let mut end = Point::default();
                if GetCursorPos(&mut end) == 0 {
                    cancel();
                    return Some(0);
                }
                if msg == 0x0202 {
                    START.set(None);
                    ReleaseCapture();
                    cancel();
                    if let Err(error) = preview(start, end) {
                        fail(error);
                    }
                } else {
                    let r = window_rect(hwnd)?;
                    let mask =
                        Region::new(CreateRectRgn(0, 0, r.right - r.left, r.bottom - r.top))?;
                    let hole = Region::new(CreateRectRgn(
                        start.x.min(end.x) - r.left,
                        start.y.min(end.y) - r.top,
                        start.x.max(end.x) - r.left,
                        start.y.max(end.y) - r.top,
                    ))?;
                    if CombineRgn(mask.0, mask.0, hole.0, RGN_DIFF) != 0 {
                        mask.apply(hwnd);
                    }
                }
            }
            _ => return None,
        }
        Some(0)
    }
}
