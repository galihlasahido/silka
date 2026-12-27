//! [`TextEngine`] — the single door into the text stack.
//!
//! Everything expensive and long-lived lives here: the font database, the swash
//! rasterizer, the glyph atlas, and the measure cache. One instance is shared by
//! the whole application (creating two means paying for the system font scan
//! twice, and duplicating the atlas).
//!
//! The three verbs the layers above use:
//!
//! | Verb | Used by | Result |
//! |---|---|---|
//! | [`TextEngine::measure`] | layout (box constraints/Taffy, §3.4) | size + baseline |
//! | [`TextEngine::layout`] | text widgets | a reusable shaping result |
//! | [`TextEngine::rasterize`] | paint | a `GlyphRun` holding atlas ids |
//!
//! The three verbs in the order one frame uses them:
//!
//! ```
//! use silka_paint::{Color, Point};
//! use silka_text::{TextConstraints, TextEngine, TextStyle};
//!
//! // `bundled_only` skips the system font scan, which is what makes this
//! // usable in a test; an application calls `TextEngine::new`.
//! let mut engine = TextEngine::bundled_only();
//! let style = TextStyle::new().size(15.0);
//!
//! // 1. Layout asks "how big are you?" — wrapping obeys the width handed down.
//! let narrow = engine.measure("the quick brown fox", &style, TextConstraints::width(60.0));
//! let wide = engine.measure("the quick brown fox", &style, TextConstraints::UNBOUNDED);
//! assert!(narrow.line_count > wide.line_count);
//! assert_eq!(wide.line_count, 1);
//!
//! // The answer is cached, so asking again does not shape again.
//! let before = engine.measure_cache_len();
//! let _ = engine.measure("the quick brown fox", &style, TextConstraints::width(60.0));
//! assert_eq!(engine.measure_cache_len(), before);
//!
//! // 2. The widget shapes once and keeps the result.
//! let layout = engine.layout("Hello", &style, TextConstraints::UNBOUNDED);
//! assert!(layout.glyph_count() > 0);
//!
//! // 3. Paint turns that into atlas ids at a concrete origin. Moving the text
//! //    re-rasterizes but never re-shapes, which is what keeps subpixel
//! //    positioning correct while it animates.
//! let run = engine.rasterize(&layout, Point::new(24.0, 40.0), Color::WHITE);
//! assert_eq!(run.color, Color::WHITE);
//! ```

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use cosmic_text::{
    Align, Attrs, Buffer, CacheKeyFlags, Metrics, Shaping, SwashCache, SwashContent, Wrap,
};
use silka_paint::{Color, Glyph, GlyphImageId, GlyphRun, Point, Rect, Scene, Size};

use crate::atlas::AtlasFormat;
use crate::cache::{FontId, GlyphCache, GlyphKey, GlyphLookup, RasterGlyph, SubpixelBin};
use crate::font::{self, FontOptions};
use crate::layout::{measure, TextLayout};
use crate::lru::LruMap;
use crate::measure::{ConstraintsKey, TextConstraints, TextMeasure};
use crate::style::{StyleKey, TextAlign, TextStyle, TextWrap};

/// How many **width-specific** measure results are kept.
///
/// Only text that the width limit really broke ends up here; everything else
/// lives in the intrinsic cache below, where the width is not part of the key
/// at all. Eviction is least-recently-used: emptying the whole cache when it
/// fills up is the worst possible behaviour during a resize, which is a burst
/// of new keys arriving on every frame.
const MEASURE_CACHE_CAPACITY: usize = 512;

/// How many width-independent measurements are kept.
///
/// Bigger than the wrapped cache on purpose: this is where the bulk of an
/// application's text lives — file names, button titles, column headers, table
/// cells — and each entry answers *every* width the resize sweeps through.
const INTRINSIC_CACHE_CAPACITY: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MeasureKey {
    text: String,
    style: StyleKey,
    constraints: ConstraintsKey,
    scale_bits: u32,
}

/// The key of a measurement that no longer depends on the width limit.
///
/// The whole point of the type is what it does **not** contain: the
/// constraints. A resize changes `max_width` on every frame, and keying on it
/// meant that every label on the screen missed the cache and was reshaped from
/// scratch, sixty times a second.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct IntrinsicKey {
    text: String,
    style: StyleKey,
    scale_bits: u32,
}

/// A measurement taken with no width limit, plus how far it can be reused.
#[derive(Debug, Clone, Copy)]
struct Intrinsic {
    /// The measurement as if the constraints had been unbounded.
    measure: TextMeasure,
    /// True when wrapping is off entirely, so even a narrower limit produces
    /// exactly these numbers (the text is clipped, not re-laid-out).
    never_wraps: bool,
}

impl Intrinsic {
    /// True when this entry answers a request whose width limit is `max_width`.
    fn covers(&self, max_width: f32) -> bool {
        self.never_wraps || self.measure.content_size.width <= max_width
    }

    /// The answer for a concrete set of constraints.
    ///
    /// Only the clamping and the overflow flag depend on them; the shaped
    /// content — its size, its line count, its baselines — does not.
    fn under(&self, constraints: TextConstraints) -> TextMeasure {
        let c = constraints.normalized();
        let content = self.measure.content_size;
        TextMeasure {
            size: c.constrain(content),
            overflowed: self.measure.overflowed
                || content.width > c.max_width
                || content.height > c.max_height,
            ..self.measure
        }
    }
}

/// The text engine: shaping, measurement, and the glyph atlas.
///
/// One engine per application: it owns the font database, the measurement
/// cache, and the glyph atlas that every window shares. Creating one scans the
/// system fonts, which is not free — build it at startup and pass it around.
///
/// ```
/// use silka_paint::{Color, Point, Scene};
/// use silka_text::{TextConstraints, TextEngine, TextStyle};
///
/// // `bundled_only` skips the system scan: fast and deterministic, for tests.
/// let mut engine = TextEngine::bundled_only();
/// engine.set_scale_factor(2.0); // rasterize at the real screen resolution
///
/// let style = TextStyle::new().size(17.0);
/// let constraints = TextConstraints::width(280.0);
///
/// // Measure is what the layout pass calls; repeated calls hit the cache.
/// let measure = engine.measure("Hello, world", &style, constraints);
/// assert!(measure.width() > 0.0);
/// assert!(engine.measure_cache_len() > 0);
///
/// // Draw appends one `GlyphRun` command: atlas ids, not fonts.
/// let mut scene = Scene::new(Color::hex(0x1C1C1E));
/// engine.draw(&mut scene, "Hello, world", &style, constraints, Point::new(24.0, 24.0), Color::WHITE);
/// assert_eq!(scene.len(), 1);
/// ```
///
/// It implements [`silka_paint::GlyphSource`], which is the entire surface the
/// rendering backend sees — so the backend never learns what a font is.
pub struct TextEngine {
    fonts: cosmic_text::FontSystem,
    swash: SwashCache,
    cache: GlyphCache,
    ui_family: Option<String>,
    font_ids: HashMap<fontdb::ID, FontId>,
    scale_factor: f32,
    /// See [`TextEngine::zoomed`].
    zoom: f32,
    /// Measurements of text the width limit actually broke.
    measures: LruMap<MeasureKey, TextMeasure>,
    /// Measurements that hold at every width that still fits them.
    intrinsics: LruMap<IntrinsicKey, Intrinsic>,
    shapes: u64,
    /// See [`TextEngine::ellipsis`]. An application has a handful of styles.
    ellipses: HashMap<StyleKey, Rc<TextLayout>>,
}

impl std::fmt::Debug for TextEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextEngine")
            .field("ui_family", &self.ui_family)
            .field("scale_factor", &self.scale_factor)
            .field("glyphs", &self.cache.len())
            .finish()
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// An engine with the bundled font + system fallback.
    ///
    /// Scanning system fonts takes time (up to ~1 second in a debug build) —
    /// create one at application start, then share it.
    pub fn new() -> Self {
        Self::with_fonts(FontOptions::default())
    }

    /// An engine without system fonts: fast and **deterministic**, for unit
    /// tests, golden tests, and CI (§9.5).
    pub fn bundled_only() -> Self {
        Self::with_fonts(FontOptions::bundled_only())
    }

    /// An engine with a specific font-source configuration.
    pub fn with_fonts(options: FontOptions) -> Self {
        let loaded = font::load(options);
        Self {
            fonts: loaded.system,
            swash: SwashCache::new(),
            cache: GlyphCache::new(),
            ui_family: loaded.ui_family,
            font_ids: HashMap::new(),
            scale_factor: 1.0,
            zoom: 1.0,
            measures: LruMap::new(MEASURE_CACHE_CAPACITY),
            intrinsics: LruMap::new(INTRINSIC_CACHE_CAPACITY),
            shapes: 0,
            ellipses: HashMap::new(),
        }
    }

    /// The active UI font's family name (bundled Inter), if there is one.
    pub fn ui_family(&self) -> Option<&str> {
        self.ui_family.as_deref()
    }

    /// Add an application font from memory (brand fonts, icon fonts).
    pub fn load_font_data(&mut self, data: Vec<u8>) {
        self.fonts.db_mut().load_font_data(data);
        self.measures.clear();
        self.intrinsics.clear();
        self.ellipses.clear();
    }

    /// The scale factor of the screen the text will be rasterized for (2.0 on
    /// Retina).
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Set the scale factor. Measured sizes stay in logical points; only the
    /// bitmap resolution in the atlas changes.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        let new = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        if new != self.scale_factor {
            self.scale_factor = new;
            // Logical sizes do not change, but per-pixel rounding does — the
            // measure caches are keyed per scale, so this is all it takes.
            self.measures.retain(|k, _| k.scale_bits == new.to_bits());
            self.intrinsics.retain(|k, _| k.scale_bits == new.to_bits());
        }
    }

    /// The glyph cache and its atlases — used by the backend to upload textures.
    pub fn glyphs(&self) -> &GlyphCache {
        &self.cache
    }

    /// The mutable glyph cache (the backend marks dirty regions as uploaded).
    pub fn glyphs_mut(&mut self) -> &mut GlyphCache {
        &mut self.cache
    }

    /// The number of measure-cache entries — for tests and diagnostics.
    ///
    /// Both halves counted: the width-independent measurements and the ones
    /// that a wrapping width pinned down.
    pub fn measure_cache_len(&self) -> usize {
        self.measures.len() + self.intrinsics.len()
    }

    /// How many times text has actually been **shaped** since this engine was
    /// created — the number the caches exist to keep down.
    ///
    /// A resize sweeping a label through a hundred different widths must not
    /// move this counter more than once; that is exactly what the test suite
    /// asserts, and what a profiler would otherwise have to be trusted for.
    ///
    /// ```
    /// use silka_text::{TextConstraints, TextEngine, TextStyle};
    ///
    /// let mut engine = TextEngine::bundled_only();
    /// let style = TextStyle::new().size(13.0);
    ///
    /// let before = engine.shape_count();
    /// for w in 300..400 {
    ///     engine.measure("annual-report.pdf", &style, TextConstraints::width(w as f32));
    /// }
    /// assert_eq!(engine.shape_count() - before, 1);
    /// ```
    pub fn shape_count(&self) -> u64 {
        self.shapes
    }

    /// Empty every cache (measure + glyph). Used when the fonts change.
    pub fn clear_caches(&mut self) {
        self.measures.clear();
        self.intrinsics.clear();
        self.ellipses.clear();
        self.cache.clear();
    }

    /// **Measure** text against constraints — this is the leaf-node measure
    /// function for the layout system (§3.4).
    ///
    /// Results are cached, and the cache is deliberately in two halves:
    ///
    /// - text the width limit **never breaks** (a file name, a button title, a
    ///   column header — the overwhelming majority of text in a real
    ///   application) is stored **without the width in the key**, because its
    ///   measurement is the same for every limit it still fits inside;
    /// - only text that really wrapped is pinned to the width it wrapped at.
    ///
    /// That split is what makes a window resize cheap. `max_width` changes on
    /// every frame of the gesture; keying every measurement on it meant a
    /// hundred-percent cache miss rate exactly when the frame budget was
    /// tightest, and the whole screen was reshaped for each new width.
    ///
    /// ```
    /// use silka_text::{TextConstraints, TextEngine, TextStyle};
    ///
    /// let mut engine = TextEngine::bundled_only();
    /// let style = TextStyle::new().size(13.0);
    ///
    /// // One shaping pays for the entire drag.
    /// let before = engine.shape_count();
    /// let mut sizes = Vec::new();
    /// for w in 200..500 {
    ///     sizes.push(engine.measure("Downloads", &style, TextConstraints::width(w as f32)).size);
    /// }
    /// assert_eq!(engine.shape_count() - before, 1);
    /// assert!(sizes.windows(2).all(|p| p[0] == p[1]));
    /// ```
    pub fn measure(
        &mut self,
        text: &str,
        style: &TextStyle,
        constraints: TextConstraints,
    ) -> TextMeasure {
        let c = constraints.normalized();
        let style_key = style.key();
        let scale_bits = self.scale_factor.to_bits();
        let intrinsic_key = IntrinsicKey {
            text: text.to_string(),
            style: style_key.clone(),
            scale_bits,
        };
        if let Some(i) = self.intrinsics.get(&intrinsic_key) {
            if i.covers(c.max_width) {
                return i.under(c);
            }
        }

        let measure_key = MeasureKey {
            text: intrinsic_key.text.clone(),
            style: style_key,
            constraints: c.key(),
            scale_bits,
        };
        if let Some(m) = self.measures.get(&measure_key) {
            return *m;
        }

        let layout = self.layout(text, style, constraints);
        let m = layout.measure;
        if layout.width_independent {
            self.intrinsics.insert(
                intrinsic_key,
                Intrinsic {
                    measure: layout.intrinsic,
                    never_wraps: layout.never_wraps,
                },
            );
        } else {
            self.measures.insert(measure_key, m);
        }
        m
    }

    /// **Shape** text against constraints.
    pub fn layout(
        &mut self,
        text: &str,
        style: &TextStyle,
        constraints: TextConstraints,
    ) -> TextLayout {
        let constraints = constraints.normalized();
        let line_height = style.line_height_px();
        let metrics = Metrics::new(style.size.max(0.5), line_height);

        let mut buffer = Buffer::new_empty(metrics);
        buffer.set_wrap(&mut self.fonts, wrap_cosmic(style.wrap));
        buffer.set_size(
            &mut self.fonts,
            constraints
                .has_bounded_width()
                .then_some(constraints.max_width),
            None,
        );

        let mut attrs = Attrs::new()
            .family(font::family_for(&style.family, self.ui_family.as_deref()))
            .weight(fontdb::Weight(style.weight.0));
        if style.italic {
            attrs = attrs.style(cosmic_text::Style::Italic);
        }
        if style.tracking != 0.0 {
            attrs = attrs.letter_spacing(style.tracking);
        }

        buffer.set_text(
            &mut self.fonts,
            text,
            &attrs,
            Shaping::Advanced,
            align_cosmic(style.align),
        );
        buffer.shape_until_scroll(&mut self.fonts, false);
        self.shapes += 1;

        let result = measure(&buffer, constraints, style.max_lines, line_height);

        // Justified text stretches its lines to the width limit, so its
        // measurement really is a function of that limit; every other alignment
        // reports the width of the content itself.
        let justified = style.align == TextAlign::Justified;
        let never_wraps = !justified && style.wrap == TextWrap::None;
        let width_independent = !justified && (never_wraps || !result.soft_wrapped);
        // Centred, end-aligned and RTL lines are laid out *from* the width
        // limit, so their glyphs shift even when the size does not.
        let glyphs_stable = width_independent && style.align == TextAlign::Start && !result.rtl;

        TextLayout {
            buffer,
            max_lines: style.max_lines,
            measure: result.measure,
            glyph_count: result.glyph_count,
            intrinsic: result.intrinsic,
            width_independent,
            glyphs_stable,
            never_wraps,
        }
    }

    /// **Shape** text against constraints, with byte ranges marked by metadata.
    ///
    /// This is the marked twin of [`TextEngine::layout`]: the text is shaped
    /// exactly the same way, but the glyphs shaped from the byte range
    /// `range` come back carrying `metadata` (instead of the default `0`) on
    /// [`cosmic_text`]'s glyphs — which [`TextEngine::rasterize_runs`] turns
    /// into a per-run color. Marking never changes **what** is shaped, only
    /// how it is later colored: the measurement, line breaking and glyph
    /// positions are identical to the unmarked
    /// [`TextEngine::layout`](Self::layout), so a caller can
    /// keep measuring through the unmarked path and pay for the marked shape
    /// only when it draws.
    ///
    /// Matchers that report **character** indices (like a fuzzy matcher's
    /// match positions) must convert them to byte offsets with
    /// [`str::char_indices`] before calling this — a byte range that starts in
    /// the middle of a multi-byte character would otherwise color half a
    /// letter. Ranges outside the text are clamped to it; empty ranges and
    /// metadata beyond the color table are harmless. Ranges may arrive in any
    /// order but must not overlap; overlapping ranges color by whichever span
    /// comes first.
    pub fn layout_marked(
        &mut self,
        text: &str,
        style: &TextStyle,
        constraints: TextConstraints,
        marks: &[(Range<usize>, u32)],
    ) -> TextLayout {
        if marks.is_empty() {
            return self.layout(text, style, constraints);
        }

        let constraints = constraints.normalized();
        let line_height = style.line_height_px();
        let metrics = Metrics::new(style.size.max(0.5), line_height);

        let mut buffer = Buffer::new_empty(metrics);
        buffer.set_wrap(&mut self.fonts, wrap_cosmic(style.wrap));
        buffer.set_size(
            &mut self.fonts,
            constraints
                .has_bounded_width()
                .then_some(constraints.max_width),
            None,
        );

        let mut attrs = Attrs::new()
            .family(font::family_for(&style.family, self.ui_family.as_deref()))
            .weight(fontdb::Weight(style.weight.0));
        if style.italic {
            attrs = attrs.style(cosmic_text::Style::Italic);
        }
        if style.tracking != 0.0 {
            attrs = attrs.letter_spacing(style.tracking);
        }

        // Walk the marks in byte order and cut the text into spans: the gaps
        // between marks keep the default attrs (metadata 0), the marks
        // themselves carry theirs. `set_rich_text` needs the spans in order
        // and covering the whole text.
        let mut sorted: Vec<&(Range<usize>, u32)> = marks.iter().collect();
        sorted.sort_by_key(|(range, _)| range.start);
        let mut spans: Vec<(&str, cosmic_text::Attrs)> = Vec::with_capacity(sorted.len() * 2 + 1);
        let mut cursor = 0usize; // byte offset
        for (range, metadata) in sorted {
            // Clamp into the text: a mark past the end is noise, not a panic.
            let start = range.start.clamp(cursor, text.len());
            let end = range.end.clamp(cursor, text.len());
            if start >= end {
                continue;
            }
            if start > cursor {
                spans.push((&text[cursor..start], attrs.clone()));
            }
            // `Attrs::metadata` consumes the receiver, so every span gets its
            // own copy — `Attrs` is a handful of borrowed fields, cheap to
            // clone and built exactly twice per span here.
            spans.push((
                &text[start..end],
                attrs.clone().metadata(*metadata as usize),
            ));
            cursor = end;
        }
        if cursor < text.len() {
            spans.push((&text[cursor..], attrs.clone()));
        }

        buffer.set_rich_text(
            &mut self.fonts,
            spans,
            &attrs,
            Shaping::Advanced,
            align_cosmic(style.align),
        );
        buffer.shape_until_scroll(&mut self.fonts, false);
        self.shapes += 1;

        let result = measure(&buffer, constraints, style.max_lines, line_height);

        let justified = style.align == TextAlign::Justified;
        let never_wraps = !justified && style.wrap == TextWrap::None;
        let width_independent = !justified && (never_wraps || !result.soft_wrapped);
        let glyphs_stable = width_independent && style.align == TextAlign::Start && !result.rtl;

        TextLayout {
            buffer,
            max_lines: style.max_lines,
            measure: result.measure,
            glyph_count: result.glyph_count,
            intrinsic: result.intrinsic,
            width_independent,
            glyphs_stable,
            never_wraps,
        }
    }

    /// Rasterize inside `f` for text that will be shown `zoom` times larger
    /// than it is laid out.
    ///
    /// Positions and sizes stay those of the layout; the bitmaps get as many
    /// more pixels as they will cover, so that magnified text is sharp instead
    /// of blown up.
    pub fn zoomed<R>(&mut self, zoom: f32, f: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.zoom;
        if zoom.is_finite() && zoom > 0.0 {
            self.zoom = zoom;
        }
        let result = f(self);
        self.zoom = before;
        result
    }

    /// **Rasterize** a layout into draw commands.
    ///
    /// `origin` is the top-left corner of the text block in logical points. Its
    /// fractional part helps decide which subpixel variant is used — text moved
    /// by 0.25 pt really does look like it moved 0.25 pt, instead of jumping a
    /// whole pixel.
    ///
    /// Glyphs that do not fit in the atlas are skipped silently; one missing
    /// glyph beats a panicking frame (§9.7).
    pub fn rasterize(&mut self, layout: &TextLayout, origin: Point, color: Color) -> GlyphRun {
        let scale = self.scale_factor * self.zoom;
        let mut run_out = GlyphRun::with_capacity(color, layout.glyph_count());
        let limit = layout.max_lines.unwrap_or(usize::MAX);

        for run in layout.buffer.layout_runs().take(limit) {
            for glyph in run.glyphs {
                let physical = glyph.physical(
                    (origin.x * scale, origin.y * scale + run.line_y * scale),
                    scale,
                );
                let key = GlyphKey {
                    font: self.font_id(physical.cache_key.font_id),
                    glyph: physical.cache_key.glyph_id,
                    size_bits: physical.cache_key.font_size_bits,
                    weight: physical.cache_key.font_weight.0,
                    subpixel_x: bin_from(physical.cache_key.x_bin),
                    subpixel_y: bin_from(physical.cache_key.y_bin),
                    synthetic_italic: physical
                        .cache_key
                        .flags
                        .contains(CacheKeyFlags::FAKE_ITALIC),
                };

                let id = match self.cache.lookup(&key) {
                    GlyphLookup::Hit(id) => Some(id),
                    GlyphLookup::Empty => None,
                    GlyphLookup::Miss => self.rasterize_and_store(key, physical.cache_key),
                };
                let Some(id) = id else { continue };
                let Some(image) = self.cache.image(id) else {
                    continue;
                };

                let bounds = Rect::new(
                    (physical.x + image.left) as f32 / scale,
                    (physical.y - image.top) as f32 / scale,
                    image.rect.width as f32 / scale,
                    image.rect.height as f32 / scale,
                );
                run_out.push(Glyph::new(id, bounds));
            }
        }

        run_out
    }

    /// **Rasterize** a layout into several glyph runs, grouped by mark.
    ///
    /// This is the marked twin of [`TextEngine::rasterize`]: identical glyphs
    /// at identical positions, but instead of one run of one color the glyphs
    /// are grouped into consecutive runs by the metadata their spans carried
    /// (see [`TextEngine::layout_marked`]). Glyph with metadata `m` is colored
    /// `colors[m]`; metadata pointing past the end of `colors` falls back to
    /// `colors[0]`, which keeps a forgotten mark harmless rather than a panic.
    ///
    /// The grouping is per *consecutive* glyphs: a text marked `A A B A`
    /// rasterizes into three runs, not two, because a [`GlyphRun`] is one
    /// color and glyphs of one color that are not adjacent cannot share one.
    /// Runs come back in draw order; an empty layout produces an empty vec.
    pub fn rasterize_runs(
        &mut self,
        layout: &TextLayout,
        origin: Point,
        colors: &[Color],
    ) -> Vec<GlyphRun> {
        if colors.is_empty() {
            return Vec::new();
        }
        let color_from =
            |metadata: usize| -> Color { colors.get(metadata).copied().unwrap_or(colors[0]) };

        let scale = self.scale_factor * self.zoom;
        let mut runs: Vec<GlyphRun> = Vec::new();
        // A layout without marks carries metadata 0 on every glyph, so the
        // common case degenerates to `rasterize`: one run, one color.
        let mut run_at: Option<&mut GlyphRun> = None;

        let limit = layout.max_lines.unwrap_or(usize::MAX);
        for run in layout.buffer.layout_runs().take(limit) {
            for glyph in run.glyphs {
                let physical = glyph.physical(
                    (origin.x * scale, origin.y * scale + run.line_y * scale),
                    scale,
                );
                let key = GlyphKey {
                    font: self.font_id(physical.cache_key.font_id),
                    glyph: physical.cache_key.glyph_id,
                    size_bits: physical.cache_key.font_size_bits,
                    weight: physical.cache_key.font_weight.0,
                    subpixel_x: bin_from(physical.cache_key.x_bin),
                    subpixel_y: bin_from(physical.cache_key.y_bin),
                    synthetic_italic: physical
                        .cache_key
                        .flags
                        .contains(CacheKeyFlags::FAKE_ITALIC),
                };

                let id = match self.cache.lookup(&key) {
                    GlyphLookup::Hit(id) => Some(id),
                    GlyphLookup::Empty => None,
                    GlyphLookup::Miss => self.rasterize_and_store(key, physical.cache_key),
                };
                let Some(id) = id else { continue };
                let Some(image) = self.cache.image(id) else {
                    continue;
                };

                let bounds = Rect::new(
                    (physical.x + image.left) as f32 / scale,
                    (physical.y - image.top) as f32 / scale,
                    image.rect.width as f32 / scale,
                    image.rect.height as f32 / scale,
                );

                let color = color_from(glyph.metadata);
                // Extend the run being built when the color matches, else
                // start a new one. Kept as a computed `Option<&mut GlyphRun>`
                // rather than a `match` with assignment arms: the borrow of
                // `runs` ends before the next iteration re-assigns it.
                let matches = run_at
                    .as_deref_mut()
                    .is_some_and(|current| current.color == color);
                if !matches {
                    runs.push(GlyphRun::new(color));
                    run_at = runs.last_mut();
                }
                let current = run_at.as_deref_mut().expect("a run exists here");
                current.push(Glyph::new(id, bounds));
            }
        }

        runs
    }

    /// The shortcut: measure, shape, rasterize, and push into a [`Scene`].
    ///
    /// Returns the measurement so the caller can stack the next piece of text
    /// below it. An empty run produces no command at all.
    pub fn draw(
        &mut self,
        scene: &mut Scene,
        text: &str,
        style: &TextStyle,
        constraints: TextConstraints,
        origin: Point,
        color: Color,
    ) -> TextMeasure {
        let layout = self.layout(text, style, constraints);
        let run = self.rasterize(&layout, origin, color);
        if !run.is_empty() {
            scene.push(run);
        }
        layout.measure()
    }

    /// The "…" that ends a line which was cut short, in `style`.
    ///
    /// Shaped once per style: a list of a thousand lines that become too long
    /// all at once must not shape a thousand of them.
    ///
    /// ```
    /// use silka_text::{TextEngine, TextStyle};
    ///
    /// let mut engine = TextEngine::bundled_only();
    /// let style = TextStyle::new().size(13.0);
    /// let width = engine.ellipsis(&style).measure().content_size.width;
    /// assert!(width > 0.0);
    /// let shaped = engine.shape_count();
    /// engine.ellipsis(&style);
    /// assert_eq!(engine.shape_count(), shaped);
    /// ```
    pub fn ellipsis(&mut self, style: &TextStyle) -> Rc<TextLayout> {
        let key = style.key();
        if let Some(known) = self.ellipses.get(&key) {
            return known.clone();
        }
        let layout = Rc::new(self.layout("…", style, TextConstraints::UNBOUNDED));
        self.ellipses.insert(key, layout.clone());
        layout
    }

    /// The size of a single line of text with no width bound — the fastest path
    /// for labels, buttons, and table cells.
    pub fn measure_line(&mut self, text: &str, style: &TextStyle) -> Size {
        let style = style.clone().single_line();
        self.measure(text, &style, TextConstraints::UNBOUNDED).size
    }

    fn font_id(&mut self, id: fontdb::ID) -> FontId {
        let next_one = self.font_ids.len() as u32;
        *self.font_ids.entry(id).or_insert(FontId(next_one))
    }

    fn rasterize_and_store(
        &mut self,
        key: GlyphKey,
        cache_key: cosmic_text::CacheKey,
    ) -> Option<GlyphImageId> {
        let image = self.swash.get_image_uncached(&mut self.fonts, cache_key)?;
        let format = match image.content {
            SwashContent::Mask => AtlasFormat::Mask,
            SwashContent::Color => AtlasFormat::Color,
            // Subpixel AA has been left behind (§3.3) and is never requested;
            // should it show up anyway, skipping beats drawing wrong colors.
            SwashContent::SubpixelMask => {
                self.cache.insert_empty(key);
                return None;
            }
        };

        self.cache.insert(
            key,
            RasterGlyph {
                width: image.placement.width,
                height: image.placement.height,
                left: image.placement.left,
                top: image.placement.top,
                format,
                data: &image.data,
            },
        )
    }
}

/// The text engine **is** the atlas source for the backend.
///
/// An application just hands `&mut TextEngine` to the render path; it never has
/// to unpack the cache itself, and the backend still has no idea what a font is
/// (§3.2, §3.3).
impl silka_paint::GlyphSource for TextEngine {
    fn atlas_size(&self, format: silka_paint::GlyphFormat) -> u32 {
        self.cache.atlas_size(format)
    }

    fn atlas_pixels(&self, format: silka_paint::GlyphFormat) -> &[u8] {
        self.cache.atlas_pixels(format)
    }

    fn take_dirty(&mut self, format: silka_paint::GlyphFormat) -> Option<silka_paint::AtlasRegion> {
        self.cache.take_dirty(format)
    }

    fn placement(&self, image: GlyphImageId) -> Option<silka_paint::GlyphPlacement> {
        self.cache.placement(image)
    }
}

fn wrap_cosmic(wrap: TextWrap) -> Wrap {
    match wrap {
        TextWrap::None => Wrap::None,
        TextWrap::Word => Wrap::Word,
        TextWrap::Glyph => Wrap::Glyph,
        TextWrap::WordOrGlyph => Wrap::WordOrGlyph,
    }
}

fn align_cosmic(align: TextAlign) -> Option<Align> {
    match align {
        // `None` = follow the paragraph direction (left in LTR, right in RTL) —
        // the only correct choice for RTL (§9.8).
        TextAlign::Start => None,
        TextAlign::Center => Some(Align::Center),
        TextAlign::End => Some(Align::End),
        TextAlign::Justified => Some(Align::Justified),
    }
}

fn bin_from(bin: cosmic_text::SubpixelBin) -> SubpixelBin {
    match bin {
        cosmic_text::SubpixelBin::Zero => SubpixelBin::Zero,
        cosmic_text::SubpixelBin::One => SubpixelBin::Quarter,
        cosmic_text::SubpixelBin::Two => SubpixelBin::Half,
        cosmic_text::SubpixelBin::Three => SubpixelBin::ThreeQuarter,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{FontWeight, TextAlign};

    fn engine() -> TextEngine {
        TextEngine::bundled_only()
    }

    #[test]
    fn measure_of_empty_text_is_one_line_tall() {
        let mut e = engine();
        let s = TextStyle::new().size(16.0).line_height(1.5);
        let m = e.measure("", &s, TextConstraints::UNBOUNDED);
        assert_eq!(m.width(), 0.0);
        assert_eq!(m.height(), 24.0);
        assert!(!m.overflowed);
    }

    #[test]
    fn longer_text_is_wider() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);
        let short = e.measure("Save", &s, TextConstraints::UNBOUNDED);
        let length = e.measure("Save as…", &s, TextConstraints::UNBOUNDED);
        assert!(short.width() > 0.0);
        assert!(length.width() > short.width());
        assert_eq!(short.line_count, 1);
    }

    #[test]
    fn larger_font_size_produces_larger_text() {
        let mut e = engine();
        let small = e.measure(
            "Good",
            &TextStyle::new().size(12.0),
            TextConstraints::UNBOUNDED,
        );
        let large = e.measure(
            "Good",
            &TextStyle::new().size(24.0),
            TextConstraints::UNBOUNDED,
        );
        assert!(large.width() > small.width() * 1.5);
        assert!(large.height() > small.height());
    }

    #[test]
    fn width_constraint_forces_wrap_into_several_lines() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);
        let text = "Rust desktop GUI framework with macOS visual quality";
        let one_row = e.measure(text, &s, TextConstraints::UNBOUNDED);
        let narrow = e.measure(text, &s, TextConstraints::width(120.0));
        assert_eq!(one_row.line_count, 1);
        assert!(narrow.line_count > 1, "must wrap: {narrow:?}");
        assert!(narrow.width() <= 120.0);
        assert!(narrow.height() > one_row.height());
    }

    #[test]
    fn wrap_none_stays_on_one_line_even_when_narrow() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0).wrap(TextWrap::None);
        let m = e.measure(
            "Long text that must not be broken",
            &s,
            TextConstraints::width(40.0),
        );
        assert_eq!(m.line_count, 1);
        // Content wider than the constraints → size clamped, overflow flagged.
        assert!(m.content_size.width > 40.0);
        assert_eq!(m.width(), 40.0);
        assert!(m.overflowed);
    }

    #[test]
    fn max_lines_truncates_and_flags_overflow() {
        let mut e = engine();
        let text = "One two three four five six seven eight nine ten";
        let full = e.measure(
            text,
            &TextStyle::new().size(13.0),
            TextConstraints::width(100.0),
        );
        let truncated = e.measure(
            text,
            &TextStyle::new().size(13.0).max_lines(2),
            TextConstraints::width(100.0),
        );
        assert!(full.line_count > 2);
        assert_eq!(truncated.line_count, 2);
        assert!(truncated.overflowed);
        assert!(truncated.height() < full.height());
    }

    #[test]
    fn baseline_is_inside_the_first_line() {
        let mut e = engine();
        let s = TextStyle::new().size(20.0).line_height(1.4);
        let m = e.measure("Baseline", &s, TextConstraints::UNBOUNDED);
        assert!(m.first_baseline > 0.0);
        assert!(m.first_baseline < m.line_height);
        assert_eq!(m.first_baseline, m.last_baseline, "one line");
    }

    #[test]
    fn second_measure_is_served_from_cache() {
        let mut e = engine();
        let s = TextStyle::new();
        assert_eq!(e.measure_cache_len(), 0);
        let a = e.measure("Cache", &s, TextConstraints::UNBOUNDED);
        assert_eq!(e.measure_cache_len(), 1);
        let b = e.measure("Cache", &s, TextConstraints::UNBOUNDED);
        assert_eq!(e.measure_cache_len(), 1, "adds no new entry");
        assert_eq!(a, b);
        // A different style = a different entry.
        e.measure(
            "Cache",
            &s.clone().weight(FontWeight::BOLD),
            TextConstraints::UNBOUNDED,
        );
        assert_eq!(e.measure_cache_len(), 2);
    }

    // -- resize: the width must stop being part of the cache key ------------

    /// One drag of a window edge sweeps a label through hundreds of widths.
    /// Every one of them has to be answered from a single shaping.
    #[test]
    fn sweeping_many_widths_shapes_only_once() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);
        let initial = e.shape_count();
        let mut size = Vec::new();
        for i in 0..300 {
            let m = e.measure(
                "financial-report-q3.pdf",
                &s,
                TextConstraints::width(320.0 + i as f32 * 1.5),
            );
            size.push(m.size);
        }
        assert_eq!(
            e.shape_count() - initial,
            1,
            "only one shaping for 300 widths"
        );
        assert!(size.windows(2).all(|p| p[0] == p[1]));
    }

    /// The shape of the whole problem: a list of file names measured on every
    /// frame of a resize. The shaping count must follow the number of *strings*,
    /// never the number of widths.
    #[test]
    fn shape_count_does_not_grow_with_the_number_of_widths() {
        let list: Vec<String> = (0..40).map(|i| format!("file-{i:03}.txt")).collect();
        let s = TextStyle::new().size(13.0);

        let count_up = |frame: usize| {
            let mut e = engine();
            let initial = e.shape_count();
            for f in 0..frame {
                let w = 900.0 - f as f32 * 2.0;
                for t in &list {
                    e.measure(t, &s, TextConstraints::width(w));
                }
            }
            e.shape_count() - initial
        };

        // Ten frames or two hundred: the same work, because the width is not
        // part of what identifies a measurement any more.
        assert_eq!(count_up(10), 40);
        assert_eq!(count_up(200), 40);
    }

    /// Text that really does wrap stays pinned to its width — but only while it
    /// is too wide. Once the column is wider than the paragraph, the same entry
    /// answers again.
    #[test]
    fn paragraph_is_reshaped_only_while_it_still_wraps() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);
        let text = "The biggest enemy of a new GUI framework is not rendering but text.";

        let natural_width = e
            .measure(text, &s, TextConstraints::UNBOUNDED)
            .content_size
            .width;
        let initial = e.shape_count();
        for i in 0..200 {
            e.measure(
                text,
                &s,
                TextConstraints::width(natural_width + 1.0 + i as f32 * 3.0),
            );
        }
        assert_eq!(
            e.shape_count() - initial,
            0,
            "all of those widths already fit"
        );

        // Narrower than its natural width, so it genuinely has to be re-broken.
        e.measure(text, &s, TextConstraints::width(natural_width * 0.5));
        assert_eq!(e.shape_count() - initial, 1);
        e.measure(text, &s, TextConstraints::width(natural_width * 0.5));
        assert_eq!(e.shape_count() - initial, 1, "the same width stays cached");
    }

    /// Text that never wraps is width-independent in both directions: clipping
    /// it does not change its measurement, so a narrowing column must not
    /// reshape it either.
    #[test]
    fn unwrapped_text_is_not_reshaped_when_narrowed() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0).single_line();
        let text = "Confidential Company Document 2026.xlsx";
        let initial = e.shape_count();
        let mut content = Vec::new();
        for i in 0..200 {
            let m = e.measure(text, &s, TextConstraints::width(400.0 - i as f32 * 1.5));
            content.push(m.content_size);
        }
        assert_eq!(e.shape_count() - initial, 1);
        assert!(
            content.windows(2).all(|p| p[0] == p[1]),
            "the content does not change"
        );
    }

    /// The cached answer has to be **the same answer**, not merely a fast one.
    /// Every combination is compared against a cold engine that shapes it fresh.
    #[test]
    fn cached_result_is_identical_to_reshaping() {
        let text = [
            "",
            "Downloads",
            "financial-report-q3.pdf",
            "Rust desktop GUI framework with macOS visual quality on three operating systems",
            "one\ntwo three four five",
            "cafe\u{301} du monde",
        ];
        let style = [
            TextStyle::new().size(13.0),
            TextStyle::new().size(13.0).wrap(TextWrap::None),
            TextStyle::new().size(13.0).wrap(TextWrap::Glyph),
            TextStyle::new().size(13.0).max_lines(2),
            TextStyle::new().size(13.0).align(TextAlign::Center),
            TextStyle::new().size(13.0).align(TextAlign::End),
            TextStyle::new().size(13.0).align(TextAlign::Justified),
            TextStyle::new().size(17.0).single_line(),
        ];
        let width = [20.0, 48.5, 97.0, 160.0, 240.0, 533.0, 2000.0, f32::INFINITY];

        let mut warm = engine();
        let mut fresh = engine();
        for t in text {
            for g in &style {
                for w in width {
                    for c in [
                        TextConstraints::width(w),
                        TextConstraints::loose(Size::new(w, 40.0)),
                        TextConstraints::tight(Size::new(w.min(4000.0), 24.0)),
                    ] {
                        // The warm engine has every previous width in its cache;
                        // the cold one has nothing and must shape.
                        let from_cache = warm.measure(t, g, c);
                        fresh.clear_caches();
                        let original = fresh.measure(t, g, c);
                        assert_eq!(
                            from_cache, original,
                            "the cache diverges for {t:?} at width {w}: {g:?}"
                        );
                    }
                }
            }
        }
    }

    /// Wrapping still has to happen where it should: a cache that answers "it
    /// fits" too eagerly would silently turn every paragraph into one long line.
    #[test]
    fn narrow_column_still_wraps_after_being_measured_wide() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);
        let text = "Rust desktop GUI framework with macOS visual quality";

        let width = e.measure(text, &s, TextConstraints::width(900.0));
        assert_eq!(width.line_count, 1);
        let narrow = e.measure(text, &s, TextConstraints::width(120.0));
        assert!(narrow.line_count > 1, "must still wrap: {narrow:?}");
        assert_eq!(narrow.line_height, width.line_height);
        assert!(narrow.height() > width.height());

        // …and going back to the wide column returns the unwrapped answer.
        assert_eq!(e.measure(text, &s, TextConstraints::width(900.0)), width);
    }

    /// A full cache must drop its coldest entry, not everything it knows. The
    /// old behaviour emptied the whole map, which is the worst possible thing to
    /// do in the middle of a resize.
    #[test]
    fn full_cache_drops_the_oldest_not_everything() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);
        // Every one of these wraps at 60 pt, so they all land in the
        // width-specific half of the cache.
        let text: Vec<String> = (0..MEASURE_CACHE_CAPACITY + 40)
            .map(|i| format!("sentence number {i} that is certain to wrap"))
            .collect();
        for t in &text {
            let m = e.measure(t, &s, TextConstraints::width(60.0));
            assert!(m.line_count > 1);
        }
        assert_eq!(
            e.measures.len(),
            MEASURE_CACHE_CAPACITY,
            "full, not emptied"
        );

        // The most recent entries are still there — no shaping needed.
        let before = e.shape_count();
        for t in text.iter().rev().take(20) {
            e.measure(t, &s, TextConstraints::width(60.0));
        }
        assert_eq!(
            e.shape_count(),
            before,
            "the latest entries are still alive"
        );
    }

    #[test]
    fn layout_reports_whether_width_still_matters() {
        let mut e = engine();
        let s = TextStyle::new().size(13.0);

        let short = e.layout("Documents", &s, TextConstraints::width(400.0));
        assert!(short.width_independent());
        assert!(short.valid_for_width(f32::INFINITY));
        assert!(short.valid_for_width(short.intrinsic_measure().content_size.width));
        assert!(!short.valid_for_width(4.0), "narrower than its content");

        let wrapping = e.layout(
            "Rust desktop GUI framework with macOS visual quality",
            &s,
            TextConstraints::width(120.0),
        );
        assert!(!wrapping.width_independent());
        assert!(!wrapping.valid_for_width(2000.0));

        // Wrapping switched off: any width at all, narrower ones included.
        let one_row = e.layout(
            "Confidential Company Document 2026.xlsx",
            &s.clone().single_line(),
            TextConstraints::width(80.0),
        );
        assert!(one_row.width_independent());
        assert!(one_row.valid_for_width(10.0));

        // Centred text keeps its size but not its glyph positions.
        let center = e.layout(
            "Documents",
            &s.clone().align(TextAlign::Center),
            TextConstraints::width(400.0),
        );
        assert!(center.width_independent());
        assert!(!center.valid_for_width(800.0));
    }

    #[test]
    fn variable_font_weight_changes_the_width() {
        let mut e = engine();
        let regular = e.measure(
            "Weight",
            &TextStyle::new().size(17.0),
            TextConstraints::UNBOUNDED,
        );
        let bold = e.measure(
            "Weight",
            &TextStyle::new().size(17.0).weight(FontWeight::BLACK),
            TextConstraints::UNBOUNDED,
        );
        assert!(
            bold.width() > regular.width(),
            "the variable font must really get bolder: {regular:?} vs {bold:?}"
        );
    }

    #[test]
    fn negative_tracking_tightens_text() {
        let mut e = engine();
        let normal = e.measure(
            "Tracking",
            &TextStyle::new().size(24.0),
            TextConstraints::UNBOUNDED,
        );
        let tight = e.measure(
            "Tracking",
            &TextStyle::new().size(24.0).tracking(-0.03),
            TextConstraints::UNBOUNDED,
        );
        assert!(tight.width() < normal.width());
    }

    #[test]
    fn align_keeps_the_size_but_shifts_glyphs() {
        let mut e = engine();
        let width = TextConstraints::width(200.0);
        let left = e.layout("Align", &TextStyle::new().size(13.0), width);
        let center = e.layout(
            "Align",
            &TextStyle::new().size(13.0).align(TextAlign::Center),
            width,
        );
        assert_eq!(left.size().height, center.size().height);

        let a = e.rasterize(&left, Point::ZERO, Color::WHITE);
        let b = e.rasterize(&center, Point::ZERO, Color::WHITE);
        let ax = a.bounds().unwrap().min_x();
        let bx = b.bounds().unwrap().min_x();
        assert!(
            bx > ax,
            "center alignment must shift to the right: {ax} vs {bx}"
        );
    }

    #[test]
    fn rasterize_fills_the_atlas_and_produces_glyphs() {
        let mut e = engine();
        let layout = e.layout(
            "Good earth",
            &TextStyle::new().size(15.0),
            TextConstraints::UNBOUNDED,
        );
        assert!(layout.glyph_count() >= 9);

        let run = e.rasterize(&layout, Point::new(10.0, 20.0), Color::WHITE);
        // Spaces have no pixels, so fewer glyphs are actually drawn.
        assert!(!run.is_empty());
        assert!(run.len() < layout.glyph_count());
        assert!(!e.glyphs().is_empty());
        assert!(e.glyphs().mask_atlas().dirty_region().is_some());

        let bounds = run.bounds().expect("there are glyphs");
        assert!(bounds.min_x() >= 9.0, "starts near the origin: {bounds:?}");
        assert!(bounds.min_y() >= 20.0);
        assert!(bounds.max_y() <= 20.0 + layout.size().height + 2.0);
    }

    #[test]
    fn the_same_glyph_is_reused_across_frames() {
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let l = e.layout("AAA", &s, TextConstraints::UNBOUNDED);

        e.rasterize(&l, Point::ZERO, Color::WHITE);
        let after_first_frame = e.glyphs().len();
        e.rasterize(&l, Point::ZERO, Color::WHITE);
        assert_eq!(
            e.glyphs().len(),
            after_first_frame,
            "the second frame must not rasterise again"
        );
        // "AAA" at different positions: three As in different columns are still
        // one bitmap when their subpixel bins match.
        assert!(after_first_frame <= 3);
    }

    #[test]
    fn fractional_origin_produces_a_new_subpixel_variant() {
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let l = e.layout("m", &s, TextConstraints::UNBOUNDED);

        e.rasterize(&l, Point::new(10.0, 10.0), Color::WHITE);
        let after_whole = e.glyphs().len();
        e.rasterize(&l, Point::new(10.5, 10.0), Color::WHITE);
        let after_fraction = e.glyphs().len();

        assert!(
            after_fraction > after_whole,
            "a half-pixel shift must become its own bitmap variant"
        );

        // An identical offset adds nothing at all.
        e.rasterize(&l, Point::new(20.5, 10.0), Color::WHITE);
        assert_eq!(e.glyphs().len(), after_fraction);
    }

    #[test]
    fn scale_factor_changes_bitmap_resolution_not_logical_size() {
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let m1 = e.measure("Retina", &s, TextConstraints::UNBOUNDED);
        let l1 = e.layout("Retina", &s, TextConstraints::UNBOUNDED);
        let r1 = e.rasterize(&l1, Point::ZERO, Color::WHITE);
        let height_1x = r1.bounds().unwrap().size.height;

        e.set_scale_factor(2.0);
        let m2 = e.measure("Retina", &s, TextConstraints::UNBOUNDED);
        let l2 = e.layout("Retina", &s, TextConstraints::UNBOUNDED);
        let r2 = e.rasterize(&l2, Point::ZERO, Color::WHITE);

        assert_eq!(m1.size, m2.size, "the logical size must not change");
        // The logical box may differ slightly because of pixel rounding, but it
        // must never double.
        let height_2x = r2.bounds().unwrap().size.height;
        assert!((height_2x - height_1x).abs() < 2.0);
        // The bitmap in the atlas really is twice as large.
        let pixels_1x: u32 = r1
            .glyphs
            .iter()
            .map(|g| e.glyphs().image(g.image).map_or(0, |i| i.rect.height))
            .max()
            .unwrap_or(0);
        let pixels_2x: u32 = r2
            .glyphs
            .iter()
            .map(|g| e.glyphs().image(g.image).map_or(0, |i| i.rect.height))
            .max()
            .unwrap_or(0);
        assert!(pixels_2x > pixels_1x, "{pixels_1x} vs {pixels_2x}");
    }

    #[test]
    fn zoomed_text_gets_more_pixels_in_the_same_place() {
        let mut e = TextEngine::bundled_only();
        let layout = e.layout("Hi", &TextStyle::new(), TextConstraints::UNBOUNDED);
        let plain = e.rasterize(&layout, Point::ZERO, Color::WHITE);
        let large = e.zoomed(4.0, |e| e.rasterize(&layout, Point::ZERO, Color::WHITE));
        let (a, b) = (plain.glyphs[0], large.glyphs[0]);
        assert_ne!(a.image, b.image, "a bitmap of its own");
        assert!((a.bounds.origin.x - b.bounds.origin.x).abs() <= 1.0);
        assert!((a.bounds.size.height - b.bounds.size.height).abs() <= 2.0);
        // The zoom ends with the closure.
        assert_eq!(e.rasterize(&layout, Point::ZERO, Color::WHITE), plain);
    }

    #[test]
    fn nonsense_scale_factor_is_ignored() {
        let mut e = engine();
        e.set_scale_factor(0.0);
        assert_eq!(e.scale_factor(), 1.0);
        e.set_scale_factor(f32::NAN);
        assert_eq!(e.scale_factor(), 1.0);
        e.set_scale_factor(3.0);
        assert_eq!(e.scale_factor(), 3.0);
    }

    #[test]
    fn marked_layout_and_plain_layout_produce_the_same_shape() {
        // Marks are a *color* decision, never a shaping decision: the glyph
        // count, the measurement, and therefore the layout box must be
        // identical with and without them, or a highlight would move text.
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let text = "Open File";
        let plain = e.layout(text, &s, TextConstraints::UNBOUNDED);
        let marked = e.layout_marked(
            text,
            &s,
            TextConstraints::UNBOUNDED,
            &[(0..4, 1u32)], // "Open", byte range
        );
        assert_eq!(plain.glyph_count(), marked.glyph_count());
        assert_eq!(plain.measure().content_size, marked.measure().content_size);
    }

    #[test]
    fn rasterize_runs_groups_by_metadata() {
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let l = e.layout_marked(
            "Open File",
            &s,
            TextConstraints::UNBOUNDED,
            &[(0..4, 1u32)], // "Open" marked, " File" unmarked (metadata 0)
        );

        let base = Color::WHITE;
        let mark = Color::hex(0x0A84FF);
        let runs = e.rasterize_runs(&l, Point::ZERO, &[base, mark]);

        // Two colors → two runs, in draw order: the marked "Open" comes first
        // in the text, so its run leads.
        assert_eq!(runs.len(), 2, "one mark + one base color");
        assert_eq!(runs[0].color, mark);
        assert_eq!(runs[1].color, base);

        // Every glyph drawn by the single-run path is drawn somewhere here:
        // the total is conserved across the split.
        let total: usize = runs.iter().map(|r| r.len()).sum();
        let single = e.rasterize(&l, Point::ZERO, base);
        assert_eq!(total, single.len());

        // The run split lands on the marked/unmarked boundary: "Open" has 4
        // glyphs, " File" has 5 characters but the space has no pixels, so 4
        // glyphs are drawn.
        assert_eq!(runs[0].len(), 4);
        assert_eq!(runs[1].len(), 4);
    }

    #[test]
    fn metadata_outside_the_color_table_falls_back_to_base() {
        // A forgotten mark must never panic or drop glyphs: out-of-range
        // metadata is the base color, and the glyph survives.
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let l = e.layout_marked("Ab", &s, TextConstraints::UNBOUNDED, &[(0..1, 7u32)]);
        let runs = e.rasterize_runs(&l, Point::ZERO, &[Color::WHITE]);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].color, Color::WHITE);
        assert_eq!(runs[0].len(), 2, "both glyphs are still drawn");
    }

    #[test]
    fn without_marks_rasterize_runs_yields_a_single_run() {
        // The degenerate case is the common case: an unmarked layout rasterizes
        // into exactly one run in the base color — the same shape `rasterize`
        // produces, just wrapped in a vec.
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let l = e.layout("Open File", &s, TextConstraints::UNBOUNDED);
        let runs = e.rasterize_runs(&l, Point::ZERO, &[Color::WHITE, Color::hex(0xFF0000)]);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].color, Color::WHITE);
    }

    #[test]
    fn empty_color_table_produces_nothing() {
        // `rasterize_runs` without a color table has nothing to draw with; the
        // contract is an empty vec rather than a panic.
        let mut e = engine();
        let s = TextStyle::new().size(15.0);
        let l = e.layout("x", &s, TextConstraints::UNBOUNDED);
        assert!(e.rasterize_runs(&l, Point::ZERO, &[]).is_empty());
    }

    #[test]
    fn draw_pushes_one_command_per_piece_of_text() {
        let mut e = engine();
        let mut scene = Scene::new(Color::BLACK);
        let m = e.draw(
            &mut scene,
            "Title",
            &TextStyle::new().size(22.0),
            TextConstraints::UNBOUNDED,
            Point::new(24.0, 24.0),
            Color::WHITE,
        );
        assert_eq!(scene.len(), 1);
        assert!(m.width() > 0.0);

        // Empty text produces no command at all.
        e.draw(
            &mut scene,
            "   ",
            &TextStyle::new(),
            TextConstraints::UNBOUNDED,
            Point::ZERO,
            Color::WHITE,
        );
        assert_eq!(scene.len(), 1, "spaces alone have no pixels");
    }

    #[test]
    fn measure_line_is_always_one_line() {
        let mut e = engine();
        let size = e.measure_line(
            "A very long line that must never be broken",
            &TextStyle::new().size(13.0),
        );
        assert!(size.width > 100.0);
        assert!(size.height < 30.0);
    }

    #[test]
    fn newline_produces_two_lines() {
        let mut e = engine();
        let m = e.measure(
            "row one\nrow two",
            &TextStyle::new().size(13.0),
            TextConstraints::UNBOUNDED,
        );
        assert_eq!(m.line_count, 2);
    }

    #[test]
    fn line_metrics_are_ordered_top_to_bottom() {
        let mut e = engine();
        let l = e.layout(
            "one\ntwo\nthree",
            &TextStyle::new().size(13.0),
            TextConstraints::UNBOUNDED,
        );
        let row = l.lines();
        assert_eq!(row.len(), 3);
        for pair in row.windows(2) {
            assert!(pair[1].top > pair[0].top);
            assert!(pair[1].baseline > pair[0].baseline);
        }
        assert!(!row[0].rtl);
    }

    #[test]
    fn clear_caches_empties_everything() {
        let mut e = engine();
        let l = e.layout("Clean", &TextStyle::new(), TextConstraints::UNBOUNDED);
        e.rasterize(&l, Point::ZERO, Color::WHITE);
        e.measure("Clean", &TextStyle::new(), TextConstraints::UNBOUNDED);
        assert!(e.measure_cache_len() > 0 && !e.glyphs().is_empty());
        e.clear_caches();
        assert_eq!(e.measure_cache_len(), 0);
        assert!(e.glyphs().is_empty());
    }

    #[test]
    fn bundled_font_is_used_by_default() {
        let e = engine();
        assert!(e.ui_family().is_some_and(|f| f.contains("Inter")));
    }

    #[test]
    fn plain_text_atlas_uses_the_mask_format() {
        let mut e = engine();
        let l = e.layout(
            "W",
            &TextStyle::new().size(30.0),
            TextConstraints::UNBOUNDED,
        );
        let run = e.rasterize(&l, Point::ZERO, Color::WHITE);
        let id = run.glyphs[0].image;
        assert_eq!(e.glyphs().image(id).unwrap().format, AtlasFormat::Mask);
        assert_eq!(e.glyphs().mask_atlas().format(), AtlasFormat::Mask);
    }

    #[test]
    fn a_small_capped_atlas_keeps_drawing_text_as_sizes_come_and_go() {
        use silka_paint::{GlyphFormat, GlyphSource};

        let mut e = engine();
        *e.glyphs_mut() = GlyphCache::with_sizes(128, 32).with_max_sizes(128, 32);

        // A text that changes size every "frame" (a window being zoomed): each
        // size is a fresh set of bitmaps, the previous sizes are never drawn
        // again, and together they are far more than 128² can hold.
        let text = "Quick brown fox";
        let mut last = None;
        for step in 0..40 {
            let size = 11.0 + step as f32 * 0.25;
            let l = e.layout(
                text,
                &TextStyle::new().size(size),
                TextConstraints::UNBOUNDED,
            );
            last = Some(e.rasterize(&l, Point::ZERO, Color::WHITE));
            // The renderer's upload step: one per format per drawn frame.
            e.take_dirty(GlyphFormat::Mask);
            e.take_dirty(GlyphFormat::Color);
        }

        assert_eq!(e.atlas_size(GlyphFormat::Mask), 128, "the cap held");
        assert_eq!(
            e.glyphs().generation(),
            0,
            "no frame was wiped to make room"
        );
        assert!(e.glyphs().evictions() > 0, "the atlas had to evict");

        // The frame still showing resolves, and what the atlas holds at each
        // rect is real coverage, not a neighbour's pixels. A frame may lose a
        // glyph or two at the very end: by 20pt the last two drawn frames
        // (kept safe on purpose) plus the new one are about as large as the
        // 128² atlas itself, so the cap — not fragmentation — is what is left.
        let last = last.unwrap();
        assert!(last.glyphs.len() >= 8, "{} glyphs", last.glyphs.len());
        let side = e.atlas_size(GlyphFormat::Mask) as usize;
        for g in &last.glyphs {
            let place = e.placement(g.image).expect("a glyph of the last frame");
            let r = place.region;
            let inked = (r.y..r.y + r.height)
                .flat_map(|y| (r.x..r.x + r.width).map(move |x| (x, y)))
                .any(|(x, y)| {
                    e.atlas_pixels(GlyphFormat::Mask)[y as usize * side + x as usize] > 0
                });
            assert!(inked, "glyph at {r:?} is blank");
        }
    }
}
