use super::*;
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static DIR: OnceLock<PathBuf> = OnceLock::new();
#[repr(C)]
#[derive(Default)]
struct Memory {
    size: u32,
    faults: u32,
    peak: usize,
    working: usize,
    quotas: [usize; 4],
    page: usize,
    peak_page: usize,
    private: usize,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn K32GetProcessMemoryInfo(process: isize, m: *mut Memory, size: u32) -> i32;
    fn GetProcessHandleCount(process: isize, n: *mut u32) -> i32;
    fn GetProcessTimes(
        process: isize,
        created: *mut u64,
        exit: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn GetGuiResources(process: isize, flags: u32) -> u32;
    fn PeekMessageW(msg: *mut Msg, hwnd: isize, lo: u32, hi: u32, remove: u32) -> i32;
}
fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
pub(super) fn log(event: &str) -> bool {
    let Some(dir) = DIR.get() else { return false };
    let path = dir.join("runtime.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= 2 * 1024 * 1024)
        && fs::rename(&path, dir.join("previous.log")).is_err()
    {
        return false;
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{} pid={} {event}", stamp(), std::process::id()))
        .is_ok()
}
fn sample(stage: &str) -> bool {
    let mut mem = Memory {
        size: size_of::<Memory>() as u32,
        ..Default::default()
    };
    let (mut handles, mut created, mut exit, mut kernel, mut user) = (0, 0, 0, 0, 0);
    let (gdi, ui) = unsafe {
        if K32GetProcessMemoryInfo(-1, &mut mem, mem.size) == 0
            || GetProcessHandleCount(-1, &mut handles) == 0
            || GetProcessTimes(-1, &mut created, &mut exit, &mut kernel, &mut user) == 0
        {
            log("sample_error");
            return false;
        }
        (GetGuiResources(-1, 0), GetGuiResources(-1, 1))
    };
    let (views, wgc) = live::counts();
    let (sent, skipped) = capture::counters();
    log(&format!(
        "{stage} working_kib={} private_kib={} cpu_ms={} handles={handles} gdi={gdi} user={ui} views={views} wgc={wgc} sent={sent} skipped={skipped}",
        mem.working / 1024,
        mem.private / 1024,
        (kernel + user) / 10000
    ))
}

pub(super) struct Session {
    timer: usize,
}
impl Session {
    pub(super) fn start(stress: bool) -> Self {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            let dir = PathBuf::from(base).join("WinHole/Diagnostics");
            if fs::create_dir_all(&dir).is_ok() {
                let marker = dir.join("running");
                let _ = DIR.set(dir);
                if marker.exists() {
                    log("previous_unclean_exit");
                }
                let _ = fs::write(marker, stamp().to_string());
                std::panic::set_hook(Box::new(|info| {
                    let line = info.location().map_or(0, |l| l.line());
                    log(&format!("panic line={line}"));
                }));
                log(if stress { "stress_start" } else { "start" });
            }
        }
        Self {
            timer: if stress || DIR.get().is_none() {
                0
            } else {
                unsafe { SetTimer(0, 0, 10000, 0) }
            },
        }
    }
    pub(super) fn tick(&self, id: usize) -> bool {
        if id == 0 || id != self.timer {
            return false;
        }
        sample("sample");
        true
    }
    pub(super) fn stress(&self, rounds: u32) -> i32 {
        if !sample("baseline") {
            return 4;
        }
        let source = crate::tray::create_live(false, false, [20, 100, 320, 240]);
        if source == 0 {
            log("source_failed");
            return 1;
        }
        unsafe {
            ShowWindow(source, 4);
        }
        // 用自建窗口验证真实命中区域，避免只检查预览计数而漏掉基础开孔回归。
        let Some(rect) = window_rect(source) else {
            return 1;
        };
        let center = Point {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        let window = FixedWindow {
            hwnd: source,
            original: None,
            backdrop: suspend_backdrop(source),
            last_rect: rect,
            holes: vec![Portal {
                id: 1,
                center,
                radius: 40,
                rectangular: false,
            }],
        };
        let marked = unsafe {
            SetPropW(
                source,
                TARGET_PROPERTY.as_ptr(),
                std::process::id() as isize,
            ) != 0
        };
        let open = marked
            && apply_fixed(&window, rect)
            && pump(60)
            && unsafe { GetAncestor(WindowFromPoint(center), GA_ROOT) != source };
        release_fixed(window);
        if !open || !pump(60) || unsafe { GetAncestor(WindowFromPoint(center), GA_ROOT) != source }
        {
            log("hole_hit_test_failed");
            unsafe {
                crate::tray::DestroyWindow(source);
            }
            return 1;
        }
        log("hole_hit_test_passed");
        let mut passed = 0;
        for round in 1..=rounds {
            let mut windows = Vec::new();
            for i in 0..3 {
                match live::stress_view(source, i) {
                    Ok(h) if h != 0 => windows.push(h),
                    _ => break,
                }
            }
            let mut ok = windows.len() == 3
                && pump(350)
                && live::counts().0 == 3
                && sample(&format!("active round={round}"));
            for h in windows {
                unsafe {
                    ok &= crate::tray::DestroyWindow(h) != 0;
                }
            }
            if !ok
                || !pump(50)
                || live::counts().0 != 0
                || !sample(&format!("released round={round}"))
            {
                break;
            }
            passed += 1;
        }
        unsafe {
            crate::tray::DestroyWindow(source);
        }
        let ok = passed == rounds;
        if !log(&format!(
            "stress_end passed={passed} rounds={rounds} ok={ok}"
        )) {
            return 4;
        }
        if ok { 0 } else { 1 }
    }
}
fn pump(ms: u64) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        let mut msg: Msg = unsafe { std::mem::zeroed() };
        unsafe {
            if PeekMessageW(&mut msg, 0, 0, 0, 1) == 0 {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            if msg.message == 0x12 || msg.message == 0x10 {
                return false;
            }
            if msg.hwnd == 0 && msg.message == WM_TIMER {
                live::refresh(msg.wparam);
            } else {
                DispatchMessageW(&msg);
            }
        }
    }
    true
}
impl Drop for Session {
    fn drop(&mut self) {
        if self.timer != 0 {
            unsafe {
                KillTimer(0, self.timer);
            }
        }
        if !std::thread::panicking()
            && let Some(dir) = DIR.get()
        {
            log("session_end");
            let _ = fs::remove_file(dir.join("running"));
        }
    }
}
