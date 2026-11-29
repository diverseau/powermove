//! macOS's behind-window materials on Windows. AppKit's
//! `NSVisualEffectView` (behind-window blending) is a `CABackdropLayer`
//! chain: a Gaussian blur of 30 pt, saturation × 2.5, an opaque tint layer
//! in Lighten (dark) or Darken (light), and a background layer over it.
//! Here the same chain runs on the window's host backdrop (what DWM shows
//! behind it, which arrives already blurred) as Direct2D effects in a
//! Windows.UI.Composition visual under GPUI's DirectComposition content.
use std::{cell::RefCell, collections::HashMap};
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
    },
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionEffectSourceParameter, Compositor, Desktop::DesktopWindowTarget, SpriteVisual,
    },
    Win32::{
        Foundation::{E_INVALIDARG, HWND},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::WinRT::{
            Composition::ICompositorDesktopInterop,
            CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
            Graphics::Direct2D::{
                GRAPHICS_EFFECT_PROPERTY_MAPPING, IGraphicsEffectD2D1Interop,
                IGraphicsEffectD2D1Interop_Impl,
            },
        },
        UI::HiDpi::GetDpiForWindow,
    },
};
use windows_core::{BOOL, Error, GUID, HSTRING, Interface, PCWSTR, Result, implement};
use windows_numerics::Vector2;

const COLOR_MATRIX: GUID = GUID::from_u128(0x921F03D6_641C_47DF_852D_B4BB6153AE11);
const GAUSSIAN_BLUR: GUID = GUID::from_u128(0x1FEB6D69_2FE6_4AC9_8C58_1D7F93E7A6A5);
const FLOOD: GUID = GUID::from_u128(0x61C23C20_AE69_4D8E_94CF_50078DF638F2);
const BLEND: GUID = GUID::from_u128(0x81C5B77B_13F8_4CDD_AD20_C890547AC65D);
const BLEND_DARKEN: u32 = 2;
const BLEND_LIGHTEN: u32 = 3;
/// AppKit's backdrop blur radius and saturation.
const BLUR_POINTS: f32 = 30.;
const SATURATION: f32 = 2.5;
/// The deviation (px) DWM's host backdrop is blurred by already; the
/// Gaussian makes up the rest of AppKit's radius.
const HOST_BLUR: f32 = 18.;

/// A material: its tint layer (white `tint`, opaque, in Lighten or
/// Darken) and its background layer (white `ground` at `alpha`), AppKit's
/// values for each appearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    tint: f32,
    lighten: bool,
    ground: f32,
    alpha: f32,
}
impl Material {
    /// The appearance-based material (`UnderWindowBackground`, `Sidebar`,
    /// `Popover`): dark or light with the window.
    pub const DARK: Self = Self { tint: 0.16, lighten: true, ground: 0.12, alpha: 0.45 };
    pub const LIGHT: Self = Self { tint: 0.94, lighten: false, ground: 0.97, alpha: 0.70 };
    pub const ULTRA_DARK: Self = Self { tint: 0.01, lighten: true, ground: 0.12, alpha: 0.80 };
    pub const MEDIUM_LIGHT: Self = Self { tint: 0.94, lighten: false, ground: 1.0, alpha: 0.30 };
    pub fn for_scheme(scheme: pm_design::Scheme) -> Self {
        match scheme {
            pm_design::Scheme::Dark => Self::DARK,
            pm_design::Scheme::Light => Self::LIGHT,
        }
    }
}

#[derive(Clone)]
enum Prop {
    F32(f32),
    U32(u32),
    Bool(bool),
    Floats(Vec<f32>),
}

/// One Direct2D effect in a composition effect graph.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct D2dEffect {
    id: GUID,
    props: Vec<Prop>,
    sources: Vec<IGraphicsEffectSource>,
}

fn effect(id: GUID, props: Vec<Prop>, sources: Vec<IGraphicsEffectSource>) -> Result<IGraphicsEffectSource> {
    let e: IGraphicsEffect = D2dEffect { id, props, sources }.into();
    e.cast()
}

impl IGraphicsEffect_Impl for D2dEffect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(HSTRING::new())
    }
    fn SetName(&self, _: &HSTRING) -> Result<()> {
        Ok(())
    }
}
impl IGraphicsEffectSource_Impl for D2dEffect_Impl {}
impl IGraphicsEffectD2D1Interop_Impl for D2dEffect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }
    fn GetNamedPropertyMapping(
        &self,
        _: &PCWSTR,
        _: *mut u32,
        _: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(E_INVALIDARG.into())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.props.len() as u32)
    }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match self.props.get(index as usize).ok_or(Error::from(E_INVALIDARG))? {
            Prop::F32(v) => PropertyValue::CreateSingle(*v)?.cast(),
            Prop::U32(v) => PropertyValue::CreateUInt32(*v)?.cast(),
            Prop::Bool(v) => PropertyValue::CreateBoolean(*v)?.cast(),
            Prop::Floats(v) => PropertyValue::CreateSingleArray(v)?.cast(),
        }
    }
    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        self.sources.get(index as usize).cloned().ok_or(E_INVALIDARG.into())
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(self.sources.len() as u32)
    }
}

/// D2D1's 5×4 colour matrix: saturation `s` about Rec. 709 luminance
/// (Core Image's weights), then a mix of white `toward` at `mix`.
fn matrix(s: f32, mix: f32, toward: f32) -> Vec<f32> {
    let l = [0.2125f32, 0.7154, 0.0721];
    let mut m = vec![0f32; 20];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 4 + j] = ((1. - s) * l[i] + if i == j { s } else { 0. }) * (1. - mix);
        }
    }
    m[15] = 1.;
    for j in 0..3 {
        m[16 + j] = toward * mix;
    }
    m
}

/// AppKit's chain for `material` over the source parameter "backdrop".
fn graph(material: Material, extra_blur: f32) -> Result<IGraphicsEffect> {
    let backdrop: IGraphicsEffectSource =
        CompositionEffectSourceParameter::Create(&HSTRING::from("backdrop"))?.cast()?;
    let blurred = if extra_blur > 0.5 {
        // Balanced optimisation, hard border: the window's edge keeps the
        // backdrop's colour, as `inputNormalizeEdges` does.
        effect(GAUSSIAN_BLUR, vec![Prop::F32(extra_blur), Prop::U32(1), Prop::U32(1)], vec![backdrop])?
    } else {
        backdrop
    };
    let saturated = effect(
        COLOR_MATRIX,
        vec![Prop::Floats(matrix(SATURATION, 0., 0.)), Prop::U32(1), Prop::Bool(false)],
        vec![blurred],
    )?;
    let t = material.tint;
    let flood = effect(FLOOD, vec![Prop::Floats(vec![t, t, t, 1.])], vec![])?;
    let tinted = effect(
        BLEND,
        vec![Prop::U32(if material.lighten { BLEND_LIGHTEN } else { BLEND_DARKEN })],
        vec![saturated, flood],
    )?;
    effect(
        COLOR_MATRIX,
        vec![
            Prop::Floats(matrix(1., material.alpha, material.ground)),
            Prop::U32(1),
            Prop::Bool(true),
        ],
        vec![tinted],
    )?
    .cast()
}

/// The thread's compositor (and the dispatcher queue it needs), and each
/// window's material.
struct Composition {
    _queue: DispatcherQueueController,
    compositor: Compositor,
    windows: HashMap<isize, (DesktopWindowTarget, SpriteVisual, Material, u32)>,
}
thread_local! {
    static COMPOSITION: RefCell<Option<Composition>> = const { RefCell::new(None) };
}

fn composition() -> Result<Composition> {
    // SAFETY: a dispatcher queue for this (the UI) thread, as the
    // compositor requires.
    let queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        })?
    };
    Ok(Composition { _queue: queue, compositor: Compositor::new()?, windows: HashMap::new() })
}

/// Puts `material` behind everything `hwnd` draws (a window GPUI draws
/// through DirectComposition, with no redirection bitmap). Again for the
/// same window replaces it, as its appearance or its display's scale
/// changes; `None` removes it (Reduce Transparency).
pub fn set(hwnd: isize, material: Option<Material>) -> Result<()> {
    COMPOSITION.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            *c = Some(composition()?);
        }
        let c = c.as_mut().unwrap();
        // Forget windows that have gone.
        c.windows.retain(|h, _| {
            // SAFETY: only asks whether the handle names a window.
            unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(*h as _))).as_bool() }
        });
        let Some(material) = material else {
            c.windows.remove(&hwnd);
            return Ok(());
        };
        let window = HWND(hwnd as _);
        // SAFETY: plain queries and an attribute of our own window.
        let dpi = unsafe { GetDpiForWindow(window) }.max(96);
        if c.windows.get(&hwnd).is_some_and(|(_, _, m, d)| *m == material && *d == dpi) {
            return Ok(());
        }
        let on = BOOL(1);
        unsafe {
            DwmSetWindowAttribute(
                window,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const on).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )?
        };
        let scale = dpi as f32 / 96.;
        let radius = BLUR_POINTS * scale;
        let extra = (radius * radius - HOST_BLUR * HOST_BLUR).max(0.).sqrt();
        let brush = c.compositor.CreateEffectFactory(&graph(material, extra)?)?.CreateBrush()?;
        brush.SetSourceParameter(&HSTRING::from("backdrop"), &c.compositor.CreateHostBackdropBrush()?)?;
        let (target, visual) = match c.windows.remove(&hwnd) {
            Some((target, visual, ..)) => (target, visual),
            None => {
                let interop: ICompositorDesktopInterop = c.compositor.cast()?;
                // Not topmost: under GPUI's own (topmost) target.
                // SAFETY: our own window, on its thread.
                let target = unsafe { interop.CreateDesktopWindowTarget(window, false)? };
                let visual = c.compositor.CreateSpriteVisual()?;
                visual.SetRelativeSizeAdjustment(Vector2 { X: 1., Y: 1. })?;
                target.SetRoot(&visual)?;
                (target, visual)
            }
        };
        visual.SetBrush(&brush)?;
        c.windows.insert(hwnd, (target, visual, material, dpi));
        Ok(())
    })
}
