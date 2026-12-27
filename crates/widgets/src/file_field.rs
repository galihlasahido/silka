//! `file_field()` — the name of a chosen file, and a button to choose one.
//!
//! ```
//! # let fonts = silka_widgets::Fonts::bundled_only();
//! # let theme = silka_theme::Theme::cupertino(silka_theme::Appearance::Light);
//! # silka_widgets::with_ambient(&fonts, theme, || {
//! use silka_widgets::file_field;
//!
//! let view = file_field("/home/ana/letter.pdf")
//!     .label("Attachment")
//!     .on_browse(|| println!("open the system's file dialog"))
//!     .on_clear(|| println!("no file"));
//! # let _ = view;
//! # });
//! ```
//!
//! The field shows and asks; it does not open the system's dialog. That one
//! blocks until it is answered and needs the window, neither of which a widget
//! has. In an application built with the `silka` crate, `FileChooser` does it;
//! `docs/COOKBOOK.md` has the whole view.

use std::path::Path;

use silka_core::access::{AccessNode, AccessRole};
use silka_core::scheduler::Dirty;
use silka_core::signals::Key;
use silka_core::tree::{BoxConstraints, CrossAlign, LayoutCtx, RenderNode};
use silka_core::view::{expanded, row, Builder, View, ViewNode};
use silka_core::Callback;
use silka_paint::{Point, Size};
use silka_theme::{SpaceToken, Theme};

use crate::button::{button_variant_in, ButtonVariant};
use crate::fonts::Fonts;
use crate::icon::IconName;
use crate::icon_button::icon_button_in;
use crate::images::active_images;
use crate::text_field::text_field_in;

/// A field for the file at `path`; an empty path is no file. See the
/// [module docs](self).
///
/// Use [`file_field_in`] outside a build pass.
pub fn file_field(path: impl AsRef<Path>) -> FileField {
    file_field_in(&crate::active_fonts(), &crate::active_theme(), path)
}

/// [`file_field`] with an explicit engine and theme.
pub fn file_field_in(fonts: &Fonts, theme: &Theme, path: impl AsRef<Path>) -> FileField {
    let path = path.as_ref();
    FileField {
        fonts: fonts.clone(),
        theme: *theme,
        key: None,
        // A folder chosen at the top of a disk has no name of its own.
        name: path
            .file_name()
            .map_or(path.to_string_lossy(), |n| n.to_string_lossy())
            .into_owned(),
        label: None,
        placeholder: "No file chosen".into(),
        button: "Choose…".into(),
        clear: "Remove file".into(),
        disabled: false,
        on_browse: None,
        on_clear: None,
    }
}

/// Builder for a file field. See [`file_field`].
#[derive(Clone)]
pub struct FileField {
    fonts: Fonts,
    theme: Theme,
    key: Option<Key>,
    name: String,
    label: Option<String>,
    placeholder: String,
    button: String,
    clear: String,
    disabled: bool,
    on_browse: Option<Callback>,
    on_clear: Option<Callback>,
}

impl FileField {
    /// Identity among siblings.
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// The field's name for a screen reader.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// What stands there without a file; "No file chosen" when not given.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// The text on the button; "Choose…" when not given.
    pub fn button_label(mut self, label: impl Into<String>) -> Self {
        self.button = label.into();
        self
    }

    /// The name of the remove button for a screen reader; "Remove file" when not
    /// given.
    pub fn clear_label(mut self, label: impl Into<String>) -> Self {
        self.clear = label.into();
        self
    }

    /// Nothing can be chosen for now.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The button was pressed: ask for a file.
    pub fn on_browse(mut self, f: impl Fn() + 'static) -> Self {
        self.on_browse = Some(Callback::new(f));
        self
    }

    /// Show a button that takes the file away again, while there is one.
    pub fn on_clear(mut self, f: impl Fn() + 'static) -> Self {
        self.on_clear = Some(Callback::new(f));
        self
    }
}

/// Take the whole width on offer, as a text field does. A row with a flexible
/// child would otherwise shrink to the children that are not flexible.
pub(crate) fn fill_width(mut c: BoxConstraints) -> BoxConstraints {
    if c.has_bounded_width() {
        c.min_width = c.max_width;
    }
    c
}

/// The node around a [`file_field`]: it only claims the width.
#[derive(Debug, Clone)]
struct FileFieldBox;

impl RenderNode for FileFieldBox {
    fn type_name(&self) -> &'static str {
        "FileField"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let child = ctx.child(0);
        let size = ctx.layout_child(child, fill_width(constraints));
        ctx.place_child(child, Point::ZERO);
        size
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }
}

impl ViewNode for FileFieldBox {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(self.clone())
    }

    fn update(&self, _node: &mut dyn RenderNode) -> Dirty {
        Dirty::NONE
    }
}

impl From<FileField> for View {
    fn from(f: FileField) -> View {
        let t = &f.theme;
        let mut field = text_field_in(&f.fonts, t, f.name.clone())
            .placeholder(f.placeholder)
            .read_only(true)
            .disabled(f.disabled);
        if let Some(label) = &f.label {
            field = field.label(label.clone());
        }
        let mut choose = button_variant_in(&f.fonts, t, f.button, ButtonVariant::Secondary)
            .disabled(f.disabled || f.on_browse.is_none());
        if let Some(on_browse) = f.on_browse {
            choose = choose.on_press(move || on_browse.call());
        }
        let mut parts: Vec<View> = vec![expanded(field).into()];
        if let Some(on_clear) = f.on_clear.filter(|_| !f.name.is_empty()) {
            parts.push(
                icon_button_in(&active_images(), t, IconName::Close, f.clear)
                    .sm()
                    .disabled(f.disabled)
                    .key("clear")
                    .on_press(move || on_clear.call())
                    .into(),
            );
        }
        // A key of its own, so that it stays the same button when the one before
        // it comes and goes, and keeps its focus.
        parts.push(choose.key("choose").into());
        let mut view = Builder::new(FileFieldBox).child(
            row(parts)
                .spacing(t.space_of(SpaceToken::S2))
                .cross(CrossAlign::Center),
        );
        if let Some(key) = f.key {
            view = view.key(key);
        }
        view.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::tree::RenderTree;
    use silka_core::view::{column, reconcile};
    use silka_theme::{Appearance, Preset};

    fn laid_out(view: impl Into<View>, width: f32) -> RenderTree {
        let mut tree = RenderTree::new();
        reconcile(&mut tree, column([view.into()]));
        tree.layout(BoxConstraints::tight(Size::new(width, 400.0)));
        tree
    }

    #[test]
    fn a_long_name_leaves_room_for_the_buttons() {
        let fonts = Fonts::bundled_only();
        for preset in Preset::ALL {
            let theme = Theme::new(preset, Appearance::Dark);
            let name = "A very long name that nobody would type 0001.png";
            let field = file_field_in(&fonts, &theme, format!("/tmp/{name}"))
                .label("Photo")
                .on_browse(|| {})
                .on_clear(|| {});
            let tree = laid_out(field, 400.0);
            let access = tree.access_tree(None);
            let input = access.find_label("Photo").unwrap();
            assert_eq!(input.node.value.as_deref(), Some(name));
            assert!(input.bounds.size.width > 150.0, "{:?}", input.bounds);
            let mut x = input.bounds.max_x();
            for name in ["Remove file", "Choose…"] {
                let b = access.find_label(name).unwrap().bounds;
                assert!(b.min_x() >= x && b.size.height >= 44.0, "{name} {b:?}");
                x = b.max_x();
            }
            assert!((x - 400.0).abs() < 1.0, "{x}");
        }
    }

    #[test]
    fn nothing_to_remove_without_a_file() {
        let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Dark));
        let tree = laid_out(file_field_in(&fonts, &theme, "").on_clear(|| {}), 400.0);
        assert!(tree.access_tree(None).find_label("Remove file").is_none());
    }
}
