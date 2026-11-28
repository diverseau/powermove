//! The viewer layer's main-thread adapters on Windows, as `layers.rs` is on
//! macOS: the display's output (size, monitor, HDR headroom), the display
//! link that paces playback, and the binding that publishes a new output
//! when the layer's size or the window's monitor changes.
use crate::ViewerLayer;
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow},
    UI::WindowsAndMessaging::{
        CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
        GetWindowLongPtrW, HWND_MESSAGE, PostMessageW, RegisterClassW, SetWindowLongPtrW,
        WINDOW_EX_STYLE, WM_APP, WM_NCCREATE, WNDCLASSW, WS_OVERLAPPED,
    },
};

/// Prepares a layer for the engine: Windows' layers need nothing until the
/// first frame makes their swap chain.
pub fn configure_layer(layer: &ViewerLayer) -> Result<()> {
    let (width, height) = layer.drawable_size();
    ensure!(width > 0 && height > 0, "the viewer layer has no size");
    Ok(())
}

/// The output of a viewer `width` × `height` pixels in `hwnd`'s window on
/// its monitor now, and the headroom the monitor could give (as macOS's
/// potential EDR headroom).
pub fn screen_output(hwnd: isize, width: u32, height: u32) -> Result<(crate::Output, f64)> {
    let monitor = unsafe { MonitorFromWindow(HWND(hwnd as _), MONITOR_DEFAULTTONEAREST) };
    let hdr = display::hdr(monitor);
    let headroom = hdr.map_or(1., |h| h.headroom());
    let output = crate::Output {
        width,
        height,
        display: display::id(monitor),
        headroom,
        crop: None,
    };
    output.validate()?;
    Ok((output, headroom))
}

/// The SDR white of `hwnd`'s monitor in scRGB units: 1 on an SDR display.
pub fn sdr_white(hwnd: isize) -> f32 {
    let monitor = unsafe { MonitorFromWindow(HWND(hwnd as _), MONITOR_DEFAULTTONEAREST) };
    display::hdr(monitor).map_or(1., |h| (h.sdr_white_nits / 80.) as f32)
}

mod display {
    use super::*;
    use windows::Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_MODE_INFO,
            DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
            QueryDisplayConfig,
        },
        Graphics::Dxgi::{
            CreateDXGIFactory1, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput6,
            Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        },
    };
    use windows::core::Interface;

    pub struct Hdr {
        pub sdr_white_nits: f64,
        pub peak_nits: f64,
    }
    impl Hdr {
        /// Light above SDR white the display shows, as a multiple of it.
        pub fn headroom(&self) -> f64 {
            (self.peak_nits / self.sdr_white_nits).max(1.)
        }
    }

    /// A stable number for the monitor (its device name's hash).
    pub fn id(monitor: HMONITOR) -> u32 {
        let name = device_name(monitor).unwrap_or_default();
        let mut hash = 2166136261u32;
        for unit in name.encode_utf16() {
            hash = (hash ^ u32::from(unit)).wrapping_mul(16777619);
        }
        hash
    }

    fn device_name(monitor: HMONITOR) -> Option<String> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }
            .as_bool()
            .then(|| {
                let len = info.szDevice.iter().position(|c| *c == 0).unwrap_or(32);
                String::from_utf16_lossy(&info.szDevice[..len])
            })
    }

    /// The monitor's HDR range when Windows HDR is on for it.
    pub fn hdr(monitor: HMONITOR) -> Option<Hdr> {
        let desc = output_desc(monitor)?;
        if desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            return None;
        }
        let sdr_white_nits = sdr_white_nits(&device_name(monitor)?).unwrap_or(80.);
        Some(Hdr {
            sdr_white_nits,
            peak_nits: f64::from(desc.MaxLuminance).max(sdr_white_nits),
        })
    }

    fn output_desc(monitor: HMONITOR) -> Option<DXGI_OUTPUT_DESC1> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
        let mut a = 0;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
            let mut o = 0;
            while let Ok(output) = unsafe { adapter.EnumOutputs(o) } {
                if let Ok(output) = output.cast::<IDXGIOutput6>()
                    && let Ok(desc) = unsafe { output.GetDesc1() }
                    && desc.Monitor == monitor
                {
                    return Some(desc);
                }
                o += 1;
            }
            a += 1;
        }
        None
    }

    /// The SDR white level Windows composes SDR content at on the display
    /// named `gdi_name` (Settings ▸ Display ▸ HDR ▸ SDR content brightness).
    fn sdr_white_nits(gdi_name: &str) -> Option<f64> {
        let (mut paths, mut modes) = (0u32, 0u32);
        unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) }
            .ok()
            .ok()?;
        let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path_info.as_mut_ptr(),
                &mut modes,
                mode_info.as_mut_ptr(),
                None,
            )
        }
        .ok()
        .ok()?;
        for path in &path_info[..paths as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source.header.adapterId = path.sourceInfo.adapterId;
            source.header.id = path.sourceInfo.id;
            if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
                continue;
            }
            let len = source
                .viewGdiDeviceName
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(32);
            if String::from_utf16_lossy(&source.viewGdiDeviceName[..len]) != gdi_name {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            white.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            white.header.size = size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32;
            white.header.adapterId = path.targetInfo.adapterId;
            white.header.id = path.targetInfo.id;
            if unsafe { DisplayConfigGetDeviceInfo(&mut white.header) } == 0 {
                // In thousandths of 80 nits.
                return Some(f64::from(white.SDRWhiteLevel) / 1000. * 80.);
            }
        }
        None
    }
}

/// The phase source playback is paced by: a tick per compositor frame, with
/// the host time the frame will show at and the frame interval, on the
/// main thread. Paused until asked to run; stops when dropped.
pub struct DisplayLink {
    shared: Arc<LinkShared>,
    window: HWND,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct LinkShared {
    paused: Mutex<bool>,
    resumed: Condvar,
    stop: AtomicBool,
    /// A tick is posted and not yet run: ticks never queue up.
    posted: AtomicBool,
    /// The latest tick's target and interval (f64 bits).
    target: AtomicU64,
    interval: AtomicU64,
}

struct LinkWindow {
    shared: Arc<LinkShared>,
    callback: Rc<dyn Fn(f64, f64)>,
}

const WM_TICK: u32 = WM_APP + 0x50;

impl DisplayLink {
    /// A link for the window `hwnd` (its monitor's compositor), calling
    /// `callback(target, interval)` on this (the main) thread. `hz` is the
    /// rate asked for; the compositor's own rate paces it.
    pub fn new(_hwnd: isize, _hz: f64, callback: Rc<dyn Fn(f64, f64)>) -> Self {
        let shared = Arc::new(LinkShared {
            paused: Mutex::new(true),
            resumed: Condvar::new(),
            stop: AtomicBool::new(false),
            posted: AtomicBool::new(false),
            target: AtomicU64::new(0),
            interval: AtomicU64::new(0),
        });
        let window = message_window(Box::new(LinkWindow {
            shared: shared.clone(),
            callback,
        }));
        let post_to = window.0 as isize;
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("pm display link".into())
            .spawn(move || run_link(thread_shared, post_to))
            .ok();
        Self {
            shared,
            window,
            thread,
        }
    }
    pub fn set_paused(&self, paused: bool) {
        *self.shared.paused.lock().unwrap() = paused;
        if !paused {
            self.shared.resumed.notify_all();
        }
    }
}

impl Drop for DisplayLink {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.set_paused(false);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        unsafe {
            let state = GetWindowLongPtrW(self.window, GWLP_USERDATA) as *mut LinkWindow;
            SetWindowLongPtrW(self.window, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.window);
            if !state.is_null() {
                drop(Box::from_raw(state));
            }
        }
    }
}

/// Waits for each compositor frame and posts a tick for it.
fn run_link(shared: Arc<LinkShared>, window: isize) {
    use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo};
    loop {
        {
            let mut paused = shared.paused.lock().unwrap();
            while *paused && !shared.stop.load(Ordering::Acquire) {
                paused = shared.resumed.wait(paused).unwrap();
            }
        }
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        // The compositor's next frame (DwmFlush returns as it starts).
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        let mut timing = DWM_TIMING_INFO {
            cbSize: size_of::<DWM_TIMING_INFO>() as u32,
            ..Default::default()
        };
        let now = crate::trace::now();
        let (target, interval) = if unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing) }
            .is_ok()
            && timing.qpcRefreshPeriod > 0
        {
            let frequency = qpc_frequency();
            let interval = timing.qpcRefreshPeriod as f64 / frequency;
            let vblank = timing.qpcVBlank as f64 / frequency;
            // The frame being composed now shows at the next vertical blank.
            let mut target = vblank;
            while target <= now {
                target += interval;
            }
            (target, interval)
        } else {
            (now + 1. / 60., 1. / 60.)
        };
        shared.target.store(target.to_bits(), Ordering::Release);
        shared.interval.store(interval.to_bits(), Ordering::Release);
        if !shared.posted.swap(true, Ordering::AcqRel) {
            let _ = unsafe { PostMessageW(Some(HWND(window as _)), WM_TICK, WPARAM(0), LPARAM(0)) };
        }
    }
}

fn qpc_frequency() -> f64 {
    static FREQUENCY: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut f = 0i64;
        let _ = unsafe { windows::Win32::System::Performance::QueryPerformanceFrequency(&mut f) };
        f.max(1) as f64
    })
}

/// A message-only window on this thread whose ticks run `state`'s callback.
fn message_window(state: Box<LinkWindow>) -> HWND {
    let class = windows::core::w!("PowermoveDisplayLink");
    thread_local! { static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if !REGISTERED.replace(true) {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(link_proc),
            lpszClassName: class,
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc) };
    }
    let state = Box::into_raw(state);
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            None,
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            Some(state.cast()),
        )
    }
    .unwrap_or_default()
}

unsafe extern "system" fn link_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        } else if msg == WM_TICK {
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const LinkWindow;
            if let Some(state) = state.as_ref() {
                state.shared.posted.store(false, Ordering::Release);
                if !*state.shared.paused.lock().unwrap() {
                    let target = f64::from_bits(state.shared.target.load(Ordering::Acquire));
                    let interval = f64::from_bits(state.shared.interval.load(Ordering::Acquire));
                    (state.callback)(target, interval);
                }
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Publishes the viewer's output when its layer's drawable size changes, and
/// on `sync` (the shell calls it as the window moves between monitors or
/// changes scale). It never moves the layer.
pub struct OutputBinding {
    state: Rc<BindingState>,
    /// Set from the layer's observer (any thread); read on the main thread.
    resized: Arc<AtomicBool>,
}

struct BindingState {
    hwnd: isize,
    layer: ViewerLayer,
    publish: Rc<dyn Fn(crate::Output)>,
    last: RefCell<Option<crate::Output>>,
}

impl OutputBinding {
    pub fn new(hwnd: isize, layer: ViewerLayer, publish: Rc<dyn Fn(crate::Output)>) -> Self {
        let resized = Arc::new(AtomicBool::new(false));
        let flag = resized.clone();
        layer.observe(Box::new(move || flag.store(true, Ordering::Release)));
        Self {
            state: Rc::new(BindingState {
                hwnd,
                layer,
                publish,
                last: RefCell::new(None),
            }),
            resized,
        }
    }
    /// Publishes the output as it is now, when it changed.
    pub fn sync(&self) {
        self.resized.store(false, Ordering::Release);
        let s = &self.state;
        let (width, height) = s.layer.drawable_size();
        s.layer.set_sdr_white(sdr_white(s.hwnd));
        if let Ok((output, _)) = screen_output(s.hwnd, width, height)
            && s.last.borrow().as_ref() != Some(&output)
        {
            *s.last.borrow_mut() = Some(output);
            (s.publish)(output);
        }
    }
    /// Publishes a size the layer took since the last sync (the shell calls
    /// it once per frame it places the layer in).
    pub fn poll(&self) {
        if self.resized.load(Ordering::Acquire) {
            self.sync();
        }
    }
}

/// The swap chain is scRGB whatever the mastering mode: a PQ or HLG master
/// is shown as its light (the present pass draws it linear, which an HDR
/// display shows as HDR), not as its signal.
pub(crate) fn mastering_space(_layer: &ViewerLayer, _mode: crate::color::Mastering) -> Result<()> {
    Ok(())
}
