//! `stat()` — one figure in a tile: what it is, how much, and where it is going.
//!
//! ```
//! # let fonts = silka_widgets::Fonts::bundled_only();
//! # let theme = silka_theme::Theme::cupertino(silka_theme::Appearance::Light);
//! # silka_widgets::with_ambient(&fonts, theme, || {
//! use silka_core::view::{expanded, row};
//! use silka_widgets::{stat, BadgeTone, Trend};
//!
//! let view = row([
//!     expanded(stat("Revenue", "$12,400").change(Trend::Up, "8%")),
//!     // Up is not always good.
//!     expanded(
//!         stat("Open complaints", "17")
//!             .change(Trend::Up, "3")
//!             .tone(BadgeTone::Danger)
//!             .caption("since Monday"),
//!     ),
//! ]);
//! # let _ = view;
//! # });
//! ```
//!
//! The figure arrives as text, because how a number is written belongs to the
//! application; [`silka_core::locale`] has the formats. For a value between two
//! limits a gauge says more, and for a history a line chart.

use silka_core::access::AccessRole;
use silka_core::signals::Key;
use silka_core::tree::CrossAlign;
use silka_core::view::{item, row, View};
use silka_theme::{ColorToken, FontToken, SpaceToken, Theme};

use crate::badge::BadgeTone;
use crate::card::{card_padded_in, CardVariant};
use crate::fonts::Fonts;
use crate::icon::{icon_in, IconName};
use crate::images::active_images;
use crate::text::{text_in, Text};

/// Which way a figure moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trend {
    /// It grew.
    Up,
    /// It shrank.
    Down,
    /// It stayed as it was.
    Flat,
}

impl Trend {
    fn icon(self) -> IconName {
        match self {
            Trend::Up => IconName::ChevronUp,
            Trend::Down => IconName::ChevronDown,
            Trend::Flat => IconName::Minus,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Trend::Up => "up",
            Trend::Down => "down",
            Trend::Flat => "unchanged",
        }
    }

    fn tone(self) -> BadgeTone {
        match self {
            Trend::Up => BadgeTone::Success,
            Trend::Down => BadgeTone::Danger,
            Trend::Flat => BadgeTone::Neutral,
        }
    }
}

/// A figure in a tile. See the [module docs](self).
///
/// Use [`stat_in`] outside a build pass.
pub fn stat(label: impl Into<String>, value: impl Into<String>) -> Stat {
    stat_in(&crate::active_fonts(), &crate::active_theme(), label, value)
}

/// [`stat`] with an explicit engine and theme.
pub fn stat_in(
    fonts: &Fonts,
    theme: &Theme,
    label: impl Into<String>,
    value: impl Into<String>,
) -> Stat {
    Stat {
        fonts: fonts.clone(),
        theme: *theme,
        key: None,
        label: label.into(),
        value: value.into(),
        change: None,
        tone: None,
        caption: None,
        icon: None,
        variant: CardVariant::Outlined,
    }
}

/// Builder for a figure. See [`stat`].
#[derive(Debug, Clone)]
pub struct Stat {
    fonts: Fonts,
    theme: Theme,
    key: Option<Key>,
    label: String,
    value: String,
    change: Option<(Trend, String)>,
    tone: Option<BadgeTone>,
    caption: Option<String>,
    icon: Option<IconName>,
    variant: CardVariant,
}

impl Stat {
    /// Identity among siblings.
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Which way it moved, and by how much. Up is shown as good and down as
    /// bad; [`Stat::tone`] says otherwise.
    pub fn change(mut self, trend: Trend, by: impl Into<String>) -> Self {
        self.change = Some((trend, by.into()));
        self
    }

    /// Whether the change is good news.
    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = Some(tone);
        self
    }

    /// A few words under the figure, such as what it is compared with.
    pub fn caption(mut self, caption: impl Into<String>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    /// A symbol beside the label.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// The tile it stands on; outlined when not given.
    /// [`CardVariant::Ghost`] leaves only the spacing.
    pub fn variant(mut self, variant: CardVariant) -> Self {
        self.variant = variant;
        self
    }

    /// The whole tile in one sentence, for a screen reader.
    fn spoken(&self) -> String {
        let mut out = format!("{}: {}", self.label, self.value);
        if let Some((trend, by)) = &self.change {
            out.push_str(&format!(", {} {by}", trend.word()));
        }
        if let Some(caption) = &self.caption {
            out.push_str(&format!(", {caption}"));
        }
        out
    }
}

impl From<Stat> for View {
    fn from(s: Stat) -> View {
        let t = &s.theme;
        let spoken = s.spoken();
        // The tile speaks for its texts, so none of them does.
        let line = |content: &str, font: FontToken, color: ColorToken| {
            text_in(&s.fonts, content)
                .font(font)
                .text_color(color)
                .role(AccessRole::Container)
        };
        let mut head: Vec<View> = Vec::new();
        if let Some(name) = s.icon {
            head.push(
                icon_in(&active_images(), t, name)
                    .size(SpaceToken::S4)
                    .color(ColorToken::SecondaryLabel)
                    .into(),
            );
        }
        // Texts wrap in a narrow tile, and take no more than they need in a tile
        // that is as wide as its content.
        let wraps = |text: Text| View::from(item(text).shrink(1.0));
        head.push(wraps(line(
            &s.label,
            FontToken::Subheadline,
            ColorToken::SecondaryLabel,
        )));
        let mut foot: Vec<View> = Vec::new();
        if let Some((trend, by)) = &s.change {
            let ink = s.tone.unwrap_or(trend.tone()).ink(t);
            foot.push(
                icon_in(&active_images(), t, trend.icon())
                    .size(SpaceToken::S4)
                    .color_raw(ink)
                    .into(),
            );
            foot.push(
                line(by, FontToken::Subheadline, ColorToken::Label)
                    .font_medium()
                    .text_color_raw(ink)
                    .into(),
            );
        }
        if let Some(caption) = &s.caption {
            foot.push(wraps(line(
                caption,
                FontToken::Subheadline,
                ColorToken::SecondaryLabel,
            )));
        }
        let small = |parts: Vec<View>| {
            row(parts)
                .spacing(t.space_of(SpaceToken::S1))
                .cross(CrossAlign::Center)
        };
        let mut rows: Vec<View> = vec![
            small(head).into(),
            line(&s.value, FontToken::Title1, ColorToken::Label)
                .font_semibold()
                .into(),
        ];
        if !foot.is_empty() {
            rows.push(small(foot).into());
        }
        let mut tile = card_padded_in(&s.fonts, t, rows)
            .variant(s.variant)
            .padding(SpaceToken::S4)
            .gap(SpaceToken::S1)
            .label(spoken);
        if let Some(key) = s.key {
            tile = tile.key(key);
        }
        tile.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::tree::{BoxConstraints, NodeId, RenderTree};
    use silka_core::view::{column, reconcile};
    use silka_paint::Size;
    use silka_theme::Preset;

    fn tile(theme: &Theme) -> Stat {
        stat_in(
            &Fonts::bundled_only(),
            theme,
            "Revenue of all shops",
            "$12,400",
        )
        .change(Trend::Up, "8%")
        .caption("against last month")
    }

    fn texts(tree: &RenderTree, id: NodeId, out: &mut Vec<silka_paint::Rect>) {
        if tree.node_ref::<crate::text::TextBox>(id).is_some() {
            out.push(tree.bounds(id));
        }
        for c in tree.children(id) {
            texts(tree, *c, out);
        }
    }

    #[test]
    fn a_narrow_tile_wraps_its_texts_instead_of_losing_them() {
        for preset in Preset::ALL {
            let theme = Theme::new(preset, silka_theme::Appearance::Light);
            let mut heights = Vec::new();
            for width in [140.0, 600.0] {
                let mut tree = RenderTree::new();
                reconcile(&mut tree, column([View::from(tile(&theme))]));
                tree.layout(BoxConstraints::tight(Size::new(width, 400.0)));
                let mut found = Vec::new();
                texts(&tree, tree.root(), &mut found);
                assert_eq!(found.len(), 4);
                for r in &found {
                    assert!(r.size.width > 0.0 && r.max_x() <= width, "{r:?}");
                }
                let column = tree.children(tree.root())[0];
                heights.push(tree.size(tree.children(column)[0]).height);
            }
            assert!(heights[0] > heights[1], "{heights:?}");
        }
    }

    #[test]
    fn it_is_read_as_one_sentence() {
        let theme = Theme::default();
        assert_eq!(
            tile(&theme).spoken(),
            "Revenue of all shops: $12,400, up 8%, against last month"
        );
    }
}
