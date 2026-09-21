//! Form-dialog scaffolding shared by every dialog in the crate: one state
//! entity, one field renderer, one commit step. The two document dialogs
//! ([`crate::document::dialogs`]) and the shell's new-archive dialog all
//! stand on this.

use gpui::{div, App, Div, Entity, Hsla, IntoElement, ParentElement, Styled, Window, px};
use gpui_kit::component::WindowExt;

/// Indices into a prompt's button list — `window.prompt` resolves the
/// answer to the button position, and raw numbers at the call sites
/// invited drift when the button order changed.
pub(crate) mod prompt_answer {
    pub const FIRST: usize = 0;
}

/// The form-dialog contract: one state entity, one field renderer, one
/// commit step.
pub(crate) trait FormDialog: Sized + 'static {
    const TITLE: &'static str;
    const WIDTH: f32;
    /// Draws the fields; called once per frame while the dialog is up.
    /// Takes the state entity (not `&self`) so control handlers can clone
    /// and update it.
    fn fields(state: &Entity<Self>, cx: &App) -> Div;
    /// Validates and acts on OK. Takes the entity so inputs can be read in
    /// a short borrow before any `&mut App` work. `false` keeps the dialog
    /// open.
    fn commit(state: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool;
}

/// Opens `state` as a form dialog. Every dialog in this crate goes through
/// here, so behavior like the veto rule stays uniform.
pub(crate) fn open_form<T: FormDialog>(window: &mut Window, cx: &mut App, state: Entity<T>) {
    window.open_dialog(cx, move |dialog, _window, _cx| {
        let fields_state = state.clone();
        let ok_state = state.clone();
        dialog
            .title(T::TITLE)
            .w(px(T::WIDTH))
            .content(move |content, _window, cx| content.child(T::fields(&fields_state, cx)))
            .on_ok(move |_, window, cx| T::commit(&ok_state, window, cx))
    });
}

/// A small muted caption above a dialog field.
pub(crate) fn field_label(text: &'static str, color: Hsla) -> Div {
    div()
        .pt_2()
        .pb_1()
        .text_xs()
        .text_color(color)
        .child(text)
}

/// A captioned field row: [`field_label`] above any control. The standard
/// shape of every form the crate renders.
pub(crate) fn labeled_field(label: &'static str, field: impl IntoElement, color: Hsla) -> Div {
    div()
        .flex()
        .flex_col()
        .child(field_label(label, color))
        .child(field)
}
