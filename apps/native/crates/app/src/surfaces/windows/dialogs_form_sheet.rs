//! Pre-compose on Windows: the reviewed surface's copy in the GPUI sheet
//! the shared `Sheet` builder draws, answering as the AppKit sheet does.
use super::*;
use crate::sheets::{OpenSheet, Sheet};
use std::rc::Rc;

/// A live sheet: `result` answers once, with the draft or `None`.
pub struct PrecomposeSheet {
    pub target: Rc<OpenSheet>,
    pub result: async_channel::Receiver<Option<PrecomposeDraft>>,
}

/// Pre-compose as an owner-window sheet.
pub fn precompose_sheet(
    owner: &crate::platform::NSWindow,
    draft: &PrecomposeDraft,
    tokens: &pm_design::Tokens,
    _mtm: (),
) -> PrecomposeSheet {
    let surface = draft.surface(DialogId("precompose".into()), WindowId("editor".into()));
    let field = |id: &str| surface.fields.iter().find(|f| f.id == id).expect("field");
    let mut sheet = Sheet::new(&surface.title, tokens, true);
    sheet.text("name", &field("name").label, &draft.name, false, true);
    // Leave or Move: one choice, the AppKit sheet's two radio buttons.
    let leave = draft.leave && draft.can_leave;
    let modes = vec![field("leave").label.clone(), field("move").label.clone()];
    sheet.popup("mode", "Attributes", &modes, if leave { 0 } else { 1 }, field("leave").enabled);
    for id in ["leave", "move"] {
        if let Some(text) = &field(id).description {
            sheet.note(text, text, tokens.colors.muted);
        }
    }
    for (id, value) in [
        ("adjust", draft.adjust_duration),
        ("size", draft.size_to_selection),
        ("open", draft.open_after),
    ] {
        let field = field(id);
        let enabled = field.enabled && !(leave && matches!(id, "adjust" | "size"));
        sheet.toggle(id, &field.label, value, enabled);
    }
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("confirm", "Pre-compose", true, true, false);
    sheet.footer(&["cancel", "confirm"], None);
    let open = Rc::new(OpenSheet::present((sheet, ()), owner, Some("name")));
    let (done, result) = async_channel::bounded(1);
    let draft = draft.clone();
    let answering = open.clone();
    pm_shell::defer(move |cx| {
        cx.spawn(async move |_| {
            let open = answering;
            let on = |id: &str| open.text(id) == "true";
            while let Ok(action) = open.actions.recv().await {
                let answer = match action.as_str() {
                    "mode" => {
                        let leave = open.popup("mode") == Some(0);
                        open.enable("adjust", !leave);
                        open.enable("size", !leave);
                        continue;
                    }
                    "confirm" => Some(PrecomposeDraft {
                        name: open.text("name"),
                        leave: open.popup("mode") == Some(0),
                        adjust_duration: on("adjust"),
                        size_to_selection: on("size"),
                        open_after: on("open"),
                        ..draft.clone()
                    }),
                    "cancel" => None,
                    _ => continue,
                };
                open.close();
                let _ = done.try_send(answer);
                return;
            }
            // Closed some other way: cancelled.
            let _ = done.try_send(None);
        })
        .detach();
    });
    PrecomposeSheet { target: open, result }
}
