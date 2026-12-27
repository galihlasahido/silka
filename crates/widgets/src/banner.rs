//! `banner()` — a message that stays in the page, above what it is about.
//!
//! ```
//! # let fonts = silka_widgets::Fonts::bundled_only();
//! # let theme = silka_theme::Theme::cupertino(silka_theme::Appearance::Light);
//! # silka_widgets::with_ambient(&fonts, theme, || {
//! use silka_widgets::{banner, ToastTone};
//!
//! let view = banner("The list could not be refreshed")
//!     .tone(ToastTone::Error)
//!     .message("You are looking at the customers of 09:12.")
//!     .action("Try again", || println!("refresh"));
//! # let _ = view;
//! # });
//! ```
//!
//! Three things in the catalogue carry a message, and they differ in what the
//! reader has to do:
//!
//! | | Where | Until |
//! |---|---|---|
//! | [`toast`](crate::toast()) | over the window's edge | a few seconds pass |
//! | `banner` | in the page | what it says is no longer true |
//! | [`alert`](crate::alert) | in the middle, blocking everything | it is answered |
//!
//! It has the four tones of a toast, each with its own symbol, so the meaning
//! does not hang on colour. A screen reader announces it when it appears, and an
//! error interrupts.

use silka_core::access::{AccessLive, AccessNode, AccessRole};
use silka_core::scheduler::Dirty;
use silka_core::signals::Key;
use silka_core::tree::{BoxConstraints, CrossAlign, LayoutCtx, RenderNode};
use silka_core::view::{column, div, expanded, row, Builder, View, ViewNode};
use silka_core::Callback;
use silka_paint::{Point, Size};
use silka_theme::{ColorToken, FontToken, RadiusToken, SpaceToken, Theme};

use crate::badge::SOFT_TINT;
use crate::button::{button_variant_in, ButtonVariant};
use crate::fonts::Fonts;
use crate::icon::{icon_in, IconName};
use crate::icon_button::icon_button_in;
use crate::images::active_images;
use crate::text::text_in;
use crate::toast::ToastTone;

/// The node behind [`banner`]: it only speaks for its content.
#[derive(Debug, Clone, PartialEq)]
pub struct BannerBox {
    tone: ToastTone,
    title: String,
    message: Option<String>,
}

impl RenderNode for BannerBox {
    fn type_name(&self) -> &'static str {
        "Banner"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let child = ctx.child(0);
        let size = ctx.layout_child(child, crate::file_field::fill_width(constraints));
        ctx.place_child(child, Point::ZERO);
        size
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Group;
        node.label = Some(self.title.clone());
        node.value.clone_from(&self.message);
        node.live = match self.tone {
            ToastTone::Error => AccessLive::Assertive,
            _ => AccessLive::Polite,
        };
    }
}

impl ViewNode for BannerBox {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(self.clone())
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<BannerBox>()
            .expect("the same view type means the same render node type");
        if n == self {
            return Dirty::NONE;
        }
        n.clone_from(self);
        Dirty::PAINT
    }
}

/// A message in the page. See the [module docs](self).
///
/// Use [`banner_in`] outside a build pass.
pub fn banner(title: impl Into<String>) -> Banner {
    banner_in(&crate::active_fonts(), &crate::active_theme(), title)
}

/// [`banner`] with an explicit engine and theme.
pub fn banner_in(fonts: &Fonts, theme: &Theme, title: impl Into<String>) -> Banner {
    Banner {
        fonts: fonts.clone(),
        theme: *theme,
        key: None,
        tone: ToastTone::default(),
        title: title.into(),
        message: None,
        action: None,
        on_dismiss: None,
    }
}

/// Builder for a banner. See [`banner`].
#[derive(Clone)]
pub struct Banner {
    fonts: Fonts,
    theme: Theme,
    key: Option<Key>,
    tone: ToastTone,
    title: String,
    message: Option<String>,
    action: Option<(String, Callback)>,
    on_dismiss: Option<Callback>,
}

impl Banner {
    /// Identity among siblings.
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// What kind of message it is; information when not given.
    pub fn tone(mut self, tone: ToastTone) -> Self {
        self.tone = tone;
        self
    }

    /// More than fits in the title: what it means, what to do.
    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// One button, for the thing most readers want to do about it.
    pub fn action(mut self, label: impl Into<String>, f: impl Fn() + 'static) -> Self {
        self.action = Some((label.into(), Callback::new(f)));
        self
    }

    /// Show a close button. The banner does not hide itself: leave it out of the
    /// view from then on.
    pub fn on_dismiss(mut self, f: impl Fn() + 'static) -> Self {
        self.on_dismiss = Some(Callback::new(f));
        self
    }
}

impl From<Banner> for View {
    fn from(b: Banner) -> View {
        let t = &b.theme;
        let ink = b.tone.ink(t);
        let mut lines: Vec<View> = vec![text_in(&b.fonts, b.title.clone())
            .font(FontToken::Body)
            .font_semibold()
            .text_color(ColorToken::Label)
            .role(AccessRole::Container)
            .into()];
        if let Some(message) = &b.message {
            lines.push(
                text_in(&b.fonts, message.clone())
                    .font(FontToken::Subheadline)
                    // The secondary colour is made for a plain page; on the tint
                    // of a warning it is too faint to read.
                    .text_color(ColorToken::Label)
                    .role(AccessRole::Container)
                    .into(),
            );
        }
        let mut parts: Vec<View> = vec![
            icon_in(&active_images(), t, b.tone.icon())
                .size(SpaceToken::S5)
                .color_raw(ink)
                .into(),
            expanded(column(lines).spacing(t.space_of(SpaceToken::S1))).into(),
        ];
        if let Some((label, on_press)) = b.action {
            parts.push(
                button_variant_in(&b.fonts, t, label, ButtonVariant::Secondary)
                    .on_press(move || on_press.call())
                    .into(),
            );
        }
        if let Some(on_dismiss) = b.on_dismiss {
            parts.push(
                icon_button_in(&active_images(), t, IconName::Close, "Dismiss")
                    .sm()
                    .on_press(move || on_dismiss.call())
                    .into(),
            );
        }
        let mut view = Builder::new(BannerBox {
            tone: b.tone,
            title: b.title,
            message: b.message,
        })
        .child(
            div()
                .p(SpaceToken::S3)
                .bg_raw(ink.with_alpha(ink.a * SOFT_TINT * 0.7))
                .rounded_raw(t.corners_of(RadiusToken::Lg))
                .border(t.space_of(SpaceToken::Px), ink.with_alpha(ink.a * 0.35))
                .child(
                    row(parts)
                        .spacing(t.space_of(SpaceToken::S3))
                        .cross(CrossAlign::Center),
                ),
        );
        if let Some(key) = b.key {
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
    fn it_takes_the_width_and_grows_with_its_text() {
        let fonts = Fonts::bundled_only();
        for preset in Preset::ALL {
            let theme = Theme::new(preset, Appearance::Light);
            let view = || {
                banner_in(&fonts, &theme, "The list could not be refreshed")
                    .message("You are looking at the customers of this morning, not of now.")
                    .action("Try again", || {})
                    .on_dismiss(|| {})
            };
            let size = |width: f32| {
                let tree = laid_out(view(), width);
                let access = tree.access_tree(None);
                let banner = access
                    .find_label("The list could not be refreshed")
                    .unwrap();
                for name in ["Try again", "Dismiss"] {
                    let button = access.find_label(name).unwrap().bounds;
                    assert!(banner.bounds.contains(button.center()), "{name}");
                    assert!(button.max_x() <= width && button.size.height >= 44.0);
                }
                banner.bounds.size
            };
            let (wide, narrow) = (size(800.0), size(320.0));
            assert_eq!((wide.width, narrow.width), (800.0, 320.0));
            assert!(narrow.height > wide.height + 20.0, "{narrow:?} {wide:?}");
        }
    }
}
