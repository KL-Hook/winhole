use super::Rect;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_FAIL, HWND, RECT, RPC_E_CHANGED_MODE},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::HMONITOR,
        },
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop, *},
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::{Interface, Result, factory},
};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
type Key = (bool, isize);
thread_local! {
    static VIEWS: RefCell<HashMap<isize, View>> = RefCell::new(HashMap::new());
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

struct Source {
    key: Key,
    item: GraphicsCaptureItem,
    closed: Arc<AtomicBool>,
    token: i64,
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    size: SizeInt32,
    last_poll: Option<std::time::Instant>,
    revision: u64,
    image: Option<(ID2D1Bitmap1, ID3D11Texture2D)>,
    dc: ID2D1DeviceContext,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    runtime: IDirect3DDevice,
    factory: IDXGIFactory2,
    _apartment: Apartment,
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

impl Source {
    fn new(key: Key, shared: Option<&Self>) -> Result<Self> {
        unsafe {
            match RoInitialize(RO_INIT_SINGLETHREADED) {
                Err(e) if e.code() == RPC_E_CHANGED_MODE => RoInitialize(RO_INIT_MULTITHREADED)?,
                result => result?,
            }
            let apartment = Apartment;
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = if key.0 {
                interop.CreateForMonitor(HMONITOR(key.1 as _))?
            } else {
                interop.CreateForWindow(HWND(key.1 as _))?
            };
            let size = item.Size()?;
            if size.Width <= 0 || size.Height <= 0 {
                return Err(E_FAIL.into());
            }
            // 各屏位图必须属于同一 D2D 资源域，才能直接绘入一个交换链。
            let (device, context, dc, runtime, factory) = if let Some(s) = shared {
                (
                    s.device.clone(),
                    s.context.clone(),
                    s.dc.clone(),
                    s.runtime.clone(),
                    s.factory.clone(),
                )
            } else {
                let (mut device, mut context) = (None, None);
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?;
                let device = device.ok_or(E_FAIL)?;
                let context = context.ok_or(E_FAIL)?;
                let dxgi: IDXGIDevice = device.cast()?;
                let factory = dxgi.GetAdapter()?.GetParent()?;
                let dc = D2D1CreateDevice(&dxgi, None)?
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
                dc.SetDpi(96., 96.);
                let runtime: IDirect3DDevice =
                    CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
                (device, context, dc, runtime, factory)
            };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&runtime, FORMAT, 2, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            let closed = Arc::new(AtomicBool::new(false));
            let flag = closed.clone();
            let token = item.Closed(&TypedEventHandler::new(move |_, _| {
                flag.store(true, Ordering::Relaxed);
                Ok(())
            }))?;
            let source = Self {
                key,
                item,
                closed,
                token,
                session,
                pool,
                size,
                last_poll: None,
                revision: 0,
                image: None,
                dc,
                context,
                device,
                runtime,
                factory,
                _apartment: apartment,
            };
            source.session.StartCapture()?;
            Ok(source)
        }
    }

    fn poll(&mut self) -> Result<()> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(E_FAIL.into());
        }
        // 共用帧池的多个定时器常在同一批消息中触发。
        let now = std::time::Instant::now();
        if self
            .last_poll
            .is_some_and(|at| now.duration_since(at).as_millis() < 8)
        {
            return Ok(());
        }
        self.last_poll = Some(now);
        let frame = match self.pool.TryGetNextFrame() {
            Ok(frame) => frame,
            // windows-rs 将成功返回的空接口映射为 Error::empty()。
            Err(e) if e.code().is_ok() => return Ok(()),
            Err(e) => return Err(e),
        };
        let size = frame.ContentSize()?;
        if size != self.size {
            frame.Close()?;
            drop(frame);
            if size.Width > 0 && size.Height > 0 {
                self.pool.Recreate(&self.runtime, FORMAT, 2, size)?;
                self.size = size;
                self.image = None;
                self.revision = self.revision.wrapping_add(1);
            }
            return Ok(());
        }
        unsafe {
            // 使用自有 GPU 位图，归还池帧后其他预览仍可使用上一帧。
            let (_, texture) = match &self.image {
                Some(image) => image,
                None => {
                    let bitmap = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: size.Width as _,
                            height: size.Height as _,
                        },
                        None,
                        0,
                        &props(D2D1_BITMAP_OPTIONS_NONE),
                    )?;
                    let texture = bitmap.GetSurface()?.cast()?;
                    self.image.insert((bitmap, texture))
                }
            };
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let src: ID3D11Texture2D = access.GetInterface()?;
            self.context.CopyResource(texture, &src);
            self.revision = self.revision.wrapping_add(1);
        }
        frame.Close()
    }
}

fn props(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.,
        dpiY: 96.,
        bitmapOptions: options,
        ..Default::default()
    }
}

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left as _,
        top: r.top as _,
        right: r.right as _,
        bottom: r.bottom as _,
    }
}

type Screen = (isize, [i32; 4]);
#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(
        dc: isize,
        clip: *const Rect,
        callback: unsafe extern "system" fn(isize, isize, *const Rect, isize) -> i32,
        data: isize,
    ) -> i32;
}
fn screens() -> Option<(isize, [i32; 4], Vec<Screen>)> {
    unsafe extern "system" fn add(id: isize, _: isize, r: *const Rect, data: isize) -> i32 {
        unsafe {
            let r = *r;
            (*(data as *mut Vec<Screen>)).push((id, [r.left, r.top, r.right, r.bottom]));
        }
        1
    }
    let mut list = Vec::<Screen>::new();
    if unsafe { EnumDisplayMonitors(0, std::ptr::null(), add, &mut list as *mut _ as isize) } == 0 {
        return None;
    }
    list.sort_unstable();
    let mut bounds = list.first()?.1;
    for &(_, [l, t, r, b]) in &list {
        bounds = [
            bounds[0].min(l),
            bounds[1].min(t),
            bounds[2].max(r),
            bounds[3].max(b),
        ];
    }
    // 负数作为组合桌面标识，布局变化后不再套用旧坐标。
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    list.hash(&mut hash);
    Some((hash.finish() as isize | isize::MIN, bounds, list))
}
pub(super) fn matches_desktop(key: isize) -> bool {
    screens().is_some_and(|v| v.0 == key)
}
pub(super) fn desktop_selection(sel: [i32; 4]) -> Option<Screen> {
    let (key, bounds, list) = screens()?;
    for (id, r) in list {
        if let Some(crop) = crate::config::desktop_crop(r, sel) {
            return Some((id, crop));
        }
    }
    Some((key, crate::config::desktop_crop(bounds, sel)?))
}
fn edges(r: Rect) -> [i32; 4] {
    [r.left, r.top, r.right, r.bottom]
}
fn pixels([left, top, right, bottom]: [i32; 4]) -> Rect {
    Rect {
        left,
        top,
        right,
        bottom,
    }
}
struct View {
    presented: Option<(Rect, Rect, i32, i32, u64)>,
    target: Option<ID2D1Bitmap1>,
    chain: IDXGISwapChain1,
    tiles: Vec<(Rc<RefCell<Source>>, [i32; 4])>,
    desktop: Option<(i32, i32)>,
}

thread_local! {
    static PRESENTS:std::cell::Cell<u64>=const{std::cell::Cell::new(0)};
    static SKIPS:std::cell::Cell<u64>=const{std::cell::Cell::new(0)};
}
pub(super) fn counters() -> (u64, u64) {
    (PRESENTS.get(), SKIPS.get())
}

impl View {
    fn render(&mut self, hwnd: HWND, crop: Rect, dest: Rect) -> Result<()> {
        // 各源版本只递增，求和可检测任意一屏更新，无需逐帧分配。
        let mut revision = 0u64;
        for (s, _) in &self.tiles {
            let mut s = s.borrow_mut();
            if let Err(e) = s.poll() {
                s.closed.store(true, Ordering::Relaxed);
                return Err(e);
            }
            revision = revision.wrapping_add(s.revision);
        }
        unsafe {
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client)?;
            if client.right <= 0 || client.bottom <= 0 {
                return Ok(());
            }
            let stamp = (crop, dest, client.right, client.bottom, revision);
            if self.presented == Some(stamp) {
                SKIPS.set(SKIPS.get() + 1);
                return Ok(());
            }
            self.presented = None;
            let dc = self.tiles[0].0.borrow().dc.clone();
            let size = D2D_SIZE_U {
                width: client.right as _,
                height: client.bottom as _,
            };
            if self
                .target
                .as_ref()
                .is_none_or(|b| b.GetPixelSize() != size)
            {
                self.target = None;
                self.chain.ResizeBuffers(
                    0,
                    size.width,
                    size.height,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
                let surface: IDXGISurface = self.chain.GetBuffer(0)?;
                self.target = Some(dc.CreateBitmapFromDxgiSurface(
                    &surface,
                    Some(&props(
                        D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    )),
                )?);
            }
            dc.SetTarget(self.target.as_ref().ok_or(E_FAIL)?);
            dc.BeginDraw();
            dc.Clear(None);
            for (s, bounds) in &self.tiles {
                let s = s.borrow();
                let Some((image, _)) = &s.image else { continue };
                let (src, dst) = if self.desktop.is_some() {
                    let Some((src, dst)) =
                        crate::config::screen_tile(*bounds, edges(crop), edges(dest))
                    else {
                        continue;
                    };
                    (pixels(src), pixels(dst))
                } else {
                    (crop, dest)
                };
                dc.DrawBitmap(
                    image,
                    Some(&rect(dst)),
                    1.,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&rect(src)),
                    None,
                );
            }
            let result = dc.EndDraw(None, None);
            dc.SetTarget(None);
            result?;
            match self.chain.Present(0, DXGI_PRESENT_DO_NOT_WAIT) {
                DXGI_ERROR_WAS_STILL_DRAWING => Ok(()),
                hr if hr.0 == 0 => {
                    PRESENTS.set(PRESENTS.get() + 1);
                    self.presented = Some(stamp);
                    Ok(())
                }
                hr => hr.ok(),
            }
        }
    }
}

pub(super) fn attach(view: isize, source: isize, monitor: bool, crop: Rect) -> bool {
    VIEWS
        .with(|views| -> Result<()> {
            let mut views = views.try_borrow_mut().map_err(|_| E_FAIL)?;
            views.remove(&view);
            if view == 0 || source == 0 {
                return Err(E_FAIL.into());
            }
            let mut desktop = None;
            let parts = if monitor && source < 0 {
                let (key, [x, y, r, b], list) = screens().ok_or(E_FAIL)?;
                if source != key {
                    return Err(E_FAIL.into());
                }
                desktop = Some((r - x, b - y));
                list.into_iter()
                    .filter_map(|(id, [l, t, u, v])| {
                        let bounds = [l - x, t - y, u - x, v - y];
                        crate::config::screen_tile(bounds, edges(crop), edges(crop))
                            .map(|_| (id, bounds))
                    })
                    .collect()
            } else {
                vec![(source, [0; 4])]
            };
            let mut tiles: Vec<(Rc<RefCell<Source>>, [i32; 4])> = Vec::new();
            for (id, bounds) in parts {
                let key = (monitor, id);
                let mut existing = views
                    .values()
                    .flat_map(|v| v.tiles.iter().map(|(s, _)| s))
                    .filter(|s| !s.borrow().closed.load(Ordering::Relaxed));
                let s = if let Some(s) = existing.clone().find(|s| s.borrow().key == key) {
                    s.clone()
                } else {
                    let shared = tiles
                        .first()
                        .map(|t| &t.0)
                        .or_else(|| existing.find(|s| monitor && s.borrow().key.0))
                        .map(|s| s.borrow());
                    Rc::new(RefCell::new(Source::new(key, shared.as_deref())?))
                };
                tiles.push((s, bounds));
            }
            let source = &tiles.first().ok_or(E_FAIL)?.0;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                ..Default::default()
            };
            let chain = unsafe {
                let s = source.borrow();
                s.factory
                    .CreateSwapChainForHwnd(&s.device, HWND(view as _), &desc, None, None)?
            };
            views.insert(
                view,
                View {
                    presented: None,
                    target: None,
                    chain,
                    tiles,
                    desktop,
                },
            );
            Ok(())
        })
        .is_ok()
}

pub(super) fn size(view: isize) -> Option<(i32, i32)> {
    VIEWS.with(|views| {
        let views = views.try_borrow().ok()?;
        let v = views.get(&view)?;
        if v.desktop.is_some() {
            return v.desktop;
        }
        let s = v.tiles[0].0.borrow();
        (!s.closed.load(Ordering::Relaxed)).then_some((s.size.Width, s.size.Height))
    })
}

pub(super) fn draw(view: isize, crop: Rect, dest: Rect) -> bool {
    VIEWS.with(|views| {
        let Ok(mut views) = views.try_borrow_mut() else {
            return true;
        };
        let Some(v) = views.get_mut(&view) else {
            return false;
        };
        if v.render(HWND(view as _), crop, dest).is_ok() {
            return true;
        }
        // 设备失效后其他预览不能再复用该设备或其纹理。
        let device = v.tiles[0].0.borrow().device.clone();
        for other in views.values() {
            for (s, _) in &other.tiles {
                let s = s.borrow();
                if s.device == device && unsafe { device.GetDeviceRemovedReason() }.is_err() {
                    s.closed.store(true, Ordering::Relaxed);
                }
            }
        }
        false
    })
}

pub(super) fn detach(view: isize) {
    VIEWS.with(|views| {
        if let Ok(mut views) = views.try_borrow_mut() {
            views.remove(&view);
        }
    });
}
