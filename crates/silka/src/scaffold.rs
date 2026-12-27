//! [`scaffold()`]: the frame of an ordinary desktop window.
//!
//! ```text
//! ┌───────────┬──────────────────────────────┐
//! │           │ ☰ Title            [actions] │
//! │ navigation├──────────────────────────────┤
//! │           │ body                         │
//! │           ├──────────────────────────────┤
//! │           │ status                       │
//! └───────────┴──────────────────────────────┘
//! ```

use std::rc::Rc;

use silka_core::app::BuildCtx;
use silka_core::signals::{use_signal, Key, Signal};
use silka_core::tree::CrossAlign;
use silka_core::view::{column, expanded, fixed, row, View};
use silka_paint::Insets;
use silka_platform::ThemeControl;
use silka_theme::{Appearance, FontToken, Theme};
use silka_widgets::overlay::OverlayBuilder;
use silka_widgets::sidebar::content_background;
use silka_widgets::{
    active_theme, divider, icon_button, overlay_layer, scroll_view, sidebar, sidebar_item,
    sidebar_section, spacer, text, title_bar, title_bar_text, ButtonVariant, IconButton, IconName,
    SidebarStyle,
};

use crate::app::window_buttons;

/// Width of the navigation sidebar, in multiples of the body type size.
///
/// Type size rather than spacing steps, because what has to fit is text, and
/// density leaves type alone.
const SIDEBAR_EM: f32 = 14.0;

/// The frame of a window: title bar, and optionally a sidebar, a status bar and
/// whatever floats above it all.
///
/// Holds its own state (whether the sidebar is folded away), so it follows the
/// rule of [`use_signal`]: call it on every build, never inside an `if`.
///
/// ```no_run
/// use silka::prelude::*;
///
/// #[derive(Clone, Copy, PartialEq)]
/// enum Page {
///     Inbox,
///     Archive,
/// }
///
/// fn window(cx: &BuildCtx) -> View {
///     let page = use_signal(|| Page::Inbox);
///     scaffold(cx, "Mail")
///         .sidebar(
///             navigation(page)
///                 .section("Mailboxes")
///                 .item(Page::Inbox, "Inbox")
///                 .item(Page::Archive, "Archive"),
///         )
///         .action(appearance_button(cx))
///         .status("Up to date")
///         .body(match page.get() {
///             // A component each, so every page keeps its own signals.
///             Page::Inbox => component("inbox", |_cx| text("Nothing new").into()),
///             Page::Archive => component("archive", |_cx| text("Empty").into()),
///         })
///         .into()
/// }
///
/// app("Mail").merged_title_bar().run(window).unwrap();
/// ```
pub fn scaffold(cx: &BuildCtx, title: impl Into<String>) -> Scaffold {
    Scaffold {
        title: title.into(),
        window_buttons: window_buttons(cx),
        folded: use_signal(|| false),
        toggle_label: "Toggle sidebar".to_string(),
        sidebar: None,
        actions: Vec::new(),
        body: None,
        status: None,
        overlays: Vec::new(),
    }
}

/// A window frame being described. See [`scaffold()`].
pub struct Scaffold {
    title: String,
    window_buttons: f32,
    folded: Signal<bool>,
    toggle_label: String,
    sidebar: Option<SidebarParts>,
    actions: Vec<View>,
    body: Option<View>,
    status: Option<View>,
    overlays: Vec<OverlayBuilder>,
}

impl Scaffold {
    /// A sidebar as tall as the window, and a button that folds it away.
    pub fn sidebar<T: Clone + PartialEq + 'static>(mut self, navigation: Navigation<T>) -> Self {
        self.sidebar = Some(navigation.into_parts());
        self
    }

    /// What a screen reader calls the button that folds the sidebar.
    pub fn sidebar_toggle_label(mut self, label: impl Into<String>) -> Self {
        self.toggle_label = label.into();
        self
    }

    /// Add a control at the end of the title bar.
    pub fn action(mut self, control: impl Into<View>) -> Self {
        self.actions.push(control.into());
        self
    }

    /// The window's content. It gets all the room that is left; wrap it in
    /// [`scroll_view`](fn@crate::widgets::scroll_view) when it can be taller than that.
    pub fn body(mut self, body: impl Into<View>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// A line of secondary text along the bottom.
    pub fn status(self, line: impl Into<String>) -> Self {
        let line = text(line)
            .font(FontToken::Subheadline)
            .color(active_theme().color.secondary_label)
            .single_line();
        self.status_bar(line)
    }

    /// Any view along the bottom.
    pub fn status_bar(mut self, content: impl Into<View>) -> Self {
        self.status = Some(content.into());
        self
    }

    /// Float a dialog, sheet, drawer or toast stack above the window.
    pub fn overlay(mut self, overlay: impl Into<OverlayBuilder>) -> Self {
        self.overlays.push(overlay.into());
        self
    }
}

impl From<Scaffold> for View {
    fn from(s: Scaffold) -> View {
        let t = active_theme();
        let folded = s.folded.get();
        let has_sidebar = s.sidebar.is_some();

        let mut bar: Vec<View> = Vec::with_capacity(s.actions.len() + 3);
        if has_sidebar {
            let toggle = s.folded;
            bar.push(
                icon_button(IconName::Menu, s.toggle_label)
                    .variant(ButtonVariant::Ghost)
                    .toggled(!folded)
                    .on_press(move || toggle.update(|f| *f = !*f))
                    .into(),
            );
        }
        bar.push(title_bar_text(s.title.clone()));
        bar.push(spacer().into());
        bar.extend(s.actions);

        // An open sidebar carries the window's buttons; otherwise this bar does.
        let leading = if has_sidebar && !folded {
            0.0
        } else {
            s.window_buttons
        };
        let mut main: Vec<View> = vec![
            title_bar(leading, bar),
            divider().into(),
            expanded(s.body.unwrap_or_else(|| fixed(0.0, 0.0).into())).into(),
        ];
        if let Some(status) = s.status {
            main.push(divider().into());
            main.push(
                row([status])
                    .cross(CrossAlign::Center)
                    .padding(Insets::symmetric(t.space(4.0), t.space(2.0)))
                    .into(),
            );
        }

        let main: View = column(main).cross(CrossAlign::Stretch).into();
        let page = match s.sidebar {
            Some(parts) => row([
                parts.view(&t, &s.title, s.window_buttons, folded),
                expanded(main).into(),
            ]),
            None => row([View::from(expanded(main))]),
        }
        .cross(CrossAlign::Stretch)
        .background(content_background(&t));

        let mut layer = overlay_layer(page);
        for overlay in s.overlays {
            layer = layer.overlay(overlay);
        }
        layer.into()
    }
}

/// The entries of a sidebar, and the signal that says which one is open.
///
/// `T` is usually an enum with one variant per page. See [`scaffold()`].
pub fn navigation<T: Clone + PartialEq + 'static>(selected: Signal<T>) -> Navigation<T> {
    Navigation {
        selected,
        heading: None,
        label: None,
        entries: Vec::new(),
        on_select: None,
    }
}

enum Entry<T> {
    Section(String),
    Item {
        target: T,
        label: String,
        icon: Option<IconName>,
        badge: Option<String>,
    },
}

/// Sidebar entries being described. See [`navigation`].
pub struct Navigation<T: 'static> {
    selected: Signal<T>,
    heading: Option<String>,
    label: Option<String>,
    entries: Vec<Entry<T>>,
    on_select: Option<Rc<dyn Fn(T)>>,
}

impl<T: Clone + PartialEq + 'static> Navigation<T> {
    /// The name at the top of the sidebar, such as the application's.
    pub fn heading(mut self, heading: impl Into<String>) -> Self {
        self.heading = Some(heading.into());
        self
    }

    /// What a screen reader calls the sidebar. "Navigation" unless set.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// A caption over the items that follow.
    pub fn section(mut self, title: impl Into<String>) -> Self {
        self.entries.push(Entry::Section(title.into()));
        self
    }

    /// Run this for a chosen entry instead of writing the signal, for an
    /// application that decides itself whether the page may open.
    pub fn on_select(mut self, select: impl Fn(T) + 'static) -> Self {
        self.on_select = Some(Rc::new(select));
        self
    }

    /// An entry that opens `target`.
    pub fn item(mut self, target: T, label: impl Into<String>) -> Self {
        self.entries.push(Entry::Item {
            target,
            label: label.into(),
            icon: None,
            badge: None,
        });
        self
    }

    /// Put an icon on the item added last.
    pub fn icon(mut self, name: IconName) -> Self {
        if let Some(Entry::Item { icon, .. }) = self.entries.last_mut() {
            *icon = Some(name);
        }
        self
    }

    /// Put a count or a short note on the item added last.
    pub fn badge(mut self, note: impl Into<String>) -> Self {
        if let Some(Entry::Item { badge, .. }) = self.entries.last_mut() {
            *badge = Some(note.into());
        }
        self
    }

    fn into_parts(self) -> SidebarParts {
        let t = active_theme();
        let style = SidebarStyle::source_list(&t);
        let selected = self.selected;
        let current = selected.get();
        let mut rows: Vec<View> = Vec::with_capacity(self.entries.len());
        let top = match self.entries.first() {
            Some(Entry::Item { .. }) => t.space(1.0),
            // A caption brings its own.
            _ => 0.0,
        };
        for (index, entry) in self.entries.into_iter().enumerate() {
            rows.push(match entry {
                Entry::Section(title) => {
                    // A caption sits closer to its own rows than to the group above.
                    let top = if index == 0 { 1.0 } else { 4.0 };
                    row([sidebar_section(title).color(t.color.secondary_label)])
                        .padding(Insets {
                            top: t.space(top),
                            bottom: t.space(1.0),
                            ..Insets::symmetric(t.space(2.5), 0.0)
                        })
                        .into()
                }
                Entry::Item {
                    target,
                    label,
                    icon,
                    badge,
                } => {
                    let on_select = self.on_select.clone();
                    let mut item = sidebar_item(label)
                        .key(Key::num(index as i64))
                        .style(style)
                        .selected(target == current)
                        .on_press(move || match &on_select {
                            Some(select) => select(target.clone()),
                            None => {
                                selected.set_if_changed(target.clone());
                            }
                        });
                    if let Some(icon) = icon {
                        item = item.icon(icon);
                    }
                    if let Some(badge) = badge {
                        item = item.badge(badge);
                    }
                    item.into()
                }
            });
        }
        SidebarParts {
            heading: self.heading,
            label: self.label.unwrap_or_else(|| "Navigation".to_string()),
            style,
            top,
            rows,
        }
    }
}

/// A [`Navigation`] with its entry type erased.
struct SidebarParts {
    heading: Option<String>,
    label: String,
    style: SidebarStyle,
    /// Room above the first row, in points.
    top: f32,
    rows: Vec<View>,
}

impl SidebarParts {
    fn view(self, t: &Theme, title: &str, window_buttons: f32, folded: bool) -> View {
        let heading = self.heading.unwrap_or_else(|| title.to_string());
        let rows = column(self.rows)
            .cross(CrossAlign::Stretch)
            .padding(Insets {
                top: self.top,
                bottom: t.space(3.0),
                ..Insets::symmetric(t.space(2.0), 0.0)
            });
        sidebar([
            title_bar(window_buttons.max(t.space(4.5)), [title_bar_text(heading)]),
            expanded(scroll_view(rows)).into(),
        ])
        .style(self.style)
        .width(t.typography.body_size * SIDEBAR_EM)
        .collapsed(folded)
        .label(self.label)
        .into()
    }
}

/// A sun or moon button that switches between light and dark.
///
/// The window follows the OS until it is pressed. For a setting with a "follow
/// the system" option, use [`ThemeControl`] directly.
pub fn appearance_button(cx: &BuildCtx) -> IconButton {
    let theme = ThemeControl::of(cx);
    let (icon, label) = match theme.theme().appearance {
        Appearance::Dark => (IconName::Sun, "Switch to light mode"),
        Appearance::Light => (IconName::Moon, "Switch to dark mode"),
    };
    icon_button(icon, label)
        .variant(ButtonVariant::Ghost)
        .on_press(move || theme.toggle_appearance())
}
