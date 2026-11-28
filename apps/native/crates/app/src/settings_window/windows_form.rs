//! Settings' page on Windows: the panel's semantic tree is drawn by the
//! GPUI surface renderer in the Settings window (`builtins.rs`), as every
//! other panel is, so no separate form holds it. The type stays for the
//! host's bookkeeping, which never makes one here.
use crate::session::Controller;
use gpui::Context;
use pm_builtins::Publication;

pub(crate) struct Form {
    publication: Option<Publication>,
}

impl Form {
    pub(crate) fn reset(&mut self) {}
    pub(crate) fn show_memory_status(
        &mut self,
        _message: &str,
        _retry: bool,
        _tokens: &pm_design::Tokens,
        _cx: &mut Context<Controller>,
    ) {
    }
    pub(crate) fn take_publication(&mut self) -> Option<Publication> {
        self.publication.take()
    }
    pub(crate) fn publish(
        &mut self,
        publication: Publication,
        _tokens: &pm_design::Tokens,
        _cx: &mut Context<Controller>,
    ) {
        self.publication = Some(publication);
    }
    pub(crate) fn reveal(&mut self, _section: &str) {}
}
