//! Layers composed under a window's GPUI content (P-LAYERS): what an app
//! puts below GPUI's swap chain, as macOS apps put a `CALayer` below the
//! GPUI view's layer. The window's DirectComposition tree is a root
//! container holding GPUI's visual on top; each content layer is a visual
//! inserted below it, placed and clipped in the window's client pixels.
//!
//! A layer's content is the app's own (a swap chain presented from another
//! device and thread, through `IDCompositionVisual::SetContent`); GPUI
//! draws transparent where it should show through.

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct2D::Common::D2D_RECT_F,
            DirectComposition::{IDCompositionDevice, IDCompositionVisual},
        },
    },
    core::Interface,
};

/// A window's composition tree, as its renderer made it.
#[derive(Clone)]
struct Tree {
    device: IDCompositionDevice,
    root: IDCompositionVisual,
    content: IDCompositionVisual,
    /// Rises each time the renderer makes the tree again (a lost device):
    /// layers of an older tree are gone with it.
    generation: u64,
}

/// Every tree made gets the next generation, so a layer of a tree since made
/// again (a lost device) is never taken for one of the new tree's.
static GENERATIONS: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static TREES: RefCell<HashMap<isize, Tree>> = RefCell::new(HashMap::new());
}

/// The renderer made `hwnd`'s tree: `content` (GPUI's visual) under `root`.
/// Returns the tree's generation, for [`unregister`].
pub(crate) fn register(
    hwnd: HWND,
    device: &IDCompositionDevice,
    root: &IDCompositionVisual,
    content: &IDCompositionVisual,
) -> u64 {
    let generation = GENERATIONS.fetch_add(1, Ordering::Relaxed);
    TREES.with(|trees| {
        trees.borrow_mut().insert(
            hwnd.0 as isize,
            Tree {
                device: device.clone(),
                root: root.clone(),
                content: content.clone(),
                generation,
            },
        );
    });
    generation
}

/// The tree of `generation` is gone (its window closed, or its device was
/// lost); a newer tree of the same window stays.
pub(crate) fn unregister(hwnd: HWND, generation: u64) {
    TREES.with(|trees| {
        let mut trees = trees.borrow_mut();
        if trees
            .get(&(hwnd.0 as isize))
            .is_some_and(|t| t.generation == generation)
        {
            trees.remove(&(hwnd.0 as isize));
        }
    });
}

fn tree(hwnd: isize) -> Option<Tree> {
    TREES.with(|trees| trees.borrow().get(&hwnd).cloned())
}

/// A visual under a window's GPUI content.
pub struct ContentLayer {
    hwnd: isize,
    device: IDCompositionDevice,
    root: IDCompositionVisual,
    visual: IDCompositionVisual,
    generation: u64,
}

impl ContentLayer {
    /// A new layer under `hwnd`'s content (on top of any layer made before
    /// it), or `None` when the window composes without DirectComposition.
    /// Main thread: the window's tree is the UI thread's.
    pub fn below_content(hwnd: isize) -> Option<Self> {
        let tree = tree(hwnd)?;
        let visual = unsafe { tree.device.CreateVisual() }.ok()?;
        // Below GPUI's visual, above the layers already there.
        unsafe { tree.root.AddVisual(&visual, false, &tree.content) }.ok()?;
        unsafe { tree.device.Commit() }.ok()?;
        Some(Self {
            hwnd,
            device: tree.device,
            root: tree.root,
            visual,
            generation: tree.generation,
        })
    }

    /// Whether this layer is in the window's tree now: a lost device makes
    /// the tree again without it (ask for a new layer then).
    pub fn is_current(&self) -> bool {
        tree(self.hwnd).is_some_and(|t| t.generation == self.generation)
    }

    /// The `IDCompositionVisual` (borrowed), for a swap chain to present to
    /// (`wgpu::SurfaceTargetUnsafe::CompositionVisual`).
    pub fn visual_ptr(&self) -> *mut core::ffi::c_void {
        self.visual.as_raw()
    }

    /// The window's `IDCompositionDevice` (borrowed), for a presenter that
    /// commits the layer's content changes.
    pub fn device_ptr(&self) -> *mut core::ffi::c_void {
        self.device.as_raw()
    }

    /// Places the layer at `x`, `y` in the window's client pixels and clips
    /// it to `width` × `height` there.
    pub fn set_frame(&self, x: f32, y: f32, width: f32, height: f32) {
        unsafe {
            let _ = self.visual.SetOffsetX2(x);
            let _ = self.visual.SetOffsetY2(y);
            let _ = self.visual.SetClip2(&D2D_RECT_F {
                left: 0.,
                top: 0.,
                right: width.max(0.),
                bottom: height.max(0.),
            });
        }
    }

    /// Hides the layer (clipped to nothing) until its next `set_frame`.
    pub fn hide(&self) {
        unsafe {
            let _ = self.visual.SetClip2(&D2D_RECT_F::default());
        }
    }

    /// Applies what changed since the last commit.
    pub fn commit(&self) {
        let _ = unsafe { self.device.Commit() };
    }
}

impl Drop for ContentLayer {
    fn drop(&mut self) {
        if self.is_current() {
            unsafe {
                let _ = self.root.RemoveVisual(&self.visual);
                let _ = self.device.Commit();
            }
        }
    }
}
