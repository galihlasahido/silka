//! `text()` — the first Tier 0 component (`KOMPONEN.md`): text that
//! **actually shows up** in the render tree.
//!
//! ```
//! # use silka_widgets::{text_in, Fonts};
//! # use silka_theme::{Appearance, Theme};
//! # let fonts = Fonts::bundled_only();
//! # let t = Theme::cupertino(Appearance::Dark);
//! text_in(&fonts, "Value: 3")
//!     .size(t.typography.body_size * 2.0)
//!     .color(t.color.label);
//! ```
//!
//! Three things make it part of the engine rather than something bolted on
//! beside it:
//!
//! 1. **Its size comes from `measure`, not from a guess.** This node is the
//!    "measure function leaf" of §3.4: the width limit handed down by the box
//!    constraints (or by a flex/grid container) is used as-is to wrap lines,
//!    and the resulting size travels back up to the parent.
//! 2. **It draws in local coordinates.** Glyphs are rasterized from `(0, 0)`,
//!    the node's top-left corner; [`silka_core::tree::PaintCtx`] lifts them
//!    into absolute coordinates — so moving the text touches not a single line
//!    of drawing code (§3.2).
//! 3. **A screen reader can read it.** The text content is the a11y node's
//!    `name`, with `bounds` coming from the layout result (§3.8).
//!
//! What is **not** here: the name `cosmic-text`, the name `wgpu`, and hard-coded
//! color numbers — everything is a token (§2.6, §3.2, §3.3).

use silka_core::access::{AccessNode, AccessRole};
use silka_core::scheduler::Dirty;
use silka_core::signals::Key;
use silka_core::tree::{BoxConstraints, LayoutCtx, PaintCtx, RenderNode};
use silka_core::view::{active_theme, Builder, TextStyled, View, ViewNode};
use silka_paint::{Color, GlyphRun, Point, Size};
use silka_text::{FontWeight, TextConstraints, TextStyle, TextWrap};
use silka_theme::{ColorToken, FontToken, Token};

use crate::fonts::Fonts;

use std::ops::Range;

// ---------------------------------------------------------------------------
// Render node
// ---------------------------------------------------------------------------

/// The text leaf: it keeps both the source **and** the shaping result.
///
/// The source is kept because that is what diffing compares; the shaping
/// result is kept because shaping is the most expensive work in the whole
///
/// ```
/// use silka_core::tree::{BoxConstraints, RenderTree};
/// use silka_core::view::reconcile;
/// use silka_paint::Size;
/// use silka_widgets::{text_in, Fonts, TextBox};
///
/// let fonts = Fonts::bundled_only();
///
/// let mut tree = RenderTree::new();
/// reconcile(&mut tree, text_in(&fonts, "the quick brown fox").size(15.0));
///
/// // Wrapping follows the width handed down by the constraints — the leaf
/// // never decides its own width.
/// tree.layout(BoxConstraints::tight(Size::new(60.0, 200.0)));
/// let id = tree.children(tree.root())[0];
/// let narrow = tree
///     .node_ref::<TextBox>(id)
///     .expect("a text node")
///     .measured_size();
///
/// tree.layout(BoxConstraints::loose(Size::new(600.0, 200.0)));
/// let wide = tree.node_ref::<TextBox>(id).unwrap().measured_size();
/// assert!(narrow.height > wide.height);
///
/// // The node keeps both the source and the shaping result, so a repaint
/// // never reshapes — the most expensive work in the framework happens once.
/// let node = tree.node_ref::<TextBox>(id).unwrap();
/// assert_eq!(node.text(), "the quick brown fox");
/// assert!(node.glyph_count() > 0);
/// ```
/// framework and must not be redone every frame (§3.3).
pub struct TextBox {
    text: String,
    style: TextStyle,
    color: Color,
    /// Which **characters** (indices, not bytes) are drawn in `mark_color`.
    /// Purely visual: the size, the shaping and the accessible name ignore it.
    marks: Vec<usize>,
    mark_color: Color,
    max_width: Option<f32>,
    role: AccessRole,
    fonts: Fonts,

    // -- derived (always a product of the fields above) --
    /// One run per marked region color, in draw order: one when there are no
    /// marks, several when the text is highlighted in parts.
    runs: Vec<GlyphRun>,
    size: Size,
    /// Width limit used for the last shaping pass (`INFINITY` = unbounded).
    shaped_width: f32,
    /// Scale factor at the last rasterization — atlas glyphs are tied to it.
    shaped_scale: f32,
    /// The smallest width limit the last shaping is still exactly right for.
    /// `Some(0.0)` means "any width at all" (wrapping is off); `None` means
    /// "only the width it was shaped at" — centred, right-to-left, or genuinely
    /// wrapped text.
    minimum_width: Option<f32>,
    /// What is drawn instead of `runs` where the line does not fit: the limit
    /// it was cut for, and the glyphs with an ellipsis at the end.
    cut: Option<(f32, Vec<GlyphRun>)>,
    /// What a cut line ends with; `None` for text that may wrap.
    ellipsis: Option<Ellipsis>,
}

/// The "…" at the left edge, ready to be moved to its place.
struct Ellipsis {
    run: GlyphRun,
    width: f32,
    /// The line reads from right to left.
    rtl: bool,
}

impl TextBox {
    fn new(props: &TextProps) -> Self {
        let mut node = Self {
            text: props.text.clone(),
            style: props.style.clone(),
            color: props.color,
            marks: props.marks.clone(),
            mark_color: props.mark_color,
            max_width: props.max_width,
            role: props.role,
            fonts: props.fonts.clone(),
            runs: Vec::new(),
            size: Size::ZERO,
            shaped_width: f32::NAN,
            shaped_scale: f32::NAN,
            minimum_width: None,
            cut: None,
            ellipsis: None,
        };
        node.shape(node.start_limit(), 1.0);
        node
    }

    /// The width limit before the first layout: only what the view asked for.
    fn start_limit(&self) -> f32 {
        self.max_width.unwrap_or(f32::INFINITY)
    }

    /// The marks as merged **byte** ranges — the unit the text engine shapes
    /// in — with metadata 1 (`rasterize_runs` colors metadata 1 with the
    /// second entry of its color table, i.e. [`TextBox::mark_color`]).
    ///
    /// Character indices are the styling unit the callers hand in (a fuzzy
    /// matcher reports match positions per character), so this is where the
    /// conversion happens: a multi-byte character still costs one index.
    /// Adjacent marks merge into one range, out-of-range indices are dropped,
    /// and the result is byte-ordered as the engine requires.
    fn mark_range(&self) -> Vec<(Range<usize>, u32)> {
        if self.marks.is_empty() {
            return Vec::new();
        }
        let mut index: Vec<usize> = self.marks.clone();
        index.sort_unstable();
        index.dedup();

        let mut leaving: Vec<(Range<usize>, u32)> = Vec::new();
        let mut following = index.iter().copied().peekable();
        let mut position = 0usize;
        for (byte, c) in self.text.char_indices() {
            if following.peek() != Some(&position) {
                position += 1;
                continue;
            }
            following.next();
            position += 1;
            let end = byte + c.len_utf8();
            match leaving.last_mut() {
                // Adjacent marked characters are one range: fewer spans to
                // shape, and one run instead of several identical ones.
                Some((span, _)) if span.end == byte => span.end = end,
                _ => leaving.push((byte..end, 1)),
            }
        }
        leaving
    }

    /// Shape and rasterize against a given width limit.
    ///
    /// Rasterization uses origin `(0, 0)`: each glyph's destination rect is
    /// relative to the node's top-left corner, like every other draw command.
    fn shape(&mut self, width_limit: f32, zoom: f32) {
        let scale = self.fonts.scale_factor() * zoom;
        let text = &self.text;
        let style = &self.style;
        let color = self.color;
        let mark_color = self.mark_color;
        let mark = self.mark_range();
        let one_line = self.is_one_line();
        let (runs, size, minimum_width, ellipsis) = self.fonts.with(|engine| {
            // `TextConstraints::width(INFINITY)` = unbounded, so a single path
            // serves both a one-line label and a column of paragraph text.
            // Marks change colors only, never the shape, so the two paths
            // measure identically.
            let layout = if mark.is_empty() {
                engine.layout(text, style, TextConstraints::width(width_limit))
            } else {
                engine.layout_marked(text, style, TextConstraints::width(width_limit), &mark)
            };
            let size = layout.measure().content_size;
            let minimum = layout.minimum_valid_width();
            let end = one_line.then(|| engine.ellipsis(style));
            let rtl = one_line && layout.lines().first().is_some_and(|l| l.rtl);
            engine.zoomed(zoom, |engine| {
                // The color table: metadata 0 = the text color, metadata 1 =
                // the mark color (see `mark_range`).
                let runs = if mark.is_empty() {
                    vec![engine.rasterize(&layout, Point::ZERO, color)]
                } else {
                    engine.rasterize_runs(&layout, Point::ZERO, &[color, mark_color])
                };
                let end = end.map(|end| Ellipsis {
                    run: engine.rasterize(&end, Point::ZERO, color),
                    width: end.measure().content_size.width,
                    rtl,
                });
                (runs, size, minimum, end)
            })
        });
        self.runs = runs;
        self.size = size;
        self.minimum_width = minimum_width;
        self.ellipsis = ellipsis;
        self.shaped_width = width_limit;
        self.shaped_scale = scale;
        self.cut = None;
    }

    /// True for the only shape that is cut short: one line that never wraps.
    fn is_one_line(&self) -> bool {
        self.style.wrap == TextWrap::None && self.style.max_lines == Some(1)
    }

    /// End the line with an ellipsis where it is wider than `limit`.
    ///
    /// Only the picture changes, by leaving out glyphs: nothing is shaped, so
    /// resizing a window stays as cheap as it was. The size stays that of the
    /// whole text, so a row shares out its room as before, and a screen reader
    /// reads all of it.
    fn fit(&mut self, limit: f32) {
        // Layout rounds to whole points; that alone must not cut anything.
        if self.size.width <= limit + 1.0 {
            self.cut = None;
            return;
        }
        let Some(end) = &self.ellipsis else { return };
        if self.cut.as_ref().is_some_and(|(at, _)| *at == limit) {
            return;
        }
        let room = limit - end.width;
        let glyphs = || self.runs.iter().flat_map(|r| &r.glyphs);
        let right = glyphs().map(|g| g.bounds.max_x()).fold(0.0, f32::max);
        // The beginning of a line is its right end in a script that is read
        // from there, and it is what has to stay in sight.
        let (shift, from, to) = if end.rtl {
            (limit - right, right - room, f32::INFINITY)
        } else {
            (0.0, f32::NEG_INFINITY, room)
        };
        let mut runs = Vec::with_capacity(self.runs.len() + 1);
        let mut edge = if end.rtl { limit } else { 0.0_f32 };
        for run in &self.runs {
            let mut kept = run.clone();
            kept.glyphs
                .retain(|g| g.bounds.min_x() >= from && g.bounds.max_x() <= to);
            for g in &mut kept.glyphs {
                g.bounds.origin.x += shift;
                edge = if end.rtl {
                    edge.min(g.bounds.min_x())
                } else {
                    edge.max(g.bounds.max_x())
                };
            }
            runs.push(kept);
        }
        if room >= 0.0 {
            let mut dots = end.run.clone();
            let x = if end.rtl { edge - end.width } else { edge };
            for g in &mut dots.glyphs {
                g.bounds.origin.x += x;
            }
            match runs.last_mut() {
                Some(last) if last.color == dots.color => last.glyphs.extend(dots.glyphs),
                _ => runs.push(dots),
            }
        }
        self.cut = Some((limit, runs));
    }

    /// What is on screen.
    fn drawn(&self) -> &[GlyphRun] {
        self.cut.as_ref().map_or(&self.runs, |(_, runs)| runs)
    }

    /// True when the end of the text is replaced by an ellipsis.
    pub fn is_shortened(&self) -> bool {
        self.cut.is_some()
    }

    /// Make sure the shaping result is still valid for this width limit and DPI.
    ///
    /// There are two legitimate reasons to reshape, and only two: the lines
    /// would break differently at this width, and the scale factor changed
    /// (atlas glyph bitmaps are tied to the display resolution, §3.3).
    ///
    /// "The width changed" is **not** one of them. A file name, a button title
    /// or a column header does not wrap, so the shaping it already has is
    /// exactly what a new pass would produce — and a window resize hands down a
    /// different width on every single frame. Asking the text layer for the
    /// narrowest width its result still holds for
    /// ([`silka_text::TextLayout::minimum_valid_width`]) turns the whole gesture
    /// into one shaping instead of one per frame per label.
    fn ensure_shape(&mut self, width_limit: f32, zoom: f32) {
        let scale = self.fonts.scale_factor() * zoom;
        if self.shaped_scale == scale && self.still_valid(width_limit) {
            // Remembering the new limit keeps the next comparison a cheap
            // equality rather than a repeat of this one.
            self.shaped_width = width_limit;
            return;
        }
        self.shape(width_limit, zoom);
    }

    /// True when the shaping in hand is exactly what shaping at `width_limit`
    /// would produce.
    fn still_valid(&self, width_limit: f32) -> bool {
        if self.shaped_width == width_limit
            || (self.shaped_width.is_infinite() && width_limit.is_infinite())
        {
            return true;
        }
        self.minimum_width
            .is_some_and(|minimum| width_limit >= minimum)
    }

    /// The text currently being displayed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The natural size from the last measure, in logical points.
    pub fn measured_size(&self) -> Size {
        self.size
    }

    /// How many glyphs will be drawn.
    pub fn glyph_count(&self) -> usize {
        self.drawn().iter().map(|r| r.len()).sum()
    }

    /// The glyph runs currently in hand, one per color in draw order.
    ///
    /// A text without marks is one run; marked text is several. Exposed for
    /// tests and for widgets that need to inspect (not redraw) what they drew.
    pub fn glyph_runs(&self) -> &[GlyphRun] {
        self.drawn()
    }
}

impl std::fmt::Debug for TextBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextBox")
            .field("text", &self.text)
            .field("size", &self.size)
            .field("glyphs", &self.runs.iter().map(|r| r.len()).sum::<usize>())
            .finish()
    }
}

impl RenderNode for TextBox {
    fn type_name(&self) -> &'static str {
        "Text"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        // Width limit = the tighter of what the view asked for and the space
        // actually available. This is "constraints down, sizes up" for text
        // (§3.4).
        let limit = match self.max_width {
            Some(w) => w.min(constraints.max_width),
            None => constraints.max_width,
        };
        self.ensure_shape(limit, ctx.scale());
        self.fit(limit);
        constraints.constrain(self.size)
    }

    fn paint(&self, ctx: &mut PaintCtx<'_>) {
        for run in self.drawn() {
            if run.is_empty() {
                continue;
            }
            ctx.glyph_run(run.clone());
        }
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = self.role;
        // Text deliberately declared structural (e.g. the label inside a
        // button, whose name the button already announces) has no name of its
        // own — otherwise a screen reader would read it twice.
        if !self.text.is_empty() && self.role != AccessRole::Container {
            node.label = Some(self.text.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// Props for the text leaf.
///
/// ```
/// use silka_core::tree::{BoxConstraints, RenderTree};
/// use silka_core::view::reconcile;
/// use silka_paint::Size;
/// use silka_widgets::{text_in, Fonts};
///
/// let fonts = Fonts::bundled_only();
/// let build = |s: &str| text_in(&fonts, s.to_string()).size(15.0);
///
/// let mut tree = RenderTree::new();
/// reconcile(&mut tree, build("Count 0"));
/// tree.layout(BoxConstraints::loose(Size::new(320.0, 200.0)));
///
/// // Identical text is compared, found equal, and nothing is reshaped.
/// assert!(reconcile(&mut tree, build("Count 0")).is_noop());
///
/// // Different text updates the same node — which is what lets the shaping
/// // cache stay warm across a counter ticking upward.
/// let changed = reconcile(&mut tree, build("Count 1"));
/// assert_eq!(changed.replaced, 0);
/// assert!(changed.updated > 0);
/// ```
/// Props for the text leaf.
#[derive(Debug, Clone, PartialEq)]
pub struct TextProps {
    text: String,
    style: TextStyle,
    color: Color,
    /// Character indices to draw in `mark_color` — purely visual.
    marks: Vec<usize>,
    mark_color: Color,
    max_width: Option<f32>,
    role: AccessRole,
    fonts: Fonts,
}

impl ViewNode for TextProps {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(TextBox::new(self))
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<TextBox>()
            .expect("same view type means same render node type");

        let mut dirty = Dirty::NONE;
        if n.role != self.role {
            n.role = self.role;
            dirty |= Dirty::PAINT;
        }
        let content_changed = n.text != self.text
            || n.style != self.style
            || n.color != self.color
            || n.marks != self.marks
            || n.mark_color != self.mark_color
            || n.max_width != self.max_width
            || n.fonts != self.fonts;
        if !content_changed {
            return dirty;
        }
        n.text.clone_from(&self.text);
        n.style.clone_from(&self.style);
        n.color = self.color;
        n.marks.clone_from(&self.marks);
        n.mark_color = self.mark_color;
        n.max_width = self.max_width;
        n.fonts = self.fonts.clone();
        // Reshaping is deferred to layout: that is where the effective column
        // width is known, so changed text is not shaped twice. Both fields have
        // to be cleared — the second is what says "any width still fits", and
        // it belongs to the *old* text.
        n.shaped_width = f32::NAN;
        n.minimum_width = None;
        Dirty::LAYOUT | Dirty::PAINT
    }
}

/// A Dart-style text builder (§2.5).
///
/// Created through [`text`]; becomes a [`View`] as soon as it is placed into
///
/// ```
/// use silka_core::signals::Key;
/// use silka_core::view::column;
/// use silka_theme::FontToken;
/// use silka_widgets::{text_in, Fonts};
///
/// let fonts = Fonts::bundled_only();
///
/// // A builder becomes a view the moment it is placed in a container, so it
/// // is never converted by hand.
/// let page = column([
///     text_in(&fonts, "Title").font(FontToken::Title3),
///     text_in(&fonts, "Body").text_sm().max_lines(3),
/// ]);
/// # let _ = page;
///
/// // A key gives a line a stable identity across a reorder.
/// let keyed = text_in(&fonts, "Row").key(Key::from("row-1"));
/// # let _ = keyed;
/// ```
/// any container.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    props: TextProps,
    key: Option<Key>,
}

/// Single-style text — the `text` component (`KOMPONEN.md` Tier 0).
///
/// The Dart-style shape of §2.5: the content, then a method chain. The text
/// engine comes from [`crate::active_fonts`] and the tokens from the ambient
/// theme, so neither appears at the call site.
///
/// ```
/// use silka_theme::FontToken;
/// use silka_widgets::{text, Fonts};
///
/// // One line, no ceremony — this is the shape §2.5 promised.
/// let title = text("Inbox").font(FontToken::Title2);
///
/// // Tailwind-style utilities are the same vocabulary under shorter names.
/// let caption = text("3 unread").text_xs().font_medium();
/// # let _ = (title, caption, Fonts::bundled_only());
/// ```
///
/// Use [`text_in`] when the view is built outside a build pass and the engine
/// has to be spelled out.
pub fn text(text: impl Into<String>) -> Text {
    text_in(&crate::active_fonts(), text)
}

/// [`text`] with the text engine passed explicitly.
///
/// ```
/// use silka_theme::{Appearance, FontToken, Theme};
/// use silka_text::FontWeight;
/// use silka_widgets::{text_in, Fonts};
///
/// let fonts = Fonts::bundled_only();
/// let theme = Theme::cupertino(Appearance::Dark);
///
/// // A label: size and weight come from a *token*, so the same line is right
/// // under both presets.
/// let title = text_in(&fonts, "Inbox")
///     .font(FontToken::Title2)
///     .color(theme.color.label);
///
/// // Tailwind-style utilities are the same vocabulary under shorter names.
/// let caption = text_in(&fonts, "3 unread")
///     .text_xs()
///     .font_medium()
///     .color(theme.color.secondary_label);
///
/// // A single line that must not wrap — the shape a button label or a table
/// // cell needs.
/// let cell = text_in(&fonts, "a very long value that will not fit")
///     .single_line()
///     .max_width(120.0);
/// # let _ = (title, caption, cell, FontWeight::MEDIUM);
/// ```
pub fn text_in(fonts: &Fonts, text: impl Into<String>) -> Text {
    Text {
        props: TextProps {
            text: text.into(),
            style: TextStyle::new(),
            color: Color::WHITE,
            marks: Vec::new(),
            mark_color: Color::WHITE,
            max_width: None,
            role: AccessRole::Label,
            fonts: fonts.clone(),
        },
        key: None,
    }
}

impl Text {
    fn map(mut self, f: impl FnOnce(&mut TextProps)) -> Self {
        f(&mut self.props);
        self
    }

    /// Identity key among its siblings (§2.5).
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Font size in logical points — **always** derived from the
    /// `typography` tokens (§2.6).
    pub fn size(self, size: f32) -> Self {
        self.map(move |p| p.style.size = size.max(0.5))
    }

    /// Font weight (one variable font, not four files — §3.6).
    pub fn weight(self, weight: FontWeight) -> Self {
        self.map(move |p| p.style.weight = weight)
    }

    /// Text color — the `label`/`secondary_label`/`on_accent` tokens.
    pub fn color(self, color: Color) -> Self {
        self.map(move |p| p.color = color)
    }

    /// Line height as a multiple of the font size.
    pub fn line_height(self, factor: f32) -> Self {
        self.map(move |p| p.style.line_height = factor)
    }

    /// Tracking (letter-spacing) in em — negative for big SF-style headlines.
    pub fn tracking(self, em: f32) -> Self {
        self.map(move |p| p.style.tracking = em)
    }

    /// Force a single line (no wrapping) — the shape labels and buttons use.
    /// Where there is no room for all of it, it ends with an ellipsis.
    pub fn single_line(self) -> Self {
        self.map(move |p| {
            p.style.wrap = TextWrap::None;
            p.style.max_lines = Some(1);
        })
    }

    /// Cap on the number of lines; the rest is clipped and marked as overflow.
    pub fn max_lines(self, lines: usize) -> Self {
        self.map(move |p| p.style.max_lines = Some(lines.max(1)))
    }

    /// Column width limit, in logical points. Without it, the width comes
    /// from the parent's constraints.
    pub fn max_width(self, width: f32) -> Self {
        self.map(move |p| p.max_width = Some(width.max(0.0)))
    }

    /// A complete style at once (e.g. one already assembled from tokens).
    pub fn style(self, style: TextStyle) -> Self {
        self.map(move |p| p.style = style)
    }

    /// A typography token that has **already been resolved** against a theme.
    ///
    /// The same four properties [`Text::font`] applies — size, line height,
    /// weight and tracking — except that the theme is the caller's rather than
    /// the ambient one. That is the difference every `*_in` constructor needs:
    /// a view built outside a build pass has no ambient theme to resolve
    /// against, and picking the four apart by hand at each call site is how a
    /// type scale drifts.
    ///
    /// ```
    /// use silka_theme::{Appearance, Theme};
    /// use silka_widgets::{text_in, Fonts};
    ///
    /// let fonts = Fonts::bundled_only();
    /// let theme = Theme::cupertino(Appearance::Dark);
    /// let caption = text_in(&fonts, "3 unread").type_style(theme.typography.footnote);
    /// # let _ = caption;
    /// ```
    pub fn type_style(self, style: silka_theme::TypeStyle) -> Self {
        self.map(move |p| {
            p.style.size = style.size.max(0.5);
            p.style.line_height = style.line_height;
            p.style.weight = FontWeight(style.weight);
            p.style.tracking = style.tracking;
        })
    }

    /// The a11y role — [`AccessRole::Label`] by default.
    pub fn role(self, role: AccessRole) -> Self {
        self.map(move |p| p.role = role)
    }

    /// Draw the characters at these **indices** in `mark_color`.
    ///
    /// Indices count characters, not bytes — the unit a fuzzy matcher reports
    /// its match positions in. Marks are purely visual: the measured size, the
    /// line breaking and the accessible name are exactly those of the
    /// unmarked text. Calling this again replaces the previous marks; pass an
    /// empty iterator to clear them.
    ///
    /// ```
    /// use silka_paint::Color;
    /// use silka_widgets::{text, Fonts};
    ///
    /// // The matched "ob" inside "Profile" lights up in the accent color.
    /// let _ = text("Profile")
    ///     .mark([2, 3], Color::hex(0x0A84FF));
    /// # let _ = Fonts::bundled_only();
    /// ```
    pub fn mark(self, chars: impl IntoIterator<Item = usize>, color: Color) -> Self {
        self.map(move |p| {
            p.marks = chars.into_iter().collect();
            p.mark_color = color;
        })
    }

    /// Recolor the existing marks without touching which characters are
    /// marked — the escape hatch for a color that comes from a theme token
    /// resolved after `.mark(...)`.
    pub fn mark_color(self, color: Color) -> Self {
        self.map(move |p| p.mark_color = color)
    }

    /// Which characters are marked, as a sorted list of indices.
    pub fn marks(&self) -> &[usize] {
        &self.props.marks
    }
}

// ---------------------------------------------------------------------------
// The typography vocabulary (§2.6)
// ---------------------------------------------------------------------------

/// The token half of the builder — the **normal** way to style text.
///
/// [`Text::size`]/[`Text::weight`]/[`Text::color`] above take resolved values
/// and stay as the layer underneath; what an application writes is a **role**:
///
/// ```
/// # use silka_widgets::{text_in, Fonts};
/// # use silka_theme::{Appearance, ColorToken, FontToken, Theme};
/// # use silka_core::view::with_theme;
/// # let fonts = Fonts::bundled_only();
/// with_theme(Theme::cupertino(Appearance::Dark), || {
///     text_in(&fonts, "Value: 3")
///         .font(FontToken::Title2)
///         .text_color(ColorToken::Label);
/// });
/// ```
///
/// Four properties travel together in one call — size, line height, weight and
/// tracking — because that is what a typographic role *is*; picking them apart
/// is how a type scale drifts. Resolution happens against the ambient theme
/// ([`silka_core::view::with_theme`]), which the frame installs, so the call
/// site never names a theme (§2.5).
impl Text {
    /// The full text style of one typography token: size, line height, weight
    /// and tracking at once.
    pub fn font(self, token: FontToken) -> Self {
        let style = token.resolve(&active_theme());
        self.map(move |p| {
            p.style.size = style.size;
            p.style.line_height = style.line_height;
            p.style.weight = FontWeight(style.weight);
            p.style.tracking = style.tracking;
        })
    }

    /// The smallest text — [`FontToken::Caption2`].
    pub fn text_xs(self) -> Self {
        self.font(FontToken::Caption2)
    }

    /// Small supporting text — [`FontToken::Footnote`].
    pub fn text_sm(self) -> Self {
        self.font(FontToken::Footnote)
    }

    /// The UI default — [`FontToken::Body`].
    pub fn text_base(self) -> Self {
        self.font(FontToken::Body)
    }

    /// A small title — [`FontToken::Title3`].
    pub fn text_lg(self) -> Self {
        self.font(FontToken::Title3)
    }

    /// A medium title — [`FontToken::Title2`].
    pub fn text_xl(self) -> Self {
        self.font(FontToken::Title2)
    }

    /// A large title — [`FontToken::Title1`].
    pub fn text_2xl(self) -> Self {
        self.font(FontToken::Title1)
    }

    /// A page title — [`FontToken::LargeTitle`].
    pub fn text_3xl(self) -> Self {
        self.font(FontToken::LargeTitle)
    }

    /// Weight 400 — body text.
    pub fn font_regular(self) -> Self {
        self.weight(FontWeight::REGULAR)
    }

    /// Weight 500 — control labels.
    pub fn font_medium(self) -> Self {
        self.weight(FontWeight::MEDIUM)
    }

    /// Weight 600 — HIG-style titles.
    pub fn font_semibold(self) -> Self {
        self.weight(FontWeight::SEMIBOLD)
    }

    /// Weight 700 — large titles.
    pub fn font_bold(self) -> Self {
        self.weight(FontWeight::BOLD)
    }

    /// The glyph color, named by its role (`Label`, `SecondaryLabel`,
    /// `OnAccent`, …).
    pub fn text_color(self, token: ColorToken) -> Self {
        let color = token.resolve(&active_theme());
        self.map(move |p| p.color = color)
    }

    /// **Escape hatch**: a glyph color that is not a token — syntax
    /// highlighting, a user-picked label color. Spelled `_raw` so it shows up
    /// in review (§2.6).
    pub fn text_color_raw(self, color: Color) -> Self {
        self.color(color)
    }
}

/// The trait behind the vocabulary, implemented so that a `Builder<TextProps>`
/// — the form these props take once they are inside a view tree — speaks it
/// too.
impl TextStyled for TextProps {
    fn text_style_mut(&mut self) -> &mut TextStyle {
        &mut self.style
    }

    fn text_color_mut(&mut self) -> &mut Color {
        &mut self.color
    }
}

impl From<Text> for View {
    fn from(t: Text) -> View {
        let mut b = Builder::new(t.props);
        if let Some(key) = t.key {
            b = b.key(key);
        }
        b.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::tree::RenderTree;
    use silka_core::view::reconcile;
    use silka_paint::{Command, Scene};
    use silka_text::TextConstraints;

    fn sample_tree(view: impl Into<silka_core::view::View>, limit: BoxConstraints) -> RenderTree {
        let mut tree = RenderTree::new();
        reconcile(&mut tree, view);
        tree.layout(limit);
        tree
    }

    fn scene(tree: &mut RenderTree) -> Scene {
        let mut s = Scene::new(Color::BLACK);
        tree.paint_into(&mut s);
        s
    }

    fn glyph_run(scene: &Scene) -> GlyphRun {
        scene
            .commands()
            .iter()
            .find_map(|c| match c {
                Command::GlyphRun(r) => Some(r.clone()),
                _ => None,
            })
            .expect("text must produce a glyph command")
    }

    #[test]
    fn its_size_matches_what_the_text_engine_measures() {
        let f = Fonts::bundled_only();
        let style = TextStyle::new().size(17.0).single_line();
        let expectation = f.with(|m| m.measure("Value: 3", &style, TextConstraints::UNBOUNDED));

        let tree = sample_tree(
            text_in(&f, "Value: 3").style(style.clone()),
            BoxConstraints::loose(Size::new(400.0, 200.0)),
        );
        let node = tree.children(tree.root())[0];
        let size = tree.size(node);
        assert_eq!(size.width, expectation.content_size.width);
        assert_eq!(size.height, expectation.content_size.height);
        assert!(size.width > 0.0 && size.height > 0.0);
    }

    #[test]
    fn marks_produce_a_second_run_without_changing_the_size() {
        // Marks are paint, not layout: the same text with some characters
        // highlighted must measure identically to the plain one and announce
        // itself unchanged — while painting more than one glyph run.
        let f = Fonts::bundled_only();
        let content = "Open File";

        let plain = sample_tree(
            text_in(&f, content).size(15.0).color(Color::WHITE),
            BoxConstraints::loose(Size::new(400.0, 200.0)),
        );
        let highlight = sample_tree(
            text_in(&f, content)
                .size(15.0)
                .color(Color::WHITE)
                .mark(0..4, Color::hex(0x0A84FF)),
            BoxConstraints::loose(Size::new(400.0, 200.0)),
        );
        let node = |t: &RenderTree| t.children(t.root())[0];
        assert_eq!(
            plain.size(node(&plain)),
            highlight.size(node(&highlight)),
            "the highlight must not shift the text"
        );

        let mut t = highlight;
        let command: Vec<_> = scene(&mut t)
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::GlyphRun(r) => Some(r.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(command.len(), 2, "two colors = two runs: mark + base");
        // Draw order follows the text: the marked "Open" leads.
        assert_eq!(command[0].color, Color::hex(0x0A84FF));
        assert_eq!(command[1].color, Color::WHITE);
        // The accessible name is the full text, never a run fragment.
        let total: usize = command.iter().map(|r| r.len()).sum();
        assert!(
            total >= 8,
            "every glyph is still drawn, only the color differs"
        );
    }

    #[test]
    fn marks_outside_the_text_are_dropped_without_panic() {
        // A stale highlight (positions computed for a previous title) must be
        // noise, never a panic or a garbled draw.
        let f = Fonts::bundled_only();
        let mut tree = sample_tree(
            text_in(&f, "Ok")
                .size(15.0)
                .mark([7, 99], Color::hex(0xFF0000)),
            BoxConstraints::loose(Size::new(200.0, 100.0)),
        );
        let s = scene(&mut tree);
        let run = glyph_run(&s);
        assert_eq!(
            run.color,
            Color::WHITE,
            "with no effective mark, a single base color"
        );
    }

    #[test]
    fn a_narrower_column_wraps_onto_more_lines() {
        let f = Fonts::bundled_only();
        let content = "The biggest enemy of a new GUI framework is not rendering but text.";
        let width = sample_tree(
            text_in(&f, content).size(13.0),
            BoxConstraints::loose(Size::new(600.0, 400.0)),
        );
        let narrow = sample_tree(
            text_in(&f, content).size(13.0),
            BoxConstraints::loose(Size::new(180.0, 400.0)),
        );
        let height = |t: &RenderTree| t.size(t.children(t.root())[0]).height;
        assert!(
            height(&narrow) > height(&width),
            "wrap must follow the width passed down by the constraints"
        );
    }

    #[test]
    fn glyphs_are_drawn_inside_their_node_box() {
        let f = Fonts::bundled_only();
        let mut tree = sample_tree(
            text_in(&f, "Good")
                .size(20.0)
                .color(Color::WHITE)
                .single_line(),
            BoxConstraints::loose(Size::new(400.0, 200.0)),
        );
        let size = tree.size(tree.children(tree.root())[0]);
        let s = scene(&mut tree);
        let run = glyph_run(&s);
        assert!(run.len() >= 4, "four letters, at least four glyphs");
        assert_eq!(run.color, Color::WHITE);
        let b = run.bounds().expect("the run is not empty");
        assert!(b.min_x() >= -1.0 && b.min_y() >= -1.0, "{b:?}");
        assert!(b.max_x() <= size.width + 1.0, "{b:?} vs {size:?}");
        assert!(b.max_y() <= size.height + 1.0, "{b:?} vs {size:?}");
    }

    #[test]
    fn empty_text_emits_no_commands_at_all() {
        let f = Fonts::bundled_only();
        let mut tree = sample_tree(
            text_in(&f, "").size(13.0),
            BoxConstraints::loose(Size::new(200.0, 100.0)),
        );
        assert!(scene(&mut tree).is_empty());
        // Still one line tall, so the caret has somewhere to sit.
        assert!(tree.size(tree.children(tree.root())[0]).height > 0.0);
    }

    #[test]
    fn replacing_the_text_reshapes_it_and_marks_layout() {
        let f = Fonts::bundled_only();
        let mut tree = RenderTree::new();
        reconcile(&mut tree, text_in(&f, "0").size(40.0).single_line());
        tree.layout(BoxConstraints::loose(Size::new(400.0, 200.0)));
        let before = glyph_run(&scene(&mut tree));

        let stat = reconcile(&mut tree, text_in(&f, "1234").size(40.0).single_line());
        assert_eq!(stat.created, 0, "the same node, only its content changes");
        assert!(tree.take_dirty().contains(Dirty::LAYOUT));
        tree.layout(BoxConstraints::loose(Size::new(400.0, 200.0)));
        let after = glyph_run(&scene(&mut tree));
        assert!(after.len() > before.len());
        assert_ne!(after.glyphs[0].image, before.glyphs[0].image);
    }

    #[test]
    fn a_new_scale_factor_rerasterises_into_an_atlas_of_that_resolution() {
        let f = Fonts::bundled_only();
        let mut tree = sample_tree(
            text_in(&f, "Good").size(17.0).single_line(),
            BoxConstraints::loose(Size::new(400.0, 200.0)),
        );
        let one_x = glyph_run(&scene(&mut tree));

        f.set_scale_factor(2.0);
        // Re-layout: the node sees the changed scale factor and reshapes.
        tree.layout(BoxConstraints::loose(Size::new(400.0, 199.0)));
        let two_x = glyph_run(&scene(&mut tree));
        assert_ne!(
            one_x.glyphs[0].image, two_x.glyphs[0].image,
            "the glyph bitmap is tied to the screen resolution (§3.3)"
        );
    }

    #[test]
    fn text_can_be_read_by_a_screen_reader() {
        let f = Fonts::bundled_only();
        let tree = sample_tree(
            text_in(&f, "Value: 3").size(13.0),
            BoxConstraints::loose(Size::new(400.0, 200.0)),
        );
        let a11y_tree = tree.access_tree(None);
        let e = a11y_tree
            .find_label("Value: 3")
            .unwrap_or_else(|| panic!("{}", a11y_tree.dump()));
        assert_eq!(e.node.role, AccessRole::Label);
        // The a11y bounds come from the layout result, not from the widget.
        assert_eq!(e.bounds.size, tree.size(e.id));
    }

    // -- resize (§3.4) ----------------------------------------------------

    /// A file listing: many rows of short labels, exactly the tree whose layout
    /// used to cost 12–14 ms per frame while the window was being resized.
    fn file_list(f: &Fonts, row_view: usize) -> silka_core::view::View {
        use silka_core::view::{column, row};
        column((0..row_view).map(|i| {
            row([
                silka_core::view::View::from(
                    text_in(f, format!("report-{i:04}.pdf"))
                        .size(13.0)
                        .single_line(),
                ),
                silka_core::view::View::from(
                    text_in(f, format!("{} KB", 12 + i * 7 % 900))
                        .size(13.0)
                        .single_line(),
                ),
                silka_core::view::View::from(
                    text_in(f, "17 Aug 2026 10:24").size(13.0).single_line(),
                ),
            ])
            .spacing(12.0)
        }))
        .spacing(4.0)
        .into()
    }

    /// The gate, stated as a count rather than as a duration: a resize sweeping
    /// the tree through a hundred widths must not shape a single glyph run
    /// again. Text is the most expensive work in the framework (§3.3), so the
    /// number of shaping passes *is* the cost model.
    #[test]
    fn resizing_a_large_tree_reshapes_no_text_at_all() {
        let f = Fonts::bundled_only();
        let mut tree = RenderTree::new();
        reconcile(&mut tree, file_list(&f, 200));
        tree.layout(BoxConstraints::loose(Size::new(1280.0, 900.0)));

        let before = f.with(|m| m.shape_count());
        for i in 0..100 {
            // A drag of the window's right edge: a new width every frame.
            let w = 1280.0 - i as f32 * 4.0;
            tree.invalidate_all();
            tree.layout(BoxConstraints::loose(Size::new(w, 900.0)));
        }
        assert_eq!(
            f.with(|m| m.shape_count()),
            before,
            "a resize must not reshape text that does not wrap"
        );
    }

    /// The same thing measured in time: a hundred frames at a changing width
    /// against a hundred frames at a fixed one. Both walk the whole tree; the
    /// only difference is the number handed down. Before the measure cache
    /// stopped keying on the width, the moving case cost tens of times more.
    #[test]
    fn layout_at_a_changing_width_costs_the_same_as_at_a_fixed_width() {
        use std::time::{Duration, Instant};

        let f = Fonts::bundled_only();
        let mut tree = RenderTree::new();
        reconcile(&mut tree, file_list(&f, 200));
        tree.layout(BoxConstraints::loose(Size::new(1280.0, 900.0)));

        let run = |tree: &mut RenderTree, changed: bool| -> Duration {
            let start = Instant::now();
            for i in 0..50 {
                let w = if changed {
                    1280.0 - (i % 50) as f32 * 4.0
                } else {
                    1280.0
                };
                tree.invalidate_all();
                tree.layout(BoxConstraints::loose(Size::new(w, 900.0)));
            }
            start.elapsed()
        };

        // Warm both paths before the clock matters.
        run(&mut tree, true);
        run(&mut tree, false);

        // Best of three: the shortest run is the one least disturbed by
        // whatever else the machine was doing.
        let fixed = (0..3)
            .map(|_| run(&mut tree, false))
            .min()
            .expect("three rounds");
        let changed = (0..3)
            .map(|_| run(&mut tree, true))
            .min()
            .expect("three rounds");

        let ratio = changed.as_secs_f64() / fixed.as_secs_f64().max(1e-9);
        eprintln!(
            "layout 50 frames · 600 text nodes — fixed width {:.2} ms, changing width {:.2} ms (ratio {ratio:.2}x)",
            fixed.as_secs_f64() * 1000.0,
            changed.as_secs_f64() * 1000.0,
        );
        assert!(
            ratio < 4.0,
            "a changing width must not cost much more than a fixed width: {ratio:.2}x"
        );
    }

    /// Skipping the reshape must not skip the *wrapping*: a paragraph narrowed
    /// past its natural width still has to be broken again.
    #[test]
    fn shrinking_below_the_natural_width_still_rewraps() {
        let f = Fonts::bundled_only();
        let content = "The biggest enemy of a new GUI framework is not rendering but text.";
        let mut tree = RenderTree::new();
        reconcile(&mut tree, text_in(&f, content).size(13.0));

        let height = |t: &RenderTree| t.size(t.children(t.root())[0]).height;
        tree.layout(BoxConstraints::loose(Size::new(900.0, 400.0)));
        let one_row = height(&tree);
        tree.layout(BoxConstraints::loose(Size::new(180.0, 400.0)));
        let wrapping = height(&tree);
        assert!(wrapping > one_row, "{wrapping} vs {one_row}");

        // …and widening it again brings the single line back.
        tree.layout(BoxConstraints::loose(Size::new(900.0, 400.0)));
        assert_eq!(height(&tree), one_row);
    }

    /// A label whose width limit changes keeps drawing the same glyphs in the
    /// same places — the reuse must be invisible in the scene, not just fast.
    #[test]
    fn glyphs_do_not_shift_when_the_width_changes() {
        let f = Fonts::bundled_only();
        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            text_in(&f, "report-0007.pdf").size(13.0).single_line(),
        );

        tree.layout(BoxConstraints::loose(Size::new(900.0, 100.0)));
        let a = glyph_run(&scene(&mut tree));
        tree.layout(BoxConstraints::loose(Size::new(310.0, 100.0)));
        let b = glyph_run(&scene(&mut tree));
        tree.layout(BoxConstraints::loose(Size::new(40.0, 100.0)));
        let c = glyph_run(&scene(&mut tree));

        assert_eq!(a.len(), b.len());
        assert!(c.len() < a.len(), "the end makes room for an ellipsis");
        for (i, (x, y)) in a.glyphs.iter().zip(b.glyphs.iter()).enumerate() {
            assert_eq!(x.bounds, y.bounds, "glyph {i} shifted");
        }
        let last = c.glyphs.last().expect("the ellipsis");
        assert!(last.bounds.max_x() <= 40.0);
        let kept = &c.glyphs[..c.len() - 1];
        for (i, (x, y)) in a.glyphs.iter().zip(kept).enumerate() {
            assert_eq!(x.bounds, y.bounds, "glyph {i} shifted when clipped");
        }
    }

    // -- the typography vocabulary (§2.6) ---------------------------------

    #[test]
    fn a_font_token_carries_all_four_properties_at_once() {
        use silka_core::view::with_theme;
        use silka_theme::{Appearance, Theme};

        let f = Fonts::bundled_only();
        let t = Theme::cupertino(Appearance::Light);
        with_theme(t, || {
            let v = text_in(&f, "Title").font(FontToken::Title2);
            let style = t.typography.title2;
            assert_eq!(v.props.style.size, style.size);
            assert_eq!(v.props.style.line_height, style.line_height);
            assert_eq!(v.props.style.weight, FontWeight(style.weight));
            assert_eq!(v.props.style.tracking, style.tracking);
        });
    }

    #[test]
    fn the_same_role_has_a_different_size_in_each_preset() {
        use silka_core::view::with_theme;
        use silka_theme::{Appearance, Theme};

        let f = Fonts::bundled_only();
        let size = |t: Theme| with_theme(t, || text_in(&f, "x").text_xl().props.style.size);
        // One call site, two presets, two numbers — which is the whole point of
        // naming the role instead of the size.
        assert_ne!(
            size(Theme::cupertino(Appearance::Light)),
            size(Theme::tailwind(Appearance::Light))
        );
    }

    #[test]
    fn text_color_is_resolved_from_a_token_not_a_literal() {
        use silka_core::view::with_theme;
        use silka_theme::{Appearance, Theme};

        let f = Fonts::bundled_only();
        for t in [
            Theme::cupertino(Appearance::Light),
            Theme::cupertino(Appearance::Dark),
        ] {
            with_theme(t, || {
                let v = text_in(&f, "x").text_color(ColorToken::SecondaryLabel);
                assert_eq!(v.props.color, t.color.secondary_label);
            });
        }
    }
}
