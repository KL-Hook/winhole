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
    fn SetWindowDisplayAffinity(hwnd: isize, affinity: u32) -> i32;
    fn SetWindowTextW(hwnd: isize, title: *const u16) -> i32;
    fn MonitorFromPoint(point: Point, flags: u32) -> isize;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SendMessageW(hwnd: isize, msg: u32, wp: usize, lp: isize) -> isize;
    fn GetClassLongW(hwnd: isize, index: i32) -> u32;
    fn GetFocus() -> isize;
    fn GetCapture() -> isize;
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
enum Target {
    Monitor(isize),
    Window(isize),
    Stored(isize),
}

#[derive(Clone, Copy)]
struct Preview {
    retry: Option<std::time::Instant>,
    failures: u8,
    source: isize,
    monitor: bool,
    thumbnail: isize,
    initial: Rect,
    crop: Rect,
    rectangular_gate: Option<bool>,
    layout: Option<(Rect, Rect)>,
}

thread_local! {
    // 背包仅为当前标签注册 DWM 缩略图。
    static GAME: Cell<isize> = const {Cell::new(0)};
    static POCKETS: RefCell<HashMap<isize,bool>> = RefCell::new(HashMap::new());
    static WATCHER: RefCell<Option<std::process::Child>> = const {RefCell::new(None)};
    static STORED: RefCell<HashMap<isize,(isize,Placement)>> = RefCell::new(HashMap::new());
    static BAG: Cell<isize> = const { Cell::new(0) };
    static TABS: RefCell<Vec<isize>> = const {RefCell::new(Vec::new())};
    static LAST_GATE: Cell<isize> = const { Cell::new(0) };
    static DESKTOP: Cell<bool> = const {Cell::new(false)};
    static SELECTOR: Cell<isize> = const { Cell::new(0) };
    static START: Cell<Option<Point>> = const { Cell::new(None) };
    static CLOCK:Cell<(usize,u32)>=const{Cell::new((0,0))};
    static ACTIVE_AT:Cell<std::time::Instant>=Cell::new(std::time::Instant::now());
    static MAINTENANCE:Cell<Option<std::time::Instant>>=const{Cell::new(None)};
    static REBUILDS:Cell<u64>=const{Cell::new(0)};
    static PREVIEWS: RefCell<HashMap<isize, Preview>> = RefCell::new(HashMap::new());
}

fn schedule(ms: u32) -> bool {
    let (old, interval) = CLOCK.get();
    if interval == ms {
        return true;
    }
    unsafe {
        let id = if ms == 0 { 0 } else { SetTimer(0, 0, ms, 0) };
        if id == 0 && ms != 0 {
            return old != 0;
        }
        CLOCK.set((id, ms));
        if old != 0 {
            KillTimer(0, old);
        }
    }
    true
}

pub(super) fn stats() -> String {
    let (total, gpu) =
        PREVIEWS.with_borrow(|a| (a.len(), a.values().filter(|p| p.thumbnail == 0).count()));
    let (sent, skipped) = capture::counters();
    format!(
        "预览 {total}（WGC {gpu}，DWM {}）\n调度间隔 {} ms（0 表示停止）\n本次运行 WGC 累计提交 {sent}，跳过重复绘制 {skipped}\n重建尝试 {}",
        total - gpu,
        CLOCK.get().1,
        REBUILDS.get()
    )
}

pub(super) fn refresh(id: usize) -> bool {
    if id == 0 || CLOCK.get().0 != id {
        return false;
    }
    let now = std::time::Instant::now();
    let maintain = MAINTENANCE
        .get()
        .is_none_or(|at| now.duration_since(at).as_millis() >= 250);
    if maintain {
        MAINTENANCE.set(Some(now));
    }
    let before = capture::counters().0;
    let mut active = false;
    // 窗口处理可能同步销毁预览，不能跨回调借用列表。
    let handles = PREVIEWS.with_borrow(|a| a.keys().copied().collect::<Vec<_>>());
    for hwnd in handles {
        let Some(p) = PREVIEWS.with_borrow(|a| a.get(&hwnd).copied()) else {
            continue;
        };
        let visible = unsafe {
            IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0
                && (p.monitor || IsIconic(p.source) == 0)
        };
        let fast = visible && p.thumbnail == 0 && p.retry.is_none();
        active |= fast;
        if fast || maintain {
            message(hwnd, false, 0x0113, 1, 0);
        }
    }
    if before != capture::counters().0 {
        ACTIVE_AT.set(now);
    }
    if !PREVIEWS.with_borrow(|a| a.is_empty()) {
        schedule(crate::config::refresh_ms(
            active,
            ACTIVE_AT.get().elapsed().as_millis(),
        ));
    }
    true
}

impl Preview {
    fn failed(self, hwnd: isize) -> bool {
        if self.thumbnail != 0 {
            return false;
        }
        capture::detach(hwnd);
        diagnostics::log("capture_failure");
        let Some(ms) = crate::config::retry_ms(self.failures) else {
            return self.fallback(hwnd);
        };
        PREVIEWS.with_borrow_mut(|a| {
            if let Some(v) = a.get_mut(&hwnd) {
                v.retry = Some(std::time::Instant::now() + std::time::Duration::from_millis(ms));
                v.failures += 1;
            }
        });
        true
    }
    fn target(self) -> Target {
        if self.monitor {
            Target::Monitor(self.source)
        } else {
            Target::Window(self.source)
        }
    }

    fn size(self, hwnd: isize) -> Option<Point> {
        if self.thumbnail == 0 {
            return capture::size(hwnd).map(|(x, y)| Point { x, y });
        }
        let mut size = Point::default();
        (unsafe { DwmQueryThumbnailSourceSize(self.thumbnail, &mut size) } >= 0).then_some(size)
    }

    fn fallback(self, hwnd: isize) -> bool {
        if self.thumbnail != 0 || self.monitor {
            return false;
        }
        capture::detach(hwnd);
        let mut thumbnail = 0;
        unsafe {
            if DwmRegisterThumbnail(hwnd, self.source, &mut thumbnail) < 0 {
                return false;
            }
        }
        PREVIEWS.with_borrow_mut(|all| {
            if let Some(view) = all.get_mut(&hwnd) {
                view.thumbnail = thumbnail;
                view.retry = None;
                view.layout = None;
            }
        });
        update(hwnd)
    }
}

fn update(hwnd: isize) -> bool {
    let Some(p) = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied()) else {
        return false;
    };
    unsafe {
        if !p.monitor && IsWindow(p.source) == 0 {
            return false;
        }
        if (!p.monitor && IsIconic(p.source) != 0) || IsIconic(hwnd) != 0 {
            return true;
        }
        if IsWindowVisible(hwnd) == 0 && p.layout.is_some() {
            return true;
        }
        if let Some(deadline) = p.retry {
            if std::time::Instant::now() < deadline {
                return true;
            }
            REBUILDS.set(REBUILDS.get() + 1);
            if !capture::attach(hwnd, p.source, p.monitor, p.initial) {
                return p.failed(hwnd);
            }
            PREVIEWS.with_borrow_mut(|a| {
                if let Some(v) = a.get_mut(&hwnd) {
                    v.retry = None;
                    v.layout = None;
                }
            });
        }
        let mut client = Rect::default();
        let Some(size) = p.size(hwnd) else {
            return p.failed(hwnd);
        };
        if GetClientRect(hwnd, &mut client) == 0 {
            return false;
        }
        let mut source = p.crop;
        source.right = source.right.min(size.x);
        source.bottom = source.bottom.min(size.y);
        if p.rectangular_gate == Some(false)
            && source.right > source.left
            && source.bottom > source.top
        {
            let [left, top, right, bottom] =
                crate::config::gate_square([source.left, source.top, source.right, source.bottom]);
            source = Rect {
                left,
                top,
                right,
                bottom,
            };
        }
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
        if p.thumbnail == 0 && !capture::draw(hwnd, source, dest) {
            return p.failed(hwnd);
        }
        if p.failures != 0 {
            PREVIEWS.with_borrow_mut(|a| {
                if let Some(v) = a.get_mut(&hwnd) {
                    v.failures = 0;
                }
            });
        }
        if p.layout == Some(layout) && p.retry.is_none() {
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
        if p.thumbnail != 0 && DwmUpdateThumbnailProperties(p.thumbnail, &props) < 0 {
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

fn mapped(hwnd: isize, selection: [i32; 4]) -> Option<(Target, Rect)> {
    if !update(hwnd) {
        return None;
    }
    let p = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied())?;
    let (src, dest) = p.layout?;
    let bounds = |r: Rect| [r.left, r.top, r.right, r.bottom];
    let [left, top, right, bottom] =
        crate::config::map_region(bounds(src), bounds(dest), selection)?;
    Some((
        p.target(),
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
        if DESKTOP.get() {
            let selection = [start.x, start.y, end.x, end.y];
            let (monitor, [left, top, right, bottom]) =
                capture::desktop_selection(selection).ok_or("请在可见桌面内框选。")?;
            return open_region(
                Target::Monitor(monitor),
                Rect {
                    left,
                    top,
                    right,
                    bottom,
                },
            );
        }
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
        open_region(Target::Window(source), crop)
    }
}

fn open_region(source: Target, crop: Rect) -> Result<(), &'static str> {
    open_view(
        source,
        crop,
        [
            i32::MIN,
            0,
            (crop.right - crop.left + 16).clamp(180, 960),
            (crop.bottom - crop.top + 40).clamp(100, 720),
        ],
        if matches!(source, Target::Monitor(_)) {
            "桌面区域 · 仅查看"
        } else {
            "活体截图"
        },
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
    source: Target,
    crop: Rect,
    bounds: [i32; 4],
    title: &str,
    activate: bool,
) -> Result<isize, &'static str> {
    create_view(source, crop, bounds, title, activate, None)
}

pub(super) fn stress_view(source: isize, i: i32) -> Result<isize, &'static str> {
    create_view(
        Target::Window(source),
        FULL,
        [380 + i * 70, 100 + i * 70, 260, 200],
        "压力测试",
        false,
        match i {
            0 => None,
            1 => Some(false),
            _ => Some(true),
        },
    )
}
pub(super) fn counts() -> (usize, usize) {
    PREVIEWS.with_borrow(|a| (a.len(), a.values().filter(|v| v.thumbnail == 0).count()))
}

pub(super) fn gate(copy: bool) {
    let mut pt = Point::default();
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return;
    }
    let target = if copy {
        LAST_GATE.get()
    } else {
        unsafe { GetForegroundWindow() }
    };
    let (radius, rectangular) = state()
        .as_ref()
        .map(|s| (s.radius, s.rectangular))
        .unwrap_or((105, false));
    let (source, crop, shape) =
        if let Some(p) = PREVIEWS.with_borrow(|all| all.get(&target).copied()) {
            (
                p.target(),
                p.crop,
                p.rectangular_gate.unwrap_or(rectangular),
            )
        } else if !copy && foreground_bounds(target).is_some() {
            (Target::Window(target), FULL, rectangular)
        } else {
            fail("请先激活应用或裁剪预览，再创建空间传送门。");
            return;
        };
    let side = (radius * 2).clamp(96, 1024);
    match create_view(
        source,
        crop,
        [pt.x - side / 2, pt.y - side / 2, side, side],
        "空间传送门",
        false,
        Some(shape),
    ) {
        Ok(hwnd) => LAST_GATE.set(hwnd),
        Err(e) => fail(e),
    }
}

fn create_view(
    source: Target,
    crop: Rect,
    bounds: [i32; 4],
    title: &str,
    activate: bool,
    rectangular_gate: Option<bool>,
) -> Result<isize, &'static str> {
    unsafe {
        if crop.right - crop.left < 2 || crop.bottom - crop.top < 2 {
            return Ok(0);
        }
        let hwnd = crate::tray::create_live(false, rectangular_gate.is_some(), bounds);
        if hwnd == 0 {
            return Err("无法创建实时预览窗口。");
        }
        if let Some(square) = rectangular_gate
            && !gate_mask(hwnd, square)
        {
            crate::tray::DestroyWindow(hwnd);
            return Err("无法设置传送门形状。");
        }
        let (source, monitor, prefer_gpu) = match source {
            Target::Stored(h) => (h, false, false),
            Target::Window(h) => (h, false, true),
            Target::Monitor(h) => (h, true, true),
        };
        let mut thumbnail = 0;
        if !(prefer_gpu && capture::attach(hwnd, source, monitor, crop)) {
            if monitor {
                crate::tray::DestroyWindow(hwnd);
                return Err("无法启动桌面捕获，请检查 Windows 版本、屏幕捕获权限和显卡驱动。");
            }
            if DwmRegisterThumbnail(hwnd, source, &mut thumbnail) < 0 {
                crate::tray::DestroyWindow(hwnd);
                return Err("无法预览该窗口，请检查桌面合成或选择其他窗口。");
            }
        }
        PREVIEWS.with_borrow_mut(|all| {
            all.insert(
                hwnd,
                Preview {
                    retry: None,
                    failures: 0,
                    source,
                    monitor,
                    thumbnail,
                    initial: crop,
                    crop,
                    rectangular_gate,
                    layout: None,
                },
            )
        });
        // WGC 主动取帧；DWM 只需检查生命周期和尺寸。
        ACTIVE_AT.set(std::time::Instant::now());
        if !schedule(if thumbnail == 0 {
            16
        } else {
            CLOCK.get().1.clamp(16, 250)
        }) || !update(hwnd)
        {
            crate::tray::DestroyWindow(hwnd);
            return Err("无法启动实时预览。");
        }
        let title: Vec<_> = format!("WinHole · {title}")
            .encode_utf16()
            .chain([0])
            .collect();
        SetWindowTextW(hwnd, title.as_ptr());
        if monitor {
            SetWindowDisplayAffinity(hwnd, 0x11); // WDA_EXCLUDEFROMCAPTURE，避免桌面预览捕获自身。
        }
        ShowWindow(hwnd, if activate { 5 } else { 4 });
        Ok(hwnd)
    }
}

fn storage_key() -> Vec<u16> {
    "WinHole.Storage\0".encode_utf16().collect()
}

fn ensure_watcher() -> std::io::Result<()> {
    use std::process::Command;
    WATCHER.with_borrow_mut(|slot| {
        if let Some(child) = slot
            && child.try_wait()?.is_none()
        {
            return Ok(());
        }
        *slot = Some(
            Command::new(std::env::current_exe()?)
                .arg("--watch-storage")
                .arg(std::process::id().to_string())
                .spawn()?,
        );
        Ok(())
    })
}

fn fields() -> [Vec<u16>; 10] {
    std::array::from_fn(|i| wide(&format!("WinHole.Placement.v1.{i}")))
}

fn save_placement(hwnd: isize, owner: isize, p: &Placement) -> bool {
    let r = p.normal;
    let values = [
        p.flags as i32,
        p.show as i32,
        p.min.x,
        p.min.y,
        p.max.x,
        p.max.y,
        r.left,
        r.top,
        r.right,
        r.bottom,
    ];
    let raw = values.map(|v| (v as u32 as isize).wrapping_add(1));
    if crate::config::recovery_values(raw).is_none() {
        return false;
    }
    let names = fields();
    unsafe {
        // 最后写入收纳标记；只有完整快照才允许移出屏幕。
        if names
            .iter()
            .zip(raw)
            .all(|(key, v)| SetPropW(hwnd, key.as_ptr(), v) != 0)
            && SetPropW(hwnd, storage_key().as_ptr(), owner) != 0
        {
            return true;
        }
        for key in names {
            RemovePropW(hwnd, key.as_ptr());
        }
        false
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SendMessageTimeoutW(
        hwnd: isize,
        msg: u32,
        wp: usize,
        lp: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
    fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, data: isize) -> i32;
}

pub(super) fn recover_storage() {
    unsafe extern "system" fn recover(hwnd: isize, _: isize) -> i32 {
        unsafe {
            let owner = GetPropW(hwnd, storage_key().as_ptr());
            if owner == 0 {
                return 1;
            }
            let raw = fields().map(|k| GetPropW(hwnd, k.as_ptr()));
            if let Some([flags, show, x, y, mx, my, left, top, right, bottom]) =
                crate::config::recovery_values(raw)
            {
                let saved = Placement {
                    length: size_of::<Placement>() as u32,
                    flags: flags as u32,
                    show: show as u32,
                    min: Point { x, y },
                    max: Point { x: mx, y: my },
                    normal: Rect {
                        left,
                        top,
                        right,
                        bottom,
                    },
                };
                apply_placement(hwnd, owner, saved, false);
            }
        }
        1
    }
    unsafe {
        EnumWindows(recover, 0);
    }
}

fn restore(source: isize, focus: bool) {
    let Some((owner, saved)) = STORED.with_borrow(|all| all.get(&source).copied()) else {
        return;
    };
    apply_placement(source, owner, saved, focus);
    if unsafe { GetPropW(source, storage_key().as_ptr()) } != owner {
        STORED.with_borrow_mut(|all| {
            all.remove(&source);
        });
    }
}

fn apply_placement(source: isize, owner: isize, saved: Placement, focus: bool) {
    unsafe {
        let key = storage_key();
        // 窗口销毁后属性随之消失，避免恢复到已复用的句柄。
        if GetPropW(source, key.as_ptr()) != owner {
            return;
        }
        // 先限时发送 WM_NULL，跳过已卡住的窗口，保留其恢复属性。
        if SendMessageTimeoutW(source, 0, 0, 0, 0x23, 250, std::ptr::null_mut()) == 0
            || GetPropW(source, key.as_ptr()) != owner
        {
            return;
        }
        if SetWindowPlacement(source, &saved) == 0 {
            ShowWindow(source, 9);
            let r = saved.normal;
            if SetWindowPos(
                source,
                0,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                0x14,
            ) == 0
            {
                return;
            }
        }
        RemovePropW(source, key.as_ptr());
        for name in fields() {
            RemovePropW(source, name.as_ptr());
        }
        if focus {
            SetForegroundWindow(source);
        }
    }
}

fn restore_all(owner: Option<isize>) {
    let sources = STORED.with_borrow(|all| {
        all.iter()
            .filter_map(|(&s, (h, _))| owner.is_none_or(|o| o == *h).then_some(s))
            .collect::<Vec<_>>()
    });
    for source in sources {
        restore(source, false);
    }
}

fn store(source: isize, owner: isize) -> bool {
    unsafe {
        let key = storage_key();
        let mut saved = Placement {
            length: size_of::<Placement>() as u32,
            ..Default::default()
        };
        if GetPropW(source, key.as_ptr()) != 0
            || GetPropW(source, virtual_property().as_ptr()) != 0
            || GetWindowPlacement(source, &mut saved) == 0
            || ensure_watcher().is_err()
            || !save_placement(source, owner, &saved)
        {
            return false;
        }
        STORED.with_borrow_mut(|all| all.insert(source, (owner, saved)));
        // 保持窗口可见且非最小化，让 DWM 仍可合成缩略图。
        let edge = GetSystemMetrics(76) + GetSystemMetrics(78);
        if SetWindowPos(source, 0, edge + 64, GetSystemMetrics(77), 0, 0, 0x15) != 0
            && window_rect(source).is_some_and(|r| r.left >= edge)
        {
            return true;
        }
        restore(source, true);
        false
    }
}

fn refresh_tabs(hwnd: isize, requested: Option<isize>, close: bool) {
    let Some(current) = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied()) else {
        return;
    };
    if close {
        restore(current.source, true);
    }
    let mut tabs = TABS.with_borrow(Clone::clone);
    let before = tabs.len();
    tabs.retain(|&s| {
        if unsafe { IsWindow(s) } == 0 {
            STORED.with_borrow_mut(|all| all.remove(&s));
            return false;
        }
        !(close && s == current.source)
    });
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
        clear_keys(hwnd);
        end_drag(hwnd);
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
                        crop: current.initial,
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
    let hwnd = BAG.get();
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
    add_tab(source, hwnd, [i32::MIN, 0, 760, 480]);
}

fn add_tab(source: isize, mut hwnd: isize, bounds: [i32; 4]) {
    if hwnd == 0 {
        hwnd = match open_view(Target::Stored(source), FULL, bounds, "窗口背包", true) {
            Ok(h) => h,
            Err(e) => {
                fail(e);
                return;
            }
        };
        BAG.set(hwnd);
    }
    refresh_tabs(hwnd, Some(source), false);
    if !TABS.with_borrow(|tabs| tabs.contains(&source)) {
        return;
    }
    if !STORED.with_borrow(|all| all.contains_key(&source)) && !store(source, hwnd) {
        refresh_tabs(hwnd, None, true);
        fail("无法收纳该窗口，已取消添加。");
        return;
    }
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, 9);
        }
        SetForegroundWindow(hwnd);
    }
}

pub(super) fn floating(pocket: bool) {
    let source = unsafe { GetForegroundWindow() };
    if !pocket && GAME.get() != 0 {
        unsafe {
            crate::tray::DestroyWindow(GAME.get());
        }
        return;
    }
    if pocket {
        let mut pt = Point::default();
        let hovered = unsafe {
            if GetCursorPos(&mut pt) != 0 {
                GetAncestor(WindowFromPoint(pt), GA_ROOT)
            } else {
                0
            }
        };
        let owner = STORED.with_borrow(|all| all.get(&source).map(|v| v.0).unwrap_or(0));
        if let Some(hwnd) = [hovered, source, owner]
            .into_iter()
            .find(|h| POCKETS.with_borrow(|all| all.contains_key(h)))
        {
            unsafe {
                crate::tray::DestroyWindow(hwnd);
            }
            return;
        }
    }
    let Some((screen, _)) = foreground_bounds(source) else {
        fail("请先激活游戏或应用窗口。");
        return;
    };
    let (title, w, h) = if pocket {
        ("口袋窗口", 192, 139)
    } else {
        ("游戏小窗", 496, 310)
    };
    let mut bounds = [screen.right - w - 16, screen.top + 16, w, h];
    if pocket {
        let windows = POCKETS.with_borrow(|all| all.keys().copied().collect::<Vec<_>>());
        let occupied = windows
            .into_iter()
            .filter_map(window_rect)
            .map(|r| [r.left, r.top, r.right, r.bottom])
            .collect::<Vec<_>>();
        bounds = crate::config::pocket_slot(
            [screen.left, screen.top, screen.right, screen.bottom],
            &occupied,
        );
    }
    open_float(source, pocket, bounds, title);
}

fn open_float(source: isize, pocket: bool, bounds: [i32; 4], title: &str) {
    let target = if pocket {
        Target::Stored(source)
    } else {
        Target::Window(source)
    };
    match open_view(target, FULL, bounds, title, pocket) {
        Ok(hwnd) if !pocket => GAME.set(hwnd),
        Ok(hwnd) if store(source, hwnd) => {
            POCKETS.with_borrow_mut(|all| all.insert(hwnd, false));
        }
        Ok(hwnd) => {
            unsafe {
                crate::tray::DestroyWindow(hwnd);
            }
            fail("无法收纳该窗口，已取消创建口袋。");
        }
        Err(e) => fail(e),
    }
}

// 预览、圆门、矩形门、游戏、口袋、普通标签、活动标签、展开口袋。
const VIEW: i32 = 0;
const ROUND: i32 = 1;
const SQUARE: i32 = 2;
const GAME_VIEW: i32 = 3;
const POCKET: i32 = 4;
const TAB: i32 = 5;
const ACTIVE_TAB: i32 = 6;
const EXPANDED: i32 = 7;

fn layout_marker(source: isize, create: bool) -> isize {
    // 标记随原窗口销毁，避免 HWND 复用时收纳错误的窗口。
    let key = wide("WinHole.Layout.Source.1");
    unsafe {
        let old = GetPropW(source, key.as_ptr());
        if old != 0 || !create {
            return old;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as isize
            & isize::MAX;
        if SetPropW(source, key.as_ptr(), stamp) == 0 {
            0
        } else {
            stamp
        }
    }
}

pub(super) fn layout(save: bool) -> Result<String, String> {
    use crate::config::LayoutRow;
    use std::fs;
    let path = crate::config::config_path()?.with_file_name("layout.txt");
    if save {
        let views = PREVIEWS.with_borrow(Clone::clone);
        if views.is_empty() {
            return Err("没有可保存的预览，原布局未更改。".into());
        }
        let mut text = String::from("WinHole-1\n");
        let edges = |r: Rect| [r.left, r.top, r.right, r.bottom];
        for (hwnd, p) in views {
            if unsafe { IsIconic(hwnd) } != 0 {
                return Err("请先还原最小化的预览窗口再保存。".into());
            }
            let r = window_rect(hwnd).ok_or("无法读取预览位置。")?;
            let bounds = [r.left, r.top, r.right - r.left, r.bottom - r.top];
            let mut push = |source, kind| -> Result<(), String> {
                let marker = if p.monitor {
                    0
                } else {
                    layout_marker(source, true)
                };
                if !p.monitor && marker == 0 {
                    return Err("无法标记源窗口，原布局未更改。".into());
                }
                text.push_str(
                    &LayoutRow {
                        kind,
                        source,
                        marker,
                        bounds,
                        initial: edges(p.initial),
                        crop: edges(p.crop),
                    }
                    .encode(),
                );
                Ok(())
            };
            if hwnd == BAG.get() {
                for source in TABS.with_borrow(Clone::clone) {
                    push(source, if source == p.source { ACTIVE_TAB } else { TAB })?;
                }
            } else {
                let kind = if hwnd == GAME.get() {
                    GAME_VIEW
                } else if let Some(expanded) = POCKETS.with_borrow(|a| a.get(&hwnd).copied()) {
                    if expanded { EXPANDED } else { POCKET }
                } else {
                    match p.rectangular_gate {
                        Some(true) => SQUARE,
                        Some(false) => ROUND,
                        None => VIEW,
                    }
                };
                push(p.source, kind)?;
            }
        }
        let rows = LayoutRow::decode(&text).ok_or("布局尺寸或数量超出限制，原布局未更改。")?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| fs::write(&tmp, text))
            .and_then(|_| fs::rename(&tmp, &path))
            .map_err(|e| format!("布局保存失败：{e}"))?;
        return Ok(format!(
            "已保存 {} 项。重启 WinHole 后从托盘恢复，请保持源窗口打开。",
            rows.len()
        ));
    }
    if !PREVIEWS.with_borrow(|a| a.is_empty()) {
        return Err("为避免重复收纳，请先关闭当前预览、背包和口袋窗口再恢复。".into());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("请先保存布局。读取失败：{e}"))?;
    let mut rows = LayoutRow::decode(&text).ok_or("布局文件损坏或版本不符。")?;
    // 先创建同源视图，再收纳，保留背包标签顺序。
    rows.sort_by_key(|r| r.kind >= POCKET);
    let mut restored = 0;
    let mut active = None;
    for row in &rows {
        let source = row.source;
        let monitor = row.marker == 0;
        if monitor {
            let mut info = MonitorInfo {
                size: size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            if source < 0 {
                if !capture::matches_desktop(source) {
                    continue;
                }
            } else if unsafe { GetMonitorInfoW(source, &mut info) } == 0 {
                continue;
            }
        } else if layout_marker(source, false) != row.marker || foreground_bounds(source).is_none()
        {
            continue;
        }
        let mut bounds = row.bounds;
        if unsafe {
            MonitorFromPoint(
                Point {
                    x: bounds[0] + bounds[2] / 2,
                    y: bounds[1] + bounds[3] / 2,
                },
                0,
            )
        } == 0
        {
            bounds[0] = 16;
            bounds[1] = 16;
        }
        let rect = |[left, top, right, bottom]: [i32; 4]| Rect {
            left,
            top,
            right,
            bottom,
        };
        let hwnd = match row.kind {
            TAB | ACTIVE_TAB => {
                add_tab(source, BAG.get(), bounds);
                if !TABS.with_borrow(|t| t.contains(&source)) {
                    continue;
                }
                if row.kind == ACTIVE_TAB {
                    active = Some(*row);
                }
                restored += 1;
                continue;
            }
            POCKET | EXPANDED => {
                open_float(source, true, bounds, "口袋窗口");
                let Some(hwnd) = STORED.with_borrow(|a| a.get(&source).map(|v| v.0)) else {
                    continue;
                };
                POCKETS.with_borrow_mut(|a| a.insert(hwnd, row.kind == EXPANDED));
                hwnd
            }
            GAME_VIEW => {
                if GAME.get() != 0 {
                    continue;
                }
                open_float(source, false, bounds, "游戏小窗");
                if GAME.get() == 0 {
                    continue;
                }
                GAME.get()
            }
            _ => {
                let target = if monitor {
                    Target::Monitor(source)
                } else {
                    Target::Window(source)
                };
                let shape = (row.kind != VIEW).then_some(row.kind == SQUARE);
                let title = if shape.is_some() {
                    "空间传送门"
                } else if monitor {
                    "桌面区域 · 仅查看"
                } else {
                    "活体截图"
                };
                let Ok(hwnd) = create_view(target, rect(row.crop), bounds, title, false, shape)
                else {
                    continue;
                };
                if shape.is_some() {
                    LAST_GATE.set(hwnd);
                }
                hwnd
            }
        };
        PREVIEWS.with_borrow_mut(|a| {
            if let Some(p) = a.get_mut(&hwnd) {
                p.initial = rect(row.initial);
                p.crop = rect(row.crop);
            }
        });
        update(hwnd);
        restored += 1;
    }
    if let Some(row) = active {
        let hwnd = BAG.get();
        refresh_tabs(hwnd, Some(row.source), false);
        let [left, top, right, bottom] = row.crop;
        PREVIEWS.with_borrow_mut(|a| {
            if let Some(p) = a.get_mut(&hwnd)
                && p.source == row.source
            {
                p.crop = Rect {
                    left,
                    top,
                    right,
                    bottom,
                };
            }
        });
        update(hwnd);
    }
    Ok(format!(
        "已恢复 {restored} 项，跳过 {} 项。已关闭、最小化或不可访问的源窗口无法恢复。",
        rows.len() - restored
    ))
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
        if POCKETS.with_borrow(|all| all.get(&hwnd).copied()) != Some(!near) {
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
            POCKETS.with_borrow_mut(|all| {
                if let Some(expanded) = all.get_mut(&hwnd) {
                    *expanded = near;
                }
            });
        }
    }
}

pub(crate) fn cleanup() {
    cancel();
    restore_all(None);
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

pub(crate) fn select(desktop: bool) {
    if cancel() {
        return;
    }
    unsafe {
        let hwnd =
            crate::tray::create_live(true, false, [76, 77, 78, 79].map(|i| GetSystemMetrics(i)));
        if hwnd == 0 || SetLayeredWindowAttributes(hwnd, 0, 105, 2) == 0 {
            if hwnd != 0 {
                crate::tray::DestroyWindow(hwnd);
            }
            fail("无法启动框选。");
            return;
        }
        DESKTOP.set(desktop);
        SELECTOR.set(hwnd);
        ShowWindow(hwnd, 5);
        SetForegroundWindow(hwnd);
    }
}

#[derive(Clone, Copy)]
struct Drag {
    view: isize,
    source: isize,
    target: isize,
    last: isize,
}

thread_local! {
    static KEY_TARGET: Cell<Option<(isize,isize,isize)>> = const {Cell::new(None)};
    static HELD: RefCell<HashMap<usize,isize>> = RefCell::new(HashMap::new());
    static DRAG: Cell<Option<Drag>> = const {Cell::new(None)};
}

fn end_drag(hwnd: isize) {
    if let Some(d) = DRAG.get().filter(|d| d.view == hwnd) {
        DRAG.set(None);
        unsafe {
            if GetAncestor(d.target, GA_ROOT) == d.source {
                PostMessageW(d.target, 0x0202, 0, d.last);
            }
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
        }
    }
}

fn drag_motion(mut drag: Drag, lp: isize) {
    let Some(p) = PREVIEWS.with_borrow(|all| all.get(&drag.view).copied()) else {
        return;
    };
    let Some((_, dest)) = p.layout else { return };
    if p.source != drag.source || dest.right <= dest.left || dest.bottom <= dest.top {
        return;
    }
    let x = (lp as i16 as i32).clamp(dest.left, dest.right - 1);
    let y = ((lp >> 16) as i16 as i32).clamp(dest.top, dest.bottom - 1);
    let Some((_, pixel)) = mapped(drag.view, [x, y, x + 1, y + 1]) else {
        return;
    };
    let Some(rect) = window_rect(drag.source) else {
        return;
    };
    let mut pt = Point {
        x: rect.left + pixel.left,
        y: rect.top + pixel.top,
    };
    unsafe {
        if GetAncestor(drag.target, GA_ROOT) != drag.source
            || ScreenToClient(drag.target, &mut pt) == 0
        {
            return;
        }
        let Some(coords) = crate::config::mouse_coords(pt.x, pt.y) else {
            return;
        };
        if coords != drag.last && PostMessageW(drag.target, 0x0200, 1, coords) != 0 {
            drag.last = coords;
            DRAG.set(Some(drag));
        }
    }
}

pub(super) fn over_preview(pt: Point) -> bool {
    let hwnd = unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) };
    PREVIEWS.with(|all| {
        all.try_borrow()
            .is_ok_and(|views| views.contains_key(&hwnd))
    })
}

fn clear_keys(hwnd: isize) {
    if let Some((_, source, target)) = KEY_TARGET.get().filter(|k| k.0 == hwnd) {
        KEY_TARGET.set(None);
        let held = HELD.take();
        if unsafe { GetAncestor(target, GA_ROOT) } == source {
            for (key, lp) in held {
                unsafe {
                    PostMessageW(target, 0x101, key, lp | 0xc0000000u32 as isize);
                }
            }
        }
    }
}

fn source_input(hwnd: isize, lp: isize, msg: u32, wp: usize) {
    let wheel = matches!(msg, 0x020a | 0x020e);
    let mut pos = Point {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    };
    if wheel && unsafe { ScreenToClient(hwnd, &mut pos) } == 0 {
        return;
    }
    let Point { x, y } = pos;
    // 桌面区域可能随遮挡变化，不向其中的应用转发输入。
    let Some((Target::Window(source), pixel)) = mapped(hwnd, [x, y, x + 1, y + 1]) else {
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
                // 滚轮使用屏幕坐标，去掉用于转发的 Ctrl，避免触发页面缩放。
                if wheel {
                    if let Some(coords) = crate::config::mouse_coords(screen.x, screen.y) {
                        PostMessageW(target, msg, wp & !8, coords);
                    }
                    return;
                }
                let Some(coords) = crate::config::mouse_coords(point.x, point.y) else {
                    return;
                };
                if msg == 0x0204 {
                    if PostMessageW(target, msg, 2, coords) != 0 {
                        PostMessageW(target, 0x0205, 0, coords);
                    }
                    return;
                }
                SetCapture(hwnd);
                if GetCapture() == hwnd {
                    let down = if msg == 0x0203 && GetClassLongW(target, -26) & 8 != 0 {
                        msg
                    } else {
                        0x0201
                    };
                    if PostMessageW(target, down, 1, coords) != 0 {
                        if KEY_TARGET.get() != Some((hwnd, source, target)) {
                            clear_keys(hwnd);
                        }
                        KEY_TARGET.set(Some((hwnd, source, target)));
                        DRAG.set(Some(Drag {
                            view: hwnd,
                            source,
                            target,
                            last: coords,
                        }));
                    } else {
                        ReleaseCapture();
                    }
                }
                return;
            }
            target = child;
        }
    }
}

fn gate_mask(hwnd: isize, rectangular: bool) -> bool {
    let Some(r) = window_rect(hwnd) else {
        return false;
    };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    unsafe {
        let handle = if rectangular {
            CreateRectRgn(0, 0, w, h)
        } else {
            CreateEllipticRgn(0, 0, w, h)
        };
        Region::new(handle).is_some_and(|region| region.apply(hwnd))
    }
}

fn gate_input(hwnd: isize, rectangular: bool, msg: u32, wp: usize, lp: isize) -> bool {
    unsafe {
        match msg {
            0x0201 if wp & 4 != 0 => {
                let mut pt = Point::default();
                if GetCursorPos(&mut pt) != 0 {
                    let pos = ((pt.y as u16 as isize) << 16) | pt.x as u16 as isize;
                    SendMessageW(hwnd, 0x00a1, 2, pos);
                }
            }
            0x0201 => source_input(hwnd, lp, msg, wp),
            0x0204 => {
                if gate_mask(hwnd, !rectangular) {
                    PREVIEWS.with_borrow_mut(|all| {
                        if let Some(p) = all.get_mut(&hwnd) {
                            p.rectangular_gate = Some(!rectangular);
                        }
                    });
                    update(hwnd);
                }
            }
            0x0207 => {
                crate::tray::DestroyWindow(hwnd);
                return true;
            }
            0x020a => {
                if let Some(r) = window_rect(hwnd) {
                    let width = r.right - r.left;
                    let side = (width + (wp >> 16) as i16 as i32 / 5).clamp(64, 2048);
                    let d = (width - side) / 2;
                    if SetWindowPos(hwnd, 0, r.left + d, r.top + d, side, side, 0x14) != 0 {
                        gate_mask(hwnd, rectangular);
                    }
                }
            }
            _ => return false,
        }
    }
    LAST_GATE.set(hwnd);
    true
}

#[derive(Clone, Copy)]
struct EditView {
    hwnd: isize,
    thumbnail: isize,
    start: [i32; 2],
    src: [i32; 4],
    dst: [i32; 4],
    crop: bool,
}
thread_local! {static EDIT:Cell<Option<EditView>>=const {Cell::new(None)};}

fn edit_view(hwnd: isize, msg: u32, wp: usize, lp: isize) -> bool {
    let active = EDIT.get().filter(|e| e.hwnd == hwnd);
    if active.is_none()
        && (wp & 12 != 12
            || !matches!(msg, 0x201 | 0x203 | 0x204 | 0x206 | 0x207 | 0x20a)
            || DRAG.get().is_some())
    {
        return false;
    }
    let Some(p) = PREVIEWS.with_borrow(|all| all.get(&hwnd).copied()) else {
        return false;
    };
    let mut point = Point {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    };
    let set = |crop| {
        PREVIEWS.with_borrow_mut(|all| {
            if let Some(view) = all.get_mut(&hwnd) {
                view.crop = crop;
            }
        });
        update(hwnd);
    };
    let rect = |[left, top, right, bottom]: [i32; 4]| Rect {
        left,
        top,
        right,
        bottom,
    };
    unsafe {
        let edit = if let Some(e) = active {
            if matches!(msg, 2 | 8 | 0x1f | 0x215)
                || e.thumbnail != p.thumbnail
                || (msg == 0x100 && wp == 27)
            {
                EDIT.set(None);
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                return false;
            }
            let up = if e.crop { 0x205 } else { 0x202 };
            if msg != 0x200 && msg != up {
                return (0x201..=0x20e).contains(&msg);
            }
            if msg == up {
                EDIT.set(None);
                ReleaseCapture();
            }
            if e.crop {
                if msg == up
                    && (point.x - e.start[0]).abs() >= 3
                    && (point.y - e.start[1]).abs() >= 3
                    && let Some(r) = crate::config::map_region(
                        e.src,
                        e.dst,
                        [e.start[0], e.start[1], point.x, point.y],
                    )
                {
                    set(rect(r));
                }
                return true;
            }
            e
        } else {
            clear_keys(hwnd);
            if p.rectangular_gate.is_some() {
                LAST_GATE.set(hwnd);
            }
            if msg == 0x207 {
                set(p.initial);
                return true;
            }
            if msg == 0x20a && ScreenToClient(hwnd, &mut point) == 0 {
                return true;
            }
            let Some((src, dst)) = p.layout else {
                return true;
            };
            if point.x < dst.left
                || point.x >= dst.right
                || point.y < dst.top
                || point.y >= dst.bottom
            {
                return true;
            }
            let bounds = |r: Rect| [r.left, r.top, r.right, r.bottom];
            let e = EditView {
                hwnd,
                thumbnail: p.thumbnail,
                start: [point.x, point.y],
                src: bounds(src),
                dst: bounds(dst),
                crop: matches!(msg, 0x204 | 0x206),
            };
            if msg != 0x20a {
                SetCapture(hwnd);
                if GetCapture() == hwnd {
                    EDIT.set(Some(e));
                }
                return true;
            }
            e
        };
        let delta = [point.x - edit.start[0], point.y - edit.start[1]];
        let wheel = if msg == 0x20a { (wp >> 16) as i16 } else { 0 };
        if let Some(size) = p.size(hwnd)
            && let Some(r) = crate::config::viewport(
                edit.src,
                edit.dst,
                [size.x, size.y],
                edit.start,
                delta,
                wheel,
            )
        {
            set(rect(r));
        }
    }
    true
}

pub(crate) fn message(
    hwnd: isize,
    selector: bool,
    msg: u32,
    wp: usize,
    lp: isize,
) -> Option<isize> {
    unsafe {
        if !selector && edit_view(hwnd, msg, wp, lp) {
            return Some(0);
        }
        if let Some(d) = DRAG.get().filter(|d| d.view == hwnd) {
            match msg {
                0x0200 | 0x0202 => {
                    drag_motion(d, lp);
                    if msg == 0x0202 || wp & 1 == 0 {
                        end_drag(hwnd);
                    }
                    return Some(0);
                }
                0x0002 | 0x0008 | 0x001f | 0x0215 => end_drag(hwnd),
                _ => {}
            }
        }
        if matches!(msg, 0x0002 | 0x0008 | 0x001f) {
            clear_keys(hwnd);
        }
        if matches!(msg, 0x0100 | 0x0101)
            && GetFocus() == hwnd
            && let Some((_, source, target)) = KEY_TARGET.get().filter(|k| k.0 == hwnd)
        {
            if GetAncestor(target, GA_ROOT) != source || IsWindowEnabled(target) == 0 || wp == 27 {
                clear_keys(hwnd);
                return Some(0);
            }
            if msg == 0x100 {
                if PostMessageW(target, msg, wp, lp) != 0 {
                    HELD.with_borrow_mut(|keys| keys.insert(wp, lp));
                }
            } else if HELD.with_borrow_mut(|keys| keys.remove(&wp)).is_some() {
                PostMessageW(target, msg, wp, lp);
            }
            return Some(0);
        }
        let gate = PREVIEWS.with_borrow(|all| all.get(&hwnd).and_then(|p| p.rectangular_gate));
        if !selector
            && ((matches!(msg, 0x020a | 0x020e | 0x0204 | 0x0206) && wp & 8 != 0)
                || (msg == 0x0203 && (wp & 8 != 0 || gate.is_some()) && wp & 4 == 0))
        {
            source_input(hwnd, lp, if msg == 0x206 { 0x204 } else { msg }, wp);
            return Some(0);
        }
        if matches!(msg, 0x0201 | 0x0204 | 0x0207 | 0x020a)
            && let Some(shape) =
                PREVIEWS.with_borrow(|all| all.get(&hwnd).and_then(|p| p.rectangular_gate))
            && gate_input(hwnd, shape, msg, wp, lp)
        {
            return Some(0);
        }
        match msg {
            0x0002 => {
                if LAST_GATE.get() == hwnd {
                    LAST_GATE.set(PREVIEWS.with_borrow(|all| {
                        let Some(old) = all.get(&hwnd) else { return 0 };
                        all.iter()
                            .find_map(|(&id, p)| {
                                (id != hwnd
                                    && p.rectangular_gate.is_some()
                                    && p.monitor == old.monitor
                                    && p.source == old.source)
                                    .then_some(id)
                            })
                            .unwrap_or(0)
                    }));
                }
                if selector {
                    SELECTOR.set(0);
                    START.set(None);
                } else if let Some(p) = PREVIEWS.with_borrow_mut(|all| all.remove(&hwnd)) {
                    if BAG.get() == hwnd {
                        BAG.set(0);
                        TABS.set(Vec::new());
                        restore_all(Some(hwnd));
                    }
                    if GAME.get() == hwnd {
                        GAME.set(0);
                    }
                    if POCKETS.with_borrow_mut(|all| all.remove(&hwnd)).is_some() {
                        restore(p.source, true);
                    }
                    if PREVIEWS.with_borrow(|a| a.is_empty()) {
                        schedule(0);
                    }
                    if p.thumbnail == 0 {
                        capture::detach(hwnd);
                    } else {
                        DwmUnregisterThumbnail(p.thumbnail);
                    }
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
                if msg == 0x0113 && POCKETS.with_borrow(|all| all.contains_key(&hwnd)) {
                    pocket_tick(hwnd, false);
                }
                if msg == 0x0113 && BAG.get() == hwnd {
                    refresh_tabs(hwnd, None, false);
                }
                if PREVIEWS.with_borrow(|all| all.contains_key(&hwnd)) && !update(hwnd) {
                    crate::tray::DestroyWindow(hwnd);
                }
            }
            0x0201 if !selector && wp & 0x0008 != 0 => source_input(hwnd, lp, msg, wp),
            0x0201 if POCKETS.with_borrow(|all| all.contains_key(&hwnd)) => {
                crate::tray::DestroyWindow(hwnd);
            }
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
