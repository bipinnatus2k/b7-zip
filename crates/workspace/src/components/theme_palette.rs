//! The theme palette: gpui-kit's Command list over the embedded theme
//! catalogue, previewed live while the highlight moves.
//!
//! Mirrors the upstream gallery's `SelectTheme` palette: opening starts a
//! preview session, moving the highlight applies that theme to both component
//! families, Enter commits the highlighted theme to the settings store, and
//! Escape/closing the dialog restores the committed selection. The palette
//! itself never writes settings; [`appearance`] owns the state machine.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, AppContext as _, Focusable as _, ParentElement as _, SharedString, Styled as _, Window, px,
};
use gpui_kit::component::{
    ActiveTheme as _, IconName, IndexPath, WindowExt as _,
    command::{Command, CommandEntry, CommandGroup, CommandItem, CommandState},
};

/// Opens the palette over `window`, previewing themes as the highlight moves.
pub(crate) fn open(window: &mut Window, cx: &mut App) {
    let groups: Rc<[Vec<SharedString>; 2]> = Rc::new([
        appearance::light_theme_names(cx),
        appearance::dark_theme_names(cx),
    ]);

    appearance::begin_preview(cx);

    let palette = cx.new(|cx| CommandState::new(window, cx));
    let palette_for_content = palette.clone();
    let focus_on_mount = Rc::new(Cell::new(true));

    window.open_dialog(cx, move |dialog, _, _| {
        let palette = palette_for_content.clone();
        let groups = groups.clone();
        let focus_on_mount = focus_on_mount.clone();
        dialog
            .close_button(false)
            .overlay_closable(false)
            .p_0()
            .on_close(|_, _, cx| appearance::cancel_preview(cx))
            .content(move |content, window, cx| {
                if focus_on_mount.replace(false) {
                    let palette = palette.clone();
                    let groups = groups.clone();
                    let active = cx.theme().theme_name().clone();
                    window.defer(cx, move |window, cx| {
                        // Start on the theme in force so Enter without moving
                        // changes nothing; the model is installed by the first
                        // Command render, which this deferred task follows.
                        let index = index_of(&groups, &active);
                        palette.update(cx, |state, cx| state.set_selected_index(index, window, cx));
                        palette.read(cx).focus_handle(cx).focus(window, cx);
                    });
                }

                // Rebuilt each render so the check follows the previewed
                // theme, not just the one in force when the palette opened.
                let entries = theme_entries(&groups, cx.theme().theme_name());
                let preview_groups = groups.clone();
                let commit_groups = groups.clone();
                let command = Command::new(&palette)
                    .bordered(false)
                    .rounded(cx.theme().radius_lg)
                    .placeholder("搜索主题…")
                    .max_h(px(420.))
                    .on_select(move |index, _, cx| {
                        if let Some(name) = name_at(&preview_groups, index) {
                            appearance::preview_theme(cx, name.as_ref());
                        }
                    })
                    .on_confirm(move |index, window, cx| {
                        if let Some(name) = name_at(&commit_groups, index) {
                            appearance::commit_preview(cx, name.as_ref());
                        }
                        window.close_dialog(cx);
                    });
                content.child(with_entries(command, entries))
            })
    });
}

fn theme_entries(groups: &[Vec<SharedString>; 2], active: &SharedString) -> Vec<CommandEntry> {
    vec![
        CommandEntry::Group(
            CommandGroup::new()
                .label("浅色")
                .items(groups[0].iter().map(|name| item(name, active, "light"))),
        ),
        CommandEntry::Group(
            CommandGroup::new()
                .label("深色")
                .items(groups[1].iter().map(|name| item(name, active, "dark"))),
        ),
    ]
}

fn item(name: &SharedString, active: &SharedString, mode: &'static str) -> CommandItem {
    CommandItem::new()
        .label(name.clone())
        .icon(IconName::Palette)
        .checked(name == active)
        .keywords([mode])
}

/// The theme the palette row at `index` names. The two groups are built from
/// the same lists the entries are, so `section` picks the mode and `row` the
/// theme, unaffected by the search filter.
fn name_at(groups: &[Vec<SharedString>; 2], index: IndexPath) -> Option<SharedString> {
    groups.get(index.section)?.get(index.row).cloned()
}

/// The row `name` occupies in `groups`, or `None` when it is not registered.
fn index_of(groups: &[Vec<SharedString>; 2], name: &SharedString) -> Option<IndexPath> {
    groups.iter().enumerate().find_map(|(section, names)| {
        names
            .iter()
            .position(|candidate| candidate == name)
            .map(|row| IndexPath::default().section(section).row(row))
    })
}

fn with_entries(command: Command, entries: impl IntoIterator<Item = CommandEntry>) -> Command {
    entries
        .into_iter()
        .fold(command, |command, entry| match entry {
            CommandEntry::Item(item) => command.item(item),
            CommandEntry::Group(group) => command.group(group),
            CommandEntry::Separator => command.separator(),
        })
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::IndexPath;

    use super::{index_of, name_at};

    #[test]
    fn the_index_path_maps_back_to_its_theme() {
        let groups = [
            vec!["Light A".into(), "Light B".into()],
            vec!["Dark A".into()],
        ];

        assert_eq!(
            name_at(&groups, IndexPath::default().section(0).row(1)).as_deref(),
            Some("Light B")
        );
        assert_eq!(
            name_at(&groups, IndexPath::default().section(1).row(0)).as_deref(),
            Some("Dark A")
        );
        assert_eq!(
            name_at(&groups, IndexPath::default().section(2).row(0)),
            None
        );
        assert_eq!(
            name_at(&groups, IndexPath::default().section(1).row(3)),
            None
        );
    }

    #[test]
    fn index_of_finds_the_active_theme() {
        let groups = [
            vec!["Light A".into(), "Light B".into()],
            vec!["Dark A".into()],
        ];

        assert_eq!(
            index_of(&groups, &"Light B".into()),
            Some(IndexPath::default().section(0).row(1))
        );
        assert_eq!(
            index_of(&groups, &"Dark A".into()),
            Some(IndexPath::default().section(1).row(0))
        );
        assert_eq!(index_of(&groups, &"Missing".into()), None);
    }
}
