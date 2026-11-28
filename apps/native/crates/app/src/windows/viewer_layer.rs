//! The engine's viewer layer on Windows, over the composition visual the
//! shell places in the viewer's slot: `host.viewer_layer()` as on macOS,
//! where the shell hands out its CAMetalLayer.
use pm_engine_service::ViewerLayer;
use std::{cell::RefCell, collections::HashMap};

thread_local! {
    /// Each slot visual's engine layer, by the visual's identity.
    static LAYERS: RefCell<HashMap<usize, ViewerLayer>> = RefCell::new(HashMap::new());
}

pub trait ViewerLayerExt {
    /// The viewer's layer, made over the slot's visual on first ask (and
    /// again for a new visual); the slot sets the size its frames take.
    fn viewer_layer(&self) -> ViewerLayer;
    /// A fresh layer in place of the current one: a closed document must
    /// not leave its drawables in the window.
    fn replace_viewer_layer(&mut self);
}

impl ViewerLayerExt for pm_shell::Host {
    fn viewer_layer(&self) -> ViewerLayer {
        let (visual, device, id) = self
            .viewer_visual()
            .expect("the editor window composes with DirectComposition");
        if let Some(layer) = LAYERS.with(|l| l.borrow().get(&id).cloned()) {
            return layer;
        }
        // SAFETY: the shell's slot keeps both COM objects alive while its
        // visual is current; the layer takes references of its own.
        let layer = unsafe { ViewerLayer::from_visual(visual, device) };
        let sized = layer.clone();
        self.viewer.on_sized(std::rc::Rc::new(move |width, height| {
            sized.set_drawable_size(width, height);
        }));
        LAYERS.with(|l| l.borrow_mut().insert(id, layer.clone()));
        layer
    }
    fn replace_viewer_layer(&mut self) {
        if let Some((_, _, id)) = self.viewer_visual() {
            LAYERS.with(|l| l.borrow_mut().remove(&id));
        }
        self.renew_viewer_visual();
        let _ = self.viewer_layer();
    }
}
