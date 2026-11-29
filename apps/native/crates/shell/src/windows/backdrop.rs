//! macOS's behind-window materials on Windows. AppKit's
//! `NSVisualEffectView` (behind-window blending) is a `CABackdropLayer`
//! chain: a Gaussian blur of 30 pt, saturation × 2.5, an opaque tint layer
//! in Lighten (dark) or Darken (light), and a background layer over it.
//! Here the same chain runs on the window's host backdrop (what DWM shows
//! behind it, which arrives already blurred) as Direct2D effects in a
//! Windows.UI.Composition visual under GPUI's DirectComposition content:
//! over the whole window, or over rounded regions of it (a menu's panel in
//! its display-wide overlay).
use std::{cell::RefCell, collections::HashMap};
use windows::{
    Foundation::{IPropertyValue, PropertyValue},
    Graphics::Effects::{
        IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl,
    },
    System::DispatcherQueueController,
    UI::Composition::{
        CompositionEffectBrush, CompositionEffectSourceParameter, Compositor, ContainerVisual,
        Desktop::DesktopWindowTarget,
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
use windows_numerics::{Vector2, Vector3};

const COLOR_MATRIX: GUID = GUID::from_u128(0x921F03D6_641C_47DF_852D_B4BB6153AE11);
const GAUSSIAN_BLUR: GUID = GUID::from_u128(0x1FEB6D69_2FE6_4AC9_8C58_1D7F93E7A6A5);
const FLOOD: GUID = GUID::from_u128(0x61C23C20_AE69_4D8E_94CF_50078DF638F2);
const BLEND: GUID = GUID::from_u128(0x81C5B77B_13F8_4CDD_AD20_C890547AC65D);
const BLEND_DARKEN: u32 = 2;
const BLEND_LIGHTEN: u32 = 3;
/// The deviation (px) DWM's host backdrop is blurred by already; the
/// Gaussian makes up the rest of a material's radius.
const HOST_BLUR: f32 = 18.;

/// A material: its blur (points) and saturation, its tint layer (white
/// `tint`, opaque, in Lighten or Darken) and its background layer (white
/// `ground` at `alpha`): AppKit's values for each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    blur: f32,
    saturation: f32,
    tint: Option<(f32, bool)>,
    ground: f32,
    alpha: f32,
}
impl Material {
    /// The appearance-based material (`UnderWindowBackground`, `Sidebar`,
    /// `Popover`): dark or light with the window.
    pub const DARK: Self =
        Self { blur: 30., saturation: 2.5, tint: Some((0.16, true)), ground: 0.12, alpha: 0.45 };
    pub const LIGHT: Self =
        Self { blur: 30., saturation: 2.5, tint: Some((0.94, false)), ground: 0.97, alpha: 0.70 };
    /// Liquid Glass's regular variant under a menu, the palette, a sheet:
    /// a lighter frost with its colour kept, no tint of its own (the
    /// surface lays its `glass_menu` wash over it, as on macOS).
    pub const GLASS: Self = Self { blur: 0., saturation: 1.8, tint: None, ground: 0., alpha: 0. };
    pub fn for_scheme(scheme: pm_design::Scheme) -> Self {
        match scheme {
            pm_design::Scheme::Dark => Self::DARK,
            pm_design::Scheme::Light => Self::LIGHT,
        }
    }
}

/// A rounded region of a window, in its content's points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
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

/// AppKit's chain for `material` over the source parameter "backdrop", at
/// `scale` pixels per point.
fn graph(material: Material, scale: f32) -> Result<IGraphicsEffect> {
    let backdrop: IGraphicsEffectSource =
        CompositionEffectSourceParameter::Create(&HSTRING::from("backdrop"))?.cast()?;
    let radius = material.blur * scale;
    let extra = (radius * radius - HOST_BLUR * HOST_BLUR).max(0.).sqrt();
    let blurred = if extra > 0.5 {
        // Balanced optimisation, hard border: the window's edge keeps the
        // backdrop's colour, as `inputNormalizeEdges` does.
        effect(GAUSSIAN_BLUR, vec![Prop::F32(extra), Prop::U32(1), Prop::U32(1)], vec![backdrop])?
    } else {
        backdrop
    };
    let mut out = effect(
        COLOR_MATRIX,
        vec![Prop::Floats(matrix(material.saturation, 0., 0.)), Prop::U32(1), Prop::Bool(false)],
        vec![blurred],
    )?;
    if let Some((t, lighten)) = material.tint {
        let flood = effect(FLOOD, vec![Prop::Floats(vec![t, t, t, 1.])], vec![])?;
        out = effect(
            BLEND,
            vec![Prop::U32(if lighten { BLEND_LIGHTEN } else { BLEND_DARKEN })],
            vec![out, flood],
        )?;
    }
    if material.alpha > 0. {
        out = effect(
            COLOR_MATRIX,
            vec![
                Prop::Floats(matrix(1., material.alpha, material.ground)),
                Prop::U32(1),
                Prop::Bool(true),
            ],
            vec![out],
        )?;
    }
    out.cast()
}

/// A window's material: its target, the root its sprites hang from, and
/// what they show.
struct Window {
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    shown: Option<(Material, u32, Vec<Region>)>,
}

/// The thread's compositor (and the dispatcher queue it needs), the
/// effect brushes made so far (one per material and scale), and each
/// window's material.
struct Composition {
    _queue: DispatcherQueueController,
    compositor: Compositor,
    brushes: Vec<((Material, u32), CompositionEffectBrush)>,
    windows: HashMap<isize, Window>,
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
    Ok(Composition {
        _queue: queue,
        compositor: Compositor::new()?,
        brushes: Vec::new(),
        windows: HashMap::new(),
    })
}

impl Composition {
    fn brush(&mut self, material: Material, dpi: u32) -> Result<CompositionEffectBrush> {
        if let Some((_, brush)) = self.brushes.iter().find(|(k, _)| *k == (material, dpi)) {
            return Ok(brush.clone());
        }
        let brush = self
            .compositor
            .CreateEffectFactory(&graph(material, dpi as f32 / 96.)?)?
            .CreateBrush()?;
        brush.SetSourceParameter(&HSTRING::from("backdrop"), &self.compositor.CreateHostBackdropBrush()?)?;
        self.brushes.push(((material, dpi), brush.clone()));
        Ok(brush)
    }
    fn window(&mut self, hwnd: isize) -> Result<&mut Window> {
        if !self.windows.contains_key(&hwnd) {
            let window = HWND(hwnd as _);
            let on = BOOL(1);
            // SAFETY: an attribute of our own window, from a local value.
            unsafe {
                DwmSetWindowAttribute(
                    window,
                    DWMWA_USE_HOSTBACKDROPBRUSH,
                    (&raw const on).cast(),
                    std::mem::size_of::<BOOL>() as u32,
                )?
            };
            let interop: ICompositorDesktopInterop = self.compositor.cast()?;
            // Not topmost: under GPUI's own (topmost) target.
            // SAFETY: our own window, on its thread.
            let target = unsafe { interop.CreateDesktopWindowTarget(window, false)? };
            let root = self.compositor.CreateContainerVisual()?;
            root.SetRelativeSizeAdjustment(Vector2 { X: 1., Y: 1. })?;
            target.SetRoot(&root)?;
            self.windows.insert(hwnd, Window { _target: target, root, shown: None });
        }
        Ok(self.windows.get_mut(&hwnd).unwrap())
    }
}

/// Shows `material` under `regions` of `hwnd` (a window GPUI draws through
/// DirectComposition, with no redirection bitmap); `None` for `regions`
/// covers the whole window. Unchanged, nothing is touched; `None` for the
/// material removes it (Reduce Transparency).
fn show(hwnd: isize, material: Option<Material>, regions: Option<&[Region]>) -> Result<()> {
    // A background test run (`gpui_windows::background`) shows nothing on
    // screen: the host backdrop would show what is (the person's windows).
    if gpui_windows::background() {
        return Ok(());
    }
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
            if let Some(w) = c.windows.get_mut(&hwnd) {
                w.root.Children()?.RemoveAll()?;
                w.shown = None;
            }
            return Ok(());
        };
        // SAFETY: a plain query of our own window.
        let dpi = unsafe { GetDpiForWindow(HWND(hwnd as _)) }.max(96);
        let whole = [Region { x: 0., y: 0., w: 0., h: 0., radius: 0. }];
        let list = regions.unwrap_or(&whole).to_vec();
        if c.windows.get(&hwnd).and_then(|w| w.shown.as_ref())
            == Some(&(material, dpi, list.clone()))
        {
            return Ok(());
        }
        let brush = c.brush(material, dpi)?;
        let compositor = c.compositor.clone();
        let window = c.window(hwnd)?;
        let children = window.root.Children()?;
        children.RemoveAll()?;
        let scale = dpi as f32 / 96.;
        for region in &list {
            let sprite = compositor.CreateSpriteVisual()?;
            sprite.SetBrush(&brush)?;
            if regions.is_none() {
                sprite.SetRelativeSizeAdjustment(Vector2 { X: 1., Y: 1. })?;
            } else {
                let size = Vector2 { X: region.w * scale, Y: region.h * scale };
                sprite.SetOffset(Vector3 { X: region.x * scale, Y: region.y * scale, Z: 0. })?;
                sprite.SetSize(size)?;
                if region.radius > 0. {
                    let shape = compositor.CreateRoundedRectangleGeometry()?;
                    shape.SetSize(size)?;
                    let r = region.radius * scale;
                    shape.SetCornerRadius(Vector2 { X: r, Y: r })?;
                    sprite.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
                }
            }
            children.InsertAtTop(&sprite)?;
        }
        window.shown = Some((material, dpi, list));
        Ok(())
    })
}

/// `material` behind everything `hwnd` draws; `None` removes it.
pub fn set(hwnd: isize, material: Option<Material>) -> Result<()> {
    show(hwnd, material, None)
}

/// `material` under `regions` of `hwnd` only, nothing elsewhere.
pub fn set_regions(hwnd: isize, material: Option<Material>, regions: &[Region]) -> Result<()> {
    show(hwnd, material, Some(regions))
}

/// Liquid Glass under `regions` of a GPUI window (a menu's panels, the
/// palette): none under Reduce Transparency, where the surface is solid.
pub fn glass_regions(window: &gpui::Window, t: &pm_design::Tokens, regions: &[Region]) {
    let Some(native) = crate::native::NativeWindow::of(window) else {
        return;
    };
    let material = (!t.accessibility.reduce_transparency).then_some(Material::GLASS);
    if let Err(error) = set_regions(native.hwnd(), material, regions) {
        eprintln!("pm-shell: glass could not be set: {error}");
    }
}

/// The wash a glass surface lays over its glass (the floating colour at
/// `glass_menu`, as macOS lays it under a menu's rows); solid floating
/// under Reduce Transparency.
pub fn glass_fill(t: &pm_design::Tokens) -> gpui::Rgba {
    let alpha = if t.accessibility.reduce_transparency { 1. } else { t.translucency.glass_menu };
    gpui::rgba(pm_design::with_alpha(t.colors.floating, alpha))
}

/// A glass surface's ground, its first child: what the window it stands on
/// (`under`) shows beneath it, bent and frosted as Liquid Glass bends it
/// (`crate::glass`), under the surface's wash (`glass_fill`). Over no
/// window of the app, or under Reduce Transparency, the wash alone, over
/// the host's frost.
pub fn glass_ground(
    t: &pm_design::Tokens,
    under: Option<isize>,
    radius: f32,
) -> impl gpui::IntoElement + use<> {
    use gpui::Styled;
    let wash = glass_fill(t);
    let bend = under.filter(|_| !t.accessibility.reduce_transparency);
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if let Some(under) = bend
                && let Some(picture) = crate::glass::picture(window, under, bounds, radius)
            {
                picture.paint(window, bounds);
            }
            window.paint_quad(gpui::fill(bounds, wash).corner_radii(gpui::px(radius)));
        },
    )
    .absolute()
    .size_full()
}

/// Liquid Glass's rim: the light catching its top edge, an inner line.
pub fn glass_rim(t: &pm_design::Tokens) -> gpui::BoxShadow {
    let ink = pm_design::tab::ink(t.scheme);
    gpui::BoxShadow {
        color: gpui::rgba(pm_design::with_alpha(ink, if t.scheme == pm_design::Scheme::Dark { 0.14 } else { 0.5 })).into(),
        offset: gpui::point(gpui::px(0.), gpui::px(1.)),
        blur_radius: gpui::px(0.),
        spread_radius: gpui::px(0.),
        inset: true,
    }
}

/// Glass under surfaces laid out by their content: each `mark`s its bounds
/// as the frame lays it out, and `apply`, after them in the tree, puts the
/// glass under all of them at once.
#[derive(Clone, Default)]
pub struct GlassFrame(std::rc::Rc<RefCell<Vec<Region>>>);
impl GlassFrame {
    /// Records its parent's bounds, its corners `radius`.
    pub fn mark(&self, radius: f32) -> impl gpui::IntoElement + use<> {
        use gpui::Styled;
        let list = self.0.clone();
        gpui::canvas(
            move |b, _, _| {
                list.borrow_mut().push(Region {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    w: f32::from(b.size.width),
                    h: f32::from(b.size.height),
                    radius,
                })
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }
    /// Shows the glass under what was marked this frame.
    pub fn apply(&self, t: &pm_design::Tokens) -> impl gpui::IntoElement + use<> {
        use gpui::Styled;
        let (list, t) = (self.0.clone(), t.clone());
        gpui::canvas(
            move |_, window, _| {
                let regions = std::mem::take(&mut *list.borrow_mut());
                glass_regions(window, &t, &regions);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }
}

/// Liquid Glass under the whole of a GPUI window (a sheet); none under
/// Reduce Transparency.
pub fn glass_window(window: &gpui::Window, t: &pm_design::Tokens) {
    let Some(native) = crate::native::NativeWindow::of(window) else {
        return;
    };
    let material = (!t.accessibility.reduce_transparency).then_some(Material::GLASS);
    if let Err(error) = set(native.hwnd(), material) {
        eprintln!("pm-shell: glass could not be set: {error}");
    }
}
