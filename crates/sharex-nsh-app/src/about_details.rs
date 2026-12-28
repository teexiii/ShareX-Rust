//! The About view's build details: what ShareX Canary is built with, the system it runs on, every component, and a button
//! that copies the summary for an issue report.

use nsh_base::{button, input};
use nsh_core::{geometry::px, prelude::*};
use sharex_l10n::{main as m, tr};
use sharex_nsh_ui::{ActionVariant, ShareXTheme, action_button};

use crate::components::{self, Group, Library, Runtime};
use crate::store::AppStore;

const LABEL_W: f32 = 130.0;
const LIST_H: f32 = 320.0;
const ROW_H: f32 = 24.0;

/// A row of the component list.
#[derive(Clone, PartialEq)]
enum Row {
    Group(Group),
    Item(&'static str, &'static str),
    Empty,
}

fn rows(filter: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    for group in [Group::ShareX, Group::Nsh, Group::ThirdParty] {
        let mut items = components::matching(group, filter).peekable();
        if items.peek().is_some() {
            rows.push(Row::Group(group));
            rows.extend(items.map(|(name, version)| Row::Item(name, version)));
        }
    }
    if rows.is_empty() {
        rows.push(Row::Empty);
    }
    rows
}

fn group_title(group: Group) -> &'static str {
    match group {
        Group::ShareX => "ShareX",
        Group::Nsh => "NSH",
        Group::ThirdParty => tr(m::AboutWindow_ThirdParty),
    }
}

fn heading(t: ShareXTheme, label: impl IntoReactive<SharedString> + 'static) -> impl IntoElement {
    text(label)
        .mt(px(8.0))
        .mb(px(4.0))
        .text_size(px(17.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || t.text_secondary())
}

fn value_text(t: ShareXTheme, value: impl Into<SharedString>) -> impl IntoElement {
    text(value.into())
        .text_size(px(13.0))
        .text_color(move || t.text())
}

fn row(
    t: ShareXTheme,
    label: impl Into<SharedString>,
    value: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_start()
        .my(px(2.0))
        .child(
            view().w(px(LABEL_W)).flex_none().child(
                text(label.into())
                    .text_size(px(13.0))
                    .text_color(move || t.text_secondary()),
            ),
        )
        .child(view().flex_1().min_w_0().child(value))
}

fn library_text(library: &Library) -> SharedString {
    match library {
        Library::Loaded(version) => version.clone().into(),
        Library::Checking => "\u{2026}".into(),
        Library::NotLoaded => tr(m::AboutWindow_NotLoaded).into(),
        Library::NotFound => tr(m::AboutWindow_NotFound).into(),
    }
}

fn nsh_value(store: AppStore) -> impl IntoElement {
    let t = store.theme;
    let commit = components::nsh_short_commit();
    view()
        .flex_row()
        .flex_wrap()
        .gap(px(8.0))
        .child(value_text(t, components::NSH_VERSION))
        .child(value_text(t, tr(m::AboutWindow_ShareXFork)))
        .child(
            button()
                .test_id("about-nsh-commit")
                .on_press(move || store.open_external_url(&components::nsh_commit_url()))
                .flex_none()
                .cursor_pointer()
                .border_b_1()
                .border_color(move || t.link())
                .child(
                    text(commit)
                        .text_size(px(13.0))
                        .text_color(move || t.link()),
                ),
        )
}

/// The "Built with" and "This system" rows, in the current language.
fn summary(store: AppStore, runtime: Runtime) -> impl IntoElement {
    let t = store.theme;
    let mut built = view()
        .test_id("about-built-with")
        .flex_col()
        .child(heading(t, tr(m::AboutWindow_BuiltWith)))
        .child(row(t, "NSH", nsh_value(store)));
    if let Some(gtk) = &runtime.gtk {
        built = built.child(row(t, "GTK", value_text(t, gtk.clone())));
    }
    built = built
        .child(row(
            t,
            "FFmpeg",
            value_text(t, library_text(&runtime.ffmpeg)),
        ))
        .child(row(
            t,
            "ONNX Runtime",
            value_text(t, library_text(&runtime.onnx)),
        ))
        .child(row(t, "SQLite", value_text(t, runtime.sqlite)))
        .child(row(
            t,
            tr(m::AboutWindow_RustCompiler),
            value_text(t, components::RUSTC_VERSION),
        ));
    view()
        .flex_col()
        .child(built)
        .child(heading(t, tr(m::AboutWindow_ThisSystem)))
        .child(row(
            t,
            tr(m::AboutWindow_OperatingSystem),
            value_text(t, runtime.os),
        ))
        .child(row(
            t,
            tr(m::AboutWindow_Display),
            value_text(t, runtime.display),
        ))
}

fn component_row(t: ShareXTheme, row: Row) -> impl IntoElement {
    let (name, version, weight): (SharedString, &str, _) = match row {
        Row::Group(group) => (group_title(group).into(), "", FontWeight::SEMIBOLD),
        Row::Item(name, version) => (name.into(), version, FontWeight::NORMAL),
        Row::Empty => (tr(m::AboutWindow_NoMatches).into(), "", FontWeight::NORMAL),
    };
    view()
        .w_full()
        .h(px(ROW_H))
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .child(
            text(name)
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .font_weight(weight)
                .text_color(move || t.text()),
        )
        .child(
            text(version.to_owned())
                .flex_none()
                .text_size(px(12.0))
                .text_color(move || t.text_secondary()),
        )
}

fn component_list(t: ShareXTheme, filter: Signal<String>) -> impl IntoElement {
    let shown = computed(move || rows(&filter.get()));
    view()
        .flex_col()
        .gap(px(6.0))
        .child(
            input()
                .test_id("about-component-filter")
                .value(move || filter.get())
                .on_change(move |value: &str| filter.set(value.to_owned()))
                .placeholder(tr(m::AboutWindow_FilterComponents))
                .h(px(30.0))
                .px_3()
                .rounded(px(4.0))
                .bg(move || t.control_bg())
                .border_1()
                .border_color(move || t.control_border())
                .text_color(move || t.text()),
        )
        .child(
            list(
                move || shown.with(Vec::len),
                move |at| {
                    let current = move || {
                        shown
                            .with(|rows| rows.get(at.index()).cloned())
                            .unwrap_or(Row::Empty)
                    };
                    view()
                        .w_full()
                        .h(px(ROW_H))
                        .child(dynamic(move || component_row(t, current())))
                },
            )
            .test_id("about-component-list")
            .h(px(LIST_H))
            .border_1()
            .border_color(move || t.control_border())
            .rounded(px(4.0)),
        )
}

/// The build details, above Team and Links. `title` is the product and version line of the side panel.
pub(crate) fn build_details(store: AppStore, title: String) -> impl IntoElement {
    let t = store.theme;
    // Read once each time About opens. Nothing here loads a library.
    let first = Runtime::read();
    let runtime = signal(first.clone());
    spawn(async move {
        if let Ok(checked) = blocking(move || first.check_libraries()).await {
            runtime.set(checked);
        }
    });
    let open = signal(false);
    let copied = signal(false);
    let filter = signal(String::new());
    view()
        .w_full()
        .flex_col()
        .mb(px(14.0))
        .child(dynamic(move || {
            let _ = t.language.get();
            summary(store, runtime.get())
        }))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .my(px(8.0))
                .child(action_button(
                    t,
                    move || {
                        let _ = t.language.get();
                        let arrow = if open.get() { '\u{25BE}' } else { '\u{25B8}' };
                        let count = components::COMPONENTS.len().to_string();
                        SharedString::from(format!(
                            "{arrow} {}",
                            tr(m::AboutWindow_AllComponents).replace("{0}", &count)
                        ))
                    },
                    ActionVariant::Secondary,
                    move || open.update(|open| *open = !*open),
                ))
                .child(action_button(
                    t,
                    move || {
                        let _ = t.language.get();
                        let key = if copied.get() {
                            m::AboutWindow_Copied
                        } else {
                            m::AboutWindow_CopyDetails
                        };
                        SharedString::from(tr(key))
                    },
                    ActionVariant::Secondary,
                    move || {
                        let report = components::report(&title, &runtime.get_untracked());
                        match crate::tool_windows::copy_text_to_clipboard(report) {
                            Ok(()) => copied.set(true),
                            Err(error) => store.status_line.set(error),
                        }
                    },
                )),
        )
        .child(when(move || open.get(), move || component_list(t, filter)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_group_the_components_and_say_when_nothing_matches() {
        let all = rows("");
        assert!(all[0] == Row::Group(Group::ShareX));
        assert_eq!(all.len(), components::COMPONENTS.len() + 3);
        assert!(rows("nsh-core").len() == 2);
        assert!(rows("no such component") == [Row::Empty]);
    }
}
