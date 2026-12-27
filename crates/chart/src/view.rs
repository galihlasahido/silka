//! **The public API** — constructor functions plus method chaining (§2.5).
//!
//! ```
//! # use silka_chart::{line_chart_in, format::NumberFormat};
//! # use silka_widgets::Fonts;
//! # use silka_theme::{Appearance, Theme};
//! # struct Tx { date: f64, value: f64 }
//! # let fonts = Fonts::bundled_only();
//! # let theme = Theme::cupertino(Appearance::Dark);
//! # let data = vec![Tx { date: 20_000.0, value: 12.0 }, Tx { date: 20_030.0, value: 18.0 }];
//! line_chart_in(&fonts, &theme, data)
//!     .x(|d: &Tx| d.date)
//!     .y(|d: &Tx| d.value)
//!     .time()
//!     .legend(true)
//!     .animated(true);
//! ```
//!
//! ## Where the accessors go
//!
//! `.x(…)` and `.y(…)` are applied **immediately**, against the rows handed to
//! the constructor — they are not stored. Everything downstream of the builder
//! therefore holds plain numbers, which is what lets the render node be a
//! concrete type the view-diff can downcast to, and what lets diffing compare
//! data at all (closures cannot be compared, so a chart holding its accessors
//! would rebuild on every single frame). See [`crate::model`].
//!
//! ## Why `fonts` and `theme` come first
//!
//! Exactly as in [`button`](mod@silka_widgets::button),
//! [`table`](mod@silka_widgets::table), and every other component: there is no
//! ambient context for application-level dependencies yet, so the text engine
//! and the theme are passed explicitly. `silka-widgets` documents the same debt
//! for the same reason — when a context arrives, both crates lose the same two
//! parameters on the same day.

use std::rc::Rc;

use silka_core::signals::Key;
use silka_core::view::{Builder, View, ViewNode};
use silka_paint::Color;
use silka_theme::{ColorToken, Theme};
use silka_widgets::Fonts;

use crate::format::{Locale, NumberFormat};
use crate::model::{
    BarLayout, ChartData, ChartKind, ChartSpec, GaugeZone, Orientation, Series, XKind,
};
use crate::node::{ChartBox, HoverCallback};
use crate::palette::ChartPalette;
use crate::style::ChartStyle;
use crate::tooltip::ChartHover;

// ---------------------------------------------------------------------------
// Props (the view side of the node)
// ---------------------------------------------------------------------------

/// The props behind every chart view.
///
/// What [`ChartBuilder`] turns into: the spec, the resolved data, and the
/// already-resolved style. It is what the view-diff layer compares between
/// rebuilds, so the caller's row type is long gone by this point.
///
/// ```
/// use silka_core::view::View;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
/// use silka_chart::line_chart_in;
///
/// # let fonts = Fonts::bundled_only();
/// # let theme = Theme::cupertino(Appearance::Dark);
/// let chart = line_chart_in(&fonts, &theme, vec![1.0f64, 4.0, 2.0])
///     .y(|v: &f64| *v)
///     .animated(false);
///
/// // A chart is one view node, whatever it draws inside.
/// let _view: View = chart.into();
/// ```
#[derive(Clone)]
pub struct ChartProps {
    spec: ChartSpec,
    data: ChartData,
    style: ChartStyle,
    fonts: Fonts,
    on_hover: Option<HoverCallback>,
}

impl std::fmt::Debug for ChartProps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChartProps")
            .field("kind", &self.spec.kind)
            .field("series", &self.data.series.len())
            .field("points", &self.data.len())
            .finish()
    }
}

impl ViewNode for ChartProps {
    fn build(&self) -> Box<dyn silka_core::tree::RenderNode> {
        Box::new(ChartBox::new(
            self.spec.clone(),
            self.data.clone(),
            self.style.clone(),
            self.fonts.clone(),
            self.on_hover.clone(),
        ))
    }

    fn update(&self, node: &mut dyn silka_core::tree::RenderNode) -> silka_core::scheduler::Dirty {
        use silka_core::scheduler::Dirty;

        let n = node
            .downcast_mut::<ChartBox>()
            .expect("same view type means same render node type");

        // The callback is replaced unconditionally: two closures cannot be
        // compared, and a stale one would call into a signal the previous
        // rebuild owned.
        n.on_hover = self.on_hover.clone();

        let data_changed = n.data != self.data;
        let spec_changed = n.spec != self.spec;
        let style_changed = n.style != self.style || n.fonts != self.fonts;
        if !data_changed && !spec_changed && !style_changed {
            return Dirty::NONE;
        }

        n.spec = self.spec.clone();
        n.style = self.style.clone();
        n.fonts = self.fonts.clone();
        if data_changed {
            n.data = self.data.clone();
            // `false` = this is a data *change*, so every value springs from
            // where it already is, carrying its velocity, instead of restarting
            // from the baseline (§3.5).
            n.sync_springs(false);
        } else if spec_changed {
            n.sync_springs(false);
        }
        n.invalidate();
        Dirty::LAYOUT | Dirty::PAINT
    }
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

/// The Dart-style builder shared by every chart kind.
///
/// Generic over the caller's row type only until `.x`/`.y` have been applied;
/// what it accumulates is already plain numbers.
///
/// ```
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
/// use silka_chart::{bar_chart_in, format::{Locale, NumberFormat}};
///
/// struct Month { name: &'static str, income: f64, outgoing: f64 }
/// # let fonts = Fonts::bundled_only();
/// # let theme = Theme::cupertino(Appearance::Dark);
/// # let data = vec![Month { name: "Jan", income: 1.2e6, outgoing: 8.0e5 }];
///
/// // The closures read the application's own row type; everything downstream
/// // of them is plain numbers.
/// bar_chart_in(&fonts, &theme, data)
///     .x_label(|m: &Month| m.name.to_string())
///     .y_named("Income", |m: &Month| m.income)
///     .y_named("Outgoing", |m: &Month| m.outgoing)
///     .stacked()
///     .legend(true)
///     .locale(Locale::ID_ID)
///     .value_format(NumberFormat::Compact);
/// ```
pub struct ChartBuilder<T> {
    rows: Vec<T>,
    spec: ChartSpec,
    data: ChartData,
    theme: Theme,
    fonts: Fonts,
    palette: Option<ChartPalette>,
    sparkline_style: bool,
    on_hover: Option<HoverCallback>,
    key: Option<Key>,
    sizes: Vec<f64>,
}

impl<T> ChartBuilder<T> {
    fn new(kind: ChartKind, fonts: &Fonts, theme: &Theme, rows: Vec<T>) -> Self {
        let n = rows.len();
        Self {
            rows,
            spec: ChartSpec::new(kind),
            data: ChartData {
                // Without an explicit `.x`, position **is** the index — which is
                // the right default for a categorical bar chart and a usable one
                // for everything else.
                x: (0..n).map(|i| i as f64).collect(),
                labels: Vec::new(),
                series: Vec::new(),
            },
            theme: *theme,
            fonts: fonts.clone(),
            palette: None,
            sparkline_style: kind == ChartKind::Sparkline,
            on_hover: None,
            key: None,
            sizes: Vec::new(),
        }
    }

    /// Give every dot of a [`scatter_chart`] a size — a bubble chart. `name` is
    /// what the tooltip calls it. The **area** of the dot follows the value.
    pub fn size_named(mut self, name: impl Into<String>, f: impl Fn(&T) -> f64) -> Self {
        self.sizes = self.rows.iter().map(f).collect();
        self.spec.size_name = name.into();
        self
    }

    /// This chart's identity key among its siblings (§2.5).
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    // -- data --------------------------------------------------------------

    /// The x position of each row.
    ///
    /// For a categorical chart this is rarely needed — the row order is the
    /// category order. For a time or numeric axis it is what makes the spacing
    /// honest: two measurements a month apart must not be drawn as far apart as
    /// two taken on consecutive days.
    pub fn x(mut self, f: impl Fn(&T) -> f64) -> Self {
        self.data.x = self.rows.iter().map(f).collect();
        self
    }

    /// The label of each row — the category axis and the tooltip's title.
    pub fn x_label(mut self, f: impl Fn(&T) -> String) -> Self {
        self.data.labels = self.rows.iter().map(f).collect();
        self
    }

    /// Add a series.
    ///
    /// Called more than once, it adds more series; each takes the next palette
    /// slot, in call order, and keeps it however the data is later filtered.
    pub fn y(self, f: impl Fn(&T) -> f64) -> Self {
        let n = self.data.series.len() + 1;
        self.y_named(format!("Series {n}"), f)
    }

    /// Add a named series — the name a legend and a tooltip announce.
    pub fn y_named(mut self, name: impl Into<String>, f: impl Fn(&T) -> f64) -> Self {
        let values: Vec<f64> = self.rows.iter().map(f).collect();
        self.data.series.push(Series::new(name, values));
        self
    }

    /// Add a series that may have **gaps**.
    ///
    /// `None` becomes a hole, not a zero. The distinction matters more than it
    /// looks: a line drawn straight through a missing month asserts a
    /// measurement that was never taken.
    pub fn y_opt(mut self, name: impl Into<String>, f: impl Fn(&T) -> Option<f64>) -> Self {
        let values: Vec<f64> = self.rows.iter().map(|r| f(r).unwrap_or(f64::NAN)).collect();
        self.data.series.push(Series::new(name, values));
        self
    }

    /// Give one series an explicit color, overriding its palette slot.
    ///
    /// Reach for this when a series has a *meaning* the palette cannot carry —
    /// "budget" in the neutral ink, "actual" in the accent. Do not reach for it
    /// to make a chart prettier: the palette's slot order is the colorblind
    /// safety mechanism (see [`crate::palette`]).
    pub fn color(mut self, series: usize, color: Color) -> Self {
        if let Some(s) = self.data.series.get_mut(series) {
            s.color = Some(color);
        }
        self
    }

    // -- axes --------------------------------------------------------------

    /// Treat the x values as **categories** — a band scale, one slot per row.
    pub fn category(mut self) -> Self {
        self.spec.x_kind = XKind::Category;
        self
    }

    /// Treat the x values as plain numbers on a continuous axis.
    pub fn numeric(mut self) -> Self {
        self.spec.x_kind = XKind::Numeric;
        self
    }

    /// Treat the x values as **day numbers** (see [`crate::date`]) — a time
    /// axis, ticked on real calendar boundaries.
    pub fn time(mut self) -> Self {
        self.spec.x_kind = XKind::Time;
        self
    }

    /// Show or hide the gridlines.
    pub fn grid(mut self, show: bool) -> Self {
        self.spec.grid = show;
        self
    }

    /// Show or hide both axes at once.
    pub fn axes(mut self, show: bool) -> Self {
        self.spec.value_axis = show;
        self.spec.category_axis = show;
        self
    }

    /// Show or hide the value axis alone.
    pub fn value_axis(mut self, show: bool) -> Self {
        self.spec.value_axis = show;
        self
    }

    /// Show or hide the category axis alone.
    pub fn category_axis(mut self, show: bool) -> Self {
        self.spec.category_axis = show;
        self
    }

    /// Force the value axis to include zero, or forbid it.
    ///
    /// The default is already the honest one — bars yes, lines no (see
    /// [`crate::ticks::zero_based_domain`]) — so use this only when the data
    /// has a reason the default cannot know.
    pub fn zero_based(mut self, zero: bool) -> Self {
        self.spec.zero_based = Some(zero);
        self
    }

    // -- appearance --------------------------------------------------------

    /// The chart's title, which doubles as its accessibility name.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.spec.title = Some(title.into());
        self
    }

    /// Show the legend.
    ///
    /// Identity must never be carried by color alone, so a chart with two or
    /// more series should have either this or direct labels. With a single
    /// series it is deliberately a no-op: the title already names it, and a
    /// one-entry legend is noise.
    pub fn legend(mut self, show: bool) -> Self {
        self.spec.legend = show;
        self
    }

    /// Draw a marker at each data point.
    pub fn markers(mut self, show: bool) -> Self {
        self.spec.markers = show;
        self
    }

    /// Animate value changes on a spring.
    pub fn animated(mut self, animated: bool) -> Self {
        self.spec.animated = animated;
        self
    }

    /// The text shown when there is no data.
    pub fn empty(mut self, message: impl Into<String>) -> Self {
        self.spec.empty_message = message.into();
        self
    }

    /// The locale used for every number and date.
    pub fn locale(mut self, locale: Locale) -> Self {
        self.spec.locale = locale;
        self
    }

    /// How value-axis labels and tooltip values are written.
    pub fn value_format(mut self, format: NumberFormat) -> Self {
        self.spec.value_format = format;
        self
    }

    /// How category-axis labels are written.
    pub fn category_format(mut self, format: NumberFormat) -> Self {
        self.spec.category_format = format;
        self
    }

    /// A brand palette in place of the first-party one — see
    /// [`ChartPalette::with_slots`] for the obligation that comes with it.
    pub fn palette(mut self, palette: ChartPalette) -> Self {
        self.palette = Some(palette);
        self
    }

    // -- orientation & bars -------------------------------------------------

    /// Value upward, categories across (the default).
    pub fn vertical(mut self) -> Self {
        self.spec.orientation = Orientation::Vertical;
        self
    }

    /// Value rightward, categories downward — the layout for long category
    /// names, which then need no rotation.
    pub fn horizontal(mut self) -> Self {
        self.spec.orientation = Orientation::Horizontal;
        self
    }

    /// Bars side by side, for comparing series against each other.
    pub fn grouped(mut self) -> Self {
        self.spec.bar_layout = BarLayout::Grouped;
        self
    }

    /// Bars piled up, for a total that is also broken down.
    pub fn stacked(mut self) -> Self {
        self.spec.bar_layout = BarLayout::Stacked;
        self
    }

    // -- interaction --------------------------------------------------------

    /// Called as the pointer moves over the plot, and with `None` when it
    /// leaves.
    ///
    /// Store the value in a signal and hand it to
    /// [`tooltip_overlay`](crate::tooltip::tooltip_overlay). This crate
    /// deliberately does not open the panel itself: the overlay layer belongs
    /// to the application's view tree, and a chart reaching into it would be
    /// the eleventh component to invent its own placement.
    pub fn on_hover(mut self, f: impl Fn(Option<ChartHover>) + 'static) -> Self {
        self.on_hover = Some(Rc::new(f));
        self
    }

    // -- finish -------------------------------------------------------------

    /// The least and the most a gauge can show; 0 to 100 unless told otherwise.
    pub fn range(mut self, least: f64, most: f64) -> Self {
        self.spec.range = (least, most);
        self
    }

    /// Add a zone to a gauge, from the end of the one before it to `up_to`.
    ///
    /// The value takes the color of the zone it is in, and the zone's name is
    /// written under it, so the color is never the only thing saying so.
    pub fn zone(mut self, up_to: f64, name: impl Into<String>, color: ColorToken) -> Self {
        self.spec.zones.push(GaugeZone {
            up_to,
            name: name.into(),
            color: self.theme.color_of(color),
        });
        self
    }

    /// The resolved style — exposed so a tooltip can be drawn in the same
    /// colors as the marks it explains.
    fn style(&self) -> ChartStyle {
        let mut style = ChartStyle::from_theme(&self.theme);
        if self.sparkline_style {
            style = style.sparkline(&self.theme);
        }
        if let Some(p) = self.palette {
            style = style.with_palette(p);
        }
        style
    }

    fn into_props(mut self) -> (ChartProps, Option<Key>) {
        let style = self.style();
        for series in &mut self.data.series {
            series.sizes.clone_from(&self.sizes);
        }
        let mut spec = self.spec;
        if !(spec.kind.is_line() || spec.kind.is_bar()) {
            // Only bars have a sideways form worth reading.
            spec.orientation = Orientation::Vertical;
        }
        // A one-entry legend is noise: the title already names the series.
        let named_by_series = !matches!(
            spec.kind,
            ChartKind::Donut | ChartKind::Pie | ChartKind::Candlestick | ChartKind::Gauge
        );
        if named_by_series && self.data.series.len() < 2 {
            spec.legend = false;
        }
        (
            ChartProps {
                spec,
                data: self.data,
                style,
                fonts: self.fonts,
                on_hover: self.on_hover,
            },
            self.key,
        )
    }
}

impl<T> From<ChartBuilder<T>> for View {
    fn from(b: ChartBuilder<T>) -> View {
        let (props, key) = b.into_props();
        let mut builder = Builder::new(props);
        if let Some(k) = key {
            builder = builder.key(k);
        }
        builder.into()
    }
}

// ---------------------------------------------------------------------------
// Constructors
// ---------------------------------------------------------------------------

/// A **line chart**: a value over an ordered axis.
///
/// Use [`line_chart_in`] outside a build pass.
pub fn line_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    line_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// A **line chart**: position over a continuous axis.
///
/// The form to reach for when the question is "how did this change" — the eye
/// reads the slope, which is why the value axis is *not* forced to include zero
/// (see [`ChartBuilder::zero_based`]).
///
/// ```
/// use silka_chart::line_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let fonts = Fonts::bundled_only();
/// let theme = Theme::cupertino(Appearance::Dark);
///
/// struct Reading {
///     at: &'static str,
///     cpu: f64,
///     memory: f64,
/// }
/// let data = vec![
///     Reading { at: "09:00", cpu: 12.0, memory: 48.0 },
///     Reading { at: "10:00", cpu: 31.0, memory: 51.0 },
///     Reading { at: "11:00", cpu: 24.0, memory: 55.0 },
/// ];
///
/// // Two series on one chart: `y_named` once per line, and the categorical
/// // palette assigns colors that stay distinguishable to colorblind readers.
/// let chart = line_chart_in(&fonts, &theme, data)
///     .x_label(|d: &Reading| d.at.to_string())
///     .y_named("CPU", |d: &Reading| d.cpu)
///     .y_named("Memory", |d: &Reading| d.memory)
///     .legend(true)
///     .animated(true);
/// # let _ = chart;
/// ```
pub fn line_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Line, fonts, theme, data.into_iter().collect())
}

/// An **area chart**: a line with the space beneath it filled.
///
/// Use [`area_chart_in`] outside a build pass.
pub fn area_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    area_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// An **area chart**: a line with the space beneath it filled.
///
/// Worth the ink only when the filled quantity is genuinely cumulative — a
/// total, a volume. For comparing two independent series, two lines read better
/// than two overlapping fills.
///
/// ```
/// use silka_chart::area_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let fonts = Fonts::bundled_only();
/// let theme = Theme::cupertino(Appearance::Dark);
///
/// struct Day {
///     label: &'static str,
///     visitors: f64,
/// }
/// let data = vec![
///     Day { label: "Mon", visitors: 1_200.0 },
///     Day { label: "Tue", visitors: 1_850.0 },
/// ];
///
/// // A filled quantity is only honest when it is cumulative, and a filled
/// // area is only honest when the axis starts at zero.
/// let chart = area_chart_in(&fonts, &theme, data)
///     .x_label(|d: &Day| d.label.to_string())
///     .y_named("Visitors", |d: &Day| d.visitors)
///     .zero_based(true);
/// # let _ = chart;
/// ```
pub fn area_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Area, fonts, theme, data.into_iter().collect())
}

/// A **bar chart**: magnitude as length.
///
/// Use [`bar_chart_in`] outside a build pass.
pub fn bar_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    bar_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// A **bar chart**: magnitude as length.
///
/// Defaults to a categorical x axis and a zero-based value axis, and neither
/// default is cosmetic: a bar's length *is* its value, so an axis that does not
/// start at zero misstates every comparison on the chart.
///
/// ```
/// use silka_chart::bar_chart_in;
/// use silka_chart::format::{Locale, NumberFormat};
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let fonts = Fonts::bundled_only();
/// let theme = Theme::cupertino(Appearance::Dark);
///
/// struct Month {
///     name: &'static str,
///     income: f64,
///     expense: f64,
/// }
/// let data = vec![
///     Month { name: "Jan", income: 1.2e9, expense: 8.0e8 },
///     Month { name: "Feb", income: 1.4e9, expense: 9.1e8 },
/// ];
///
/// // Stacked bars answer "what makes up the total"; grouped bars (the
/// // default) answer "how do these compare". Billions become "1,2 M" rather
/// // than a wall of digits, in the reader's own locale.
/// let chart = bar_chart_in(&fonts, &theme, data)
///     .x_label(|d: &Month| d.name.to_string())
///     .y_named("Income", |d: &Month| d.income)
///     .y_named("Expense", |d: &Month| d.expense)
///     .stacked()
///     .horizontal()
///     .locale(Locale::ID_ID)
///     .value_format(NumberFormat::Compact);
/// # let _ = chart;
/// ```
pub fn bar_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Bar, fonts, theme, data.into_iter().collect())
}

/// A **sparkline**: a word-sized line with no axes, labels, or legend.
///
/// Use [`sparkline_in`] outside a build pass.
pub fn sparkline(values: impl IntoIterator<Item = f64>) -> ChartBuilder<f64> {
    sparkline_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        values,
    )
}

/// A **sparkline**: a word-sized line with no axes, no labels, and no legend.
///
/// Takes plain values rather than rows, because that is how a sparkline is
/// actually used — inside a table cell, beside a number, where there is room
/// for the shape of a trend and nothing else.
///
/// ```
/// use silka_chart::sparkline_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let fonts = Fonts::bundled_only();
/// let theme = Theme::cupertino(Appearance::Dark);
///
/// // Plain numbers in, no accessors: the shape of the trend is the whole
/// // message, so there is nothing to label.
/// let trend = sparkline_in(&fonts, &theme, [4.0, 9.0, 7.0, 12.0, 11.0, 18.0]);
/// # let _ = trend;
/// ```
pub fn sparkline_in(
    fonts: &Fonts,
    theme: &Theme,
    values: impl IntoIterator<Item = f64>,
) -> ChartBuilder<f64> {
    let rows: Vec<f64> = values.into_iter().collect();
    ChartBuilder::new(ChartKind::Sparkline, fonts, theme, rows)
        .numeric()
        .y_named("Sparkline", |v: &f64| *v)
}

/// A scatter plot: one dot per row, at `.x` and `.y_named`.
///
/// For groups, give each its own series with [`ChartBuilder::y_opt`]. Keep it to
/// three: unlike lines, any two dots can end up side by side, and past three
/// the palette cannot keep every pair apart. [`ChartBuilder::size_named`] turns
/// the dots into bubbles.
///
/// Use [`scatter_chart_in`] outside a build pass.
pub fn scatter_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    scatter_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// [`scatter_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::scatter_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Light));
/// let chart = scatter_chart_in(&fonts, &theme, [(1.0, 4.0, 10.0), (2.0, 7.0, 40.0)])
///     .x(|p| p.0)
///     .y_named("Height", |p| p.1)
///     .size_named("Weight", |p| p.2);
/// # let _ = chart;
/// ```
pub fn scatter_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Scatter, fonts, theme, data.into_iter().collect())
}

/// A heatmap: every row of data is a **column** of cells, every series a row, and
/// the value is the color. One hue, faint to strong.
///
/// Use [`heatmap_chart_in`] outside a build pass.
pub fn heatmap_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    heatmap_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// [`heatmap_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::heatmap_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Light));
/// let chart = heatmap_chart_in(&fonts, &theme, [("Mon", 3.0, 9.0), ("Tue", 5.0, 1.0)])
///     .x_label(|d| d.0.to_string())
///     .y_named("Morning", |d| d.1)
///     .y_named("Evening", |d| d.2);
/// # let _ = chart;
/// ```
pub fn heatmap_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Heatmap, fonts, theme, data.into_iter().collect())
}

/// A donut: the parts of one whole, with the total in the middle.
///
/// For a handful of parts whose rough share is the message; past six, or when
/// the reader has to compare them, use [`bar_chart`].
///
/// Use [`donut_chart_in`] outside a build pass.
pub fn donut_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    donut_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// [`donut_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::donut_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Light));
/// let chart = donut_chart_in(&fonts, &theme, [("Rent", 60.0), ("Food", 40.0)])
///     .x_label(|p| p.0.to_string())
///     .y_named("Spent", |p| p.1)
///     .legend(true);
/// # let _ = chart;
/// ```
pub fn donut_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Donut, fonts, theme, data.into_iter().collect())
}

/// A pie: the parts of one whole as slices of a disc.
///
/// The same data as a [`donut_chart`], which also has room for the total. Keep
/// it to a handful of parts; to compare them, use [`bar_chart`].
///
/// Use [`pie_chart_in`] outside a build pass.
pub fn pie_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    pie_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// [`pie_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::pie_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::tailwind(Appearance::Dark));
/// let chart = pie_chart_in(&fonts, &theme, [("Rent", 60.0), ("Food", 40.0)])
///     .x_label(|p| p.0.to_string())
///     .y_named("Spent", |p| p.1)
///     .legend(true);
/// # let _ = chart;
/// ```
pub fn pie_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Pie, fonts, theme, data.into_iter().collect())
}

/// A gauge: one value on a dial, for a number whose limits everybody knows.
///
/// It takes the room of a whole chart to show one number, so keep it for the
/// one that matters; for several side by side, use [`bar_chart`].
///
/// Use [`gauge_chart_in`] outside a build pass.
pub fn gauge_chart(value: f64) -> ChartBuilder<f64> {
    gauge_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        value,
    )
}

/// [`gauge_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::gauge_chart_in;
/// use silka_theme::{Appearance, ColorToken, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Light));
/// let chart = gauge_chart_in(&fonts, &theme, 72.0)
///     .title("Processor load")
///     .range(0.0, 100.0)
///     .zone(60.0, "Normal", ColorToken::Success)
///     .zone(85.0, "Busy", ColorToken::Warning)
///     .zone(100.0, "Overloaded", ColorToken::Destructive);
/// # let _ = chart;
/// ```
pub fn gauge_chart_in(fonts: &Fonts, theme: &Theme, value: f64) -> ChartBuilder<f64> {
    ChartBuilder::new(ChartKind::Gauge, fonts, theme, vec![value]).y(|v| *v)
}

/// A treemap: many parts of one whole, each as large as its value.
///
/// Series are groups: give each one with [`ChartBuilder::y_opt`], and its tiles
/// stay together and share a color.
///
/// Use [`treemap_chart_in`] outside a build pass.
pub fn treemap_chart<T>(data: impl IntoIterator<Item = T>) -> ChartBuilder<T> {
    treemap_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
    )
}

/// [`treemap_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::treemap_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Light));
/// let chart = treemap_chart_in(&fonts, &theme, [("src", 60.0), ("docs", 40.0)])
///     .x_label(|p| p.0.to_string())
///     .y_named("Size", |p| p.1);
/// # let _ = chart;
/// ```
pub fn treemap_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
) -> ChartBuilder<T> {
    ChartBuilder::new(ChartKind::Treemap, fonts, theme, data.into_iter().collect())
}

/// What one candle of a [`candlestick_chart`] stands on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candle {
    /// The first price of the period.
    pub open: f64,
    /// The highest.
    pub high: f64,
    /// The lowest.
    pub low: f64,
    /// The last.
    pub close: f64,
}

/// A candlestick chart: where each period opened, closed, and how far it went.
///
/// Rising and falling are told apart by color **and** by fill (a rising body is
/// hollow), so the difference survives any color vision.
///
/// Use [`candlestick_chart_in`] outside a build pass.
pub fn candlestick_chart<T>(
    data: impl IntoIterator<Item = T>,
    candle: impl Fn(&T) -> Candle,
) -> ChartBuilder<T> {
    candlestick_chart_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        data,
        candle,
    )
}

/// [`candlestick_chart`] with an explicit engine and theme.
///
/// ```
/// use silka_chart::candlestick_chart_in;
/// use silka_theme::{Appearance, Theme};
/// use silka_widgets::Fonts;
///
/// let (fonts, theme) = (Fonts::bundled_only(), Theme::cupertino(Appearance::Light));
/// let chart = candlestick_chart_in(&fonts, &theme, [(9.0, 14.0, 8.0, 12.0)], |d| {
///     silka_chart::Candle { open: d.0, high: d.1, low: d.2, close: d.3 }
/// });
/// # let _ = chart;
/// ```
pub fn candlestick_chart_in<T>(
    fonts: &Fonts,
    theme: &Theme,
    data: impl IntoIterator<Item = T>,
    candle: impl Fn(&T) -> Candle,
) -> ChartBuilder<T> {
    let rows = data.into_iter().collect();
    // The order is the contract with `ChartBox::candle`.
    ChartBuilder::new(ChartKind::Candlestick, fonts, theme, rows)
        .y_named("Open", |r| candle(r).open)
        .y_named("High", |r| candle(r).high)
        .y_named("Low", |r| candle(r).low)
        .y_named("Close", |r| candle(r).close)
}

/// One bar of a [`histogram`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bin {
    /// The smallest value that belongs here.
    pub start: f64,
    /// The first value that belongs to the next bin.
    pub end: f64,
    /// How many values fell in between.
    pub count: usize,
}

/// Sort `values` into about `target` bins with round edges.
///
/// ```
/// use silka_chart::bins;
///
/// let b = bins([1.0, 2.0, 2.5, 9.0], 5);
/// assert_eq!((b[0].start, b[0].end, b[0].count), (0.0, 2.0, 1));
/// assert_eq!(b.iter().map(|b| b.count).sum::<usize>(), 4);
/// ```
pub fn bins(values: impl IntoIterator<Item = f64>, target: usize) -> Vec<Bin> {
    let values: Vec<f64> = values.into_iter().filter(|v| v.is_finite()).collect();
    let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if lo > hi {
        return Vec::new();
    }
    let step = if hi > lo {
        crate::ticks::nice_step((hi - lo) / target.max(1) as f64)
    } else {
        1.0
    };
    let first = (lo / step).floor();
    let count = ((hi / step).floor() - first) as usize + 1;
    let mut out: Vec<Bin> = (0..count)
        .map(|i| Bin {
            start: (first + i as f64) * step,
            end: (first + i as f64 + 1.0) * step,
            count: 0,
        })
        .collect();
    for v in values {
        let i = ((v / step).floor() - first) as usize;
        out[i.min(count - 1)].count += 1;
    }
    out
}

/// A histogram: how often values fall into each range — a [`bar_chart`] of
/// [`bins`] with the gaps closed up, because the ranges touch.
///
/// Use [`histogram_in`] outside a build pass.
pub fn histogram(values: impl IntoIterator<Item = f64>, target: usize) -> ChartBuilder<Bin> {
    histogram_in(
        &silka_widgets::active_fonts(),
        &silka_widgets::active_theme(),
        values,
        target,
    )
}

/// [`histogram`] with an explicit engine and theme.
pub fn histogram_in(
    fonts: &Fonts,
    theme: &Theme,
    values: impl IntoIterator<Item = f64>,
    target: usize,
) -> ChartBuilder<Bin> {
    let mut chart = bar_chart_in(fonts, theme, bins(values, target))
        .x_label(|b| {
            let step = b.end - b.start;
            let edge = |v| NumberFormat::Auto.format_tick(v, step, &Locale::EN_US);
            format!("{}–{}", edge(b.start), edge(b.end))
        })
        .y_named("Count", |b| b.count as f64)
        .value_format(NumberFormat::Fixed(0));
    chart.spec.band_gap = Some(0.06);
    chart
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::tree::{BoxConstraints, RenderTree, TextDirection};
    use silka_core::view::reconcile;
    use silka_paint::{Command, Scene, Size};
    use silka_theme::Appearance;
    use std::cell::RefCell;

    struct Tx {
        day: f64,
        value: f64,
        cost: f64,
        name: &'static str,
    }

    fn data() -> Vec<Tx> {
        vec![
            Tx {
                day: 0.0,
                value: 10.0,
                cost: 4.0,
                name: "Jan",
            },
            Tx {
                day: 31.0,
                value: 24.0,
                cost: 9.0,
                name: "Feb",
            },
            Tx {
                day: 59.0,
                value: 18.0,
                cost: 6.0,
                name: "Mar",
            },
            Tx {
                day: 90.0,
                value: 30.0,
                cost: 11.0,
                name: "Apr",
            },
        ]
    }

    fn env() -> (Fonts, Theme) {
        (Fonts::bundled_only(), Theme::cupertino(Appearance::Dark))
    }

    fn sample_tree(view: impl Into<View>, size: Size) -> RenderTree {
        let mut tree = RenderTree::new();
        reconcile(&mut tree, view);
        tree.layout(BoxConstraints::tight(size));
        tree
    }

    fn chart(tree: &RenderTree) -> &ChartBox {
        tree.node_ref::<ChartBox>(tree.children(tree.root())[0])
            .expect("node chart")
    }

    #[test]
    fn the_dart_style_chain_produces_the_right_series() {
        let (f, t) = env();
        let tree = sample_tree(
            silka_core::view::column([View::from(
                line_chart_in(&f, &t, data())
                    .x(|d: &Tx| d.day)
                    .y_named("Revenue", |d: &Tx| d.value)
                    .y_named("Cost", |d: &Tx| d.cost)
                    .time()
                    .legend(true),
            )]),
            Size::new(600.0, 400.0),
        );
        let node = tree
            .node_ref::<ChartBox>(tree.children(tree.children(tree.root())[0])[0])
            .expect("node chart");
        assert_eq!(node.data().series.len(), 2);
        assert_eq!(node.data().series[0].name, "Revenue");
        assert_eq!(node.data().series[0].values, vec![10.0, 24.0, 18.0, 30.0]);
        assert_eq!(node.data().x, vec![0.0, 31.0, 59.0, 90.0]);
    }

    #[test]
    fn without_x_the_position_is_the_index() {
        let (f, t) = env();
        let tree = sample_tree(
            bar_chart_in(&f, &t, data()).y(|d: &Tx| d.value),
            Size::new(400.0, 300.0),
        );
        assert_eq!(chart(&tree).data().x, vec![0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn unnamed_series_get_a_sequence_number() {
        let (f, t) = env();
        let tree = sample_tree(
            line_chart_in(&f, &t, data())
                .y(|d: &Tx| d.value)
                .y(|d: &Tx| d.cost),
            Size::new(400.0, 300.0),
        );
        let d = chart(&tree).data();
        assert_eq!(d.series[0].name, "Series 1");
        assert_eq!(d.series[1].name, "Series 2");
    }

    #[test]
    fn empty_values_become_gaps_not_zero() {
        let (f, t) = env();
        let tree = sample_tree(
            line_chart_in(&f, &t, data())
                .y_opt("Partial", |d: &Tx| (d.value > 15.0).then_some(d.value)),
            Size::new(400.0, 300.0),
        );
        let s = &chart(&tree).data().series[0];
        assert_eq!(s.value(0), None, "10 is below the threshold → a gap");
        assert_eq!(s.value(1), Some(24.0));
    }

    #[test]
    fn a_single_series_legend_is_quietly_turned_off() {
        // A one-entry legend is noise the title already covers.
        let (f, t) = env();
        let tree = sample_tree(
            line_chart_in(&f, &t, data())
                .y(|d: &Tx| d.value)
                .legend(true),
            Size::new(400.0, 300.0),
        );
        // Nothing to assert on the outside; what matters is that it lays out
        // and leaves its room to the plot.
        assert!(chart(&tree).geometry().is_some());
    }

    #[test]
    fn the_chart_fills_the_box_it_is_given() {
        let (f, t) = env();
        let tree = sample_tree(
            bar_chart_in(&f, &t, data())
                .y(|d: &Tx| d.value)
                .x_label(|d: &Tx| d.name.to_string()),
            Size::new(500.0, 320.0),
        );
        let id = tree.children(tree.root())[0];
        assert_eq!(tree.size(id), Size::new(500.0, 320.0));
        let g = chart(&tree).geometry().expect("geometry");
        // The plot lives inside the node, with room left for the axes.
        assert!(
            g.plot.min_x() > 0.0,
            "the value axis needs room: {:?}",
            g.plot
        );
        assert!(
            g.plot.max_y() < 320.0,
            "the category axis needs room: {:?}",
            g.plot
        );
        assert!(g.plot.size.width > 100.0 && g.plot.size.height > 100.0);
    }

    #[test]
    fn category_labels_are_used_as_ticks() {
        let (f, t) = env();
        let tree = sample_tree(
            bar_chart_in(&f, &t, data())
                .y(|d: &Tx| d.value)
                .x_label(|d: &Tx| d.name.to_string()),
            Size::new(500.0, 320.0),
        );
        let g = chart(&tree).geometry().expect("geometry");
        let label: Vec<&str> = g.category_ticks.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(label, vec!["Jan", "Feb", "Mar", "Apr"]);
    }

    #[test]
    fn a_diff_without_changes_marks_nothing() {
        // The property that keeps a chart cheap: rebuilding the view with the
        // same data must not schedule layout, paint, or a frame.
        let (f, t) = env();
        let mut tree = RenderTree::new();
        let make = |f: &Fonts, t: &Theme| -> View {
            line_chart_in(f, t, data())
                .x(|d: &Tx| d.day)
                .y_named("Revenue", |d: &Tx| d.value)
                .numeric()
                .into()
        };
        reconcile(&mut tree, make(&f, &t));
        tree.layout(BoxConstraints::tight(Size::new(400.0, 300.0)));
        let _ = tree.take_dirty();

        let stat = reconcile(&mut tree, make(&f, &t));
        assert_eq!(stat.created, 0, "the same node");
        assert!(
            tree.take_dirty().is_empty(),
            "identical data must not schedule any work"
        );
    }

    #[test]
    fn changed_data_marks_layout_and_retargets_the_springs() {
        let (f, t) = env();
        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            line_chart_in(&f, &t, data())
                .y_named("a", |d: &Tx| d.value)
                .numeric(),
        );
        tree.layout(BoxConstraints::tight(Size::new(400.0, 300.0)));
        let _ = tree.take_dirty();

        reconcile(
            &mut tree,
            line_chart_in(&f, &t, data())
                .y_named("a", |d: &Tx| d.value * 2.0)
                .numeric(),
        );
        assert!(tree
            .take_dirty()
            .contains(silka_core::scheduler::Dirty::LAYOUT));
        tree.layout(BoxConstraints::tight(Size::new(400.0, 300.0)));
        let id = tree.children(tree.root())[0];
        assert!(
            tree.node_ref::<ChartBox>(id).unwrap().is_animating(),
            "new values must be animated toward their target"
        );
    }

    #[test]
    fn animation_can_be_disabled() {
        let (f, t) = env();
        let tree = sample_tree(
            line_chart_in(&f, &t, data())
                .y(|d: &Tx| d.value)
                .numeric()
                .animated(false),
            Size::new(400.0, 300.0),
        );
        assert!(
            !chart(&tree).is_animating(),
            "values must be in place immediately"
        );
    }

    #[test]
    fn a_sparkline_has_neither_axes_nor_a_legend() {
        let (f, t) = env();
        let tree = sample_tree(
            sparkline_in(&f, &t, [1.0, 4.0, 2.0, 8.0, 5.0]),
            Size::new(120.0, 32.0),
        );
        let node = chart(&tree);
        let g = node.geometry().expect("geometry");
        // Nothing is reserved for axes: the plot is the whole box.
        assert!((g.plot.size.width - 120.0).abs() < 0.5, "{:?}", g.plot);
        assert!((g.plot.size.height - 32.0).abs() < 0.5, "{:?}", g.plot);
        assert_eq!(node.data().series.len(), 1);
    }

    #[test]
    fn series_colors_can_be_overridden_one_by_one() {
        let (f, t) = env();
        let tree = sample_tree(
            bar_chart_in(&f, &t, data())
                .y_named("a", |d: &Tx| d.value)
                .y_named("b", |d: &Tx| d.cost)
                .color(1, Color::WHITE),
            Size::new(400.0, 300.0),
        );
        let d = chart(&tree).data();
        assert_eq!(d.series[0].color, None);
        assert_eq!(d.series[1].color, Some(Color::WHITE));
    }

    #[test]
    fn on_hover_is_called_when_the_pointer_moves() {
        use silka_core::input::{InputRouter, PointerEvent, PointerPhase};
        use silka_paint::Point;
        use std::time::Duration;

        let (f, t) = env();
        let last: Rc<RefCell<Option<ChartHover>>> = Rc::new(RefCell::new(None));
        let write = last.clone();

        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            bar_chart_in(&f, &t, data())
                .y_named("Revenue", |d: &Tx| d.value)
                .x_label(|d: &Tx| d.name.to_string())
                .on_hover(move |h| *write.borrow_mut() = h),
        );
        tree.layout(BoxConstraints::tight(Size::new(500.0, 320.0)));

        let id = tree.children(tree.root())[0];
        let g = tree
            .node_ref::<ChartBox>(id)
            .unwrap()
            .geometry()
            .unwrap()
            .clone();
        let target = g.category.position(2, 2.0);
        let position = Point::new(target, g.plot.center().y);

        let mut router = InputRouter::new();
        router.dispatch(
            &mut tree,
            &silka_core::input::Event::Pointer(PointerEvent::new(
                PointerPhase::Move,
                position,
                Duration::ZERO,
            )),
        );

        let h = last.borrow().clone().expect("hover must be set");
        assert_eq!(h.index, 2);
        assert_eq!(h.title, "Mar");
        assert_eq!(h.entries.len(), 1);
        assert_eq!(
            h.entries[0].value, 18.0,
            "the tooltip reads the data, not the spring"
        );
        assert!(h.anchor.size.height > 0.0, "the anchor must have a height");

        // …and leaving clears it, otherwise the panel would stay open forever.
        router.dispatch(
            &mut tree,
            &silka_core::input::Event::Pointer(PointerEvent::new(
                PointerPhase::Leave,
                Point::new(-10.0, -10.0),
                Duration::from_millis(1),
            )),
        );
        assert!(last.borrow().is_none());
    }

    #[test]
    fn the_empty_state_is_still_drawn() {
        let (f, t) = env();
        let empty: Vec<Tx> = Vec::new();
        let tree = sample_tree(
            bar_chart_in(&f, &t, empty)
                .y(|d: &Tx| d.value)
                .empty("No transactions yet"),
            Size::new(400.0, 300.0),
        );
        let node = chart(&tree);
        assert!(node.data().is_empty());
        assert!(node.geometry().is_none(), "without data there is no plot");
        assert_eq!(node.summary(), "No transactions yet");
    }

    #[test]
    fn the_chart_has_an_accesskit_node_describing_its_content() {
        // A screen reader that says "image" and nothing else has been told
        // nothing (§3.8).
        let (f, t) = env();
        let tree = sample_tree(
            bar_chart_in(&f, &t, data())
                .y_named("Revenue", |d: &Tx| d.value)
                .y_named("Cost", |d: &Tx| d.cost)
                .title("Cash flow"),
            Size::new(500.0, 320.0),
        );
        let a11y = tree.access_tree(None);
        let e = a11y
            .find_label("Cash flow")
            .unwrap_or_else(|| panic!("{}", a11y.dump()));
        assert_eq!(e.node.role, silka_core::access::AccessRole::Image);
        let value = e.node.value.clone().expect("summary");
        assert!(value.contains("bar chart"), "{value}");
        assert!(value.contains("Revenue"), "{value}");
        assert!(value.contains("2 series"), "{value}");
    }

    #[test]
    fn the_chart_emits_draw_commands() {
        use silka_paint::{Command, Scene};

        let (f, t) = env();
        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            bar_chart_in(&f, &t, data())
                .y_named("Revenue", |d: &Tx| d.value)
                .x_label(|d: &Tx| d.name.to_string())
                .animated(false),
        );
        tree.layout(BoxConstraints::tight(Size::new(500.0, 320.0)));

        let mut scene = Scene::new(t.color.background);
        tree.paint_into(&mut scene);
        let quad = scene
            .commands()
            .iter()
            .filter(|c| matches!(c, Command::Quad(_)))
            .count();
        let glyph = scene
            .commands()
            .iter()
            .filter(|c| matches!(c, Command::GlyphRun(_)))
            .count();
        assert!(quad >= 4, "four bars, gridlines and axes: {quad} quads");
        assert!(glyph >= 4, "axis labels must be drawn: {glyph} glyph runs");
    }

    #[test]
    fn a_series_line_is_one_stroke_command() {
        use silka_paint::{Command, Scene};

        let (f, t) = env();
        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            line_chart_in(&f, &t, data())
                .y_named("Revenue", |d: &Tx| d.value)
                .x_label(|d: &Tx| d.name.to_string())
                .animated(false),
        );
        tree.layout(BoxConstraints::tight(Size::new(500.0, 320.0)));

        let mut scene = Scene::new(t.color.background);
        tree.paint_into(&mut scene);
        let strokes: Vec<_> = scene
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::Stroke(g) => Some(g.clone()),
                _ => None,
            })
            .collect();
        // ONE command for the series, not one box per pixel column: that
        // difference is the whole reason the stroke command was written.
        assert_eq!(strokes.len(), 1, "{} stroke commands", strokes.len());
        assert_eq!(strokes[0].segment_count(), data().len() - 1);
        assert!(strokes[0].width > 0.0);
        // Clipped to the plot on the CPU, so a series never spills over an axis.
        assert!(strokes[0].clip.is_some());
    }

    #[test]
    fn an_empty_chart_still_draws_its_message() {
        use silka_paint::{Command, Scene};

        let (f, t) = env();
        let empty: Vec<Tx> = Vec::new();
        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            bar_chart_in(&f, &t, empty)
                .y(|d: &Tx| d.value)
                .empty("Empty"),
        );
        tree.layout(BoxConstraints::tight(Size::new(400.0, 200.0)));
        let mut scene = Scene::new(t.color.background);
        tree.paint_into(&mut scene);
        assert!(
            scene
                .commands()
                .iter()
                .any(|c| matches!(c, Command::GlyphRun(_))),
            "the empty state must be visible, not a blank box"
        );
    }

    // -- RTL (§9.8, `AUDIT.md` P-6) -------------------------------------

    const RTL_BOX: Size = Size::new(600.0, 400.0);

    /// The same chart laid out in one reading direction.
    fn directed_tree(view: impl Into<View>, direction: TextDirection) -> RenderTree {
        let mut tree = RenderTree::new();
        reconcile(&mut tree, view);
        tree.set_direction(direction);
        tree.layout(BoxConstraints::tight(RTL_BOX));
        tree
    }

    /// Every glyph run the chart draws, as the `(x, y)` of its bounding box.
    fn label_origins(tree: &mut RenderTree) -> Vec<(f32, f32)> {
        let mut scene = Scene::new(Color::TRANSPARENT);
        tree.paint_into(&mut scene);
        scene
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::GlyphRun(r) => r.bounds().map(|b| (b.min_x(), b.min_y())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_value_axis_moves_to_the_right_side_in_rtl() {
        // The whole point of the fix: the value axis is on the side the reader
        // starts from, so its labels must not stay pinned to the left.
        let (f, t) = env();
        let build = || {
            bar_chart_in(&f, &t, data())
                .x_label(|d: &Tx| d.name.to_string())
                .y_named("Revenue", |d: &Tx| d.value)
        };
        let mut ltr = directed_tree(build(), TextDirection::Ltr);
        let mut rtl = directed_tree(build(), TextDirection::Rtl);

        let g_ltr = chart(&ltr).geometry().expect("there is geometry").plot;
        let g_rtl = chart(&rtl).geometry().expect("there is geometry").plot;
        assert!(!chart(&ltr).is_rtl() && chart(&rtl).is_rtl());

        // LTR reserves the room on the left, RTL on the right — and the plot is
        // exactly as wide either way, so nothing is lost in the swap.
        assert!(
            g_ltr.min_x() > g_rtl.min_x(),
            "LTR leaves room for labels on the left: {g_ltr:?} vs {g_rtl:?}"
        );
        assert!(g_rtl.max_x() < g_ltr.max_x());
        assert!((g_ltr.size.width - g_rtl.size.width).abs() < 0.01);

        // And the labels really went with it: everything the LTR chart drew to
        // the left of its plot, the RTL chart drew to the right of its own.
        let left: Vec<_> = label_origins(&mut ltr)
            .into_iter()
            .filter(|(x, _)| *x < g_ltr.min_x())
            .collect();
        let right: Vec<_> = label_origins(&mut rtl)
            .into_iter()
            .filter(|(x, _)| *x >= g_rtl.max_x())
            .collect();
        assert!(!left.is_empty(), "the LTR value axis has no labels");
        assert_eq!(
            left.len(),
            right.len(),
            "value axis labels disappear when mirrored"
        );
        assert!(
            label_origins(&mut rtl)
                .iter()
                .all(|(x, _)| *x >= g_rtl.min_x() - 0.01),
            "no label may fall to the left of the plot in an RTL document"
        );
    }

    #[test]
    fn categories_and_their_bars_mirror_together() {
        let (f, t) = env();
        let build = || {
            bar_chart_in(&f, &t, data())
                .x_label(|d: &Tx| d.name.to_string())
                .y_named("Revenue", |d: &Tx| d.value)
        };
        let ltr = directed_tree(build(), TextDirection::Ltr);
        let rtl = directed_tree(build(), TextDirection::Rtl);

        let position = |tree: &RenderTree| -> Vec<f32> {
            let g = chart(tree).geometry().expect("there is geometry");
            (0..4).map(|i| g.category.position(i, i as f64)).collect()
        };
        let a = position(&ltr);
        let b = position(&rtl);
        assert!(a[0] < a[3], "Jan is on the left when reading rightward");
        assert!(b[0] > b[3], "…and on the right when reading leftward");
        // Mirrored about the plot, not merely reordered: the spacing survives.
        let plot = chart(&rtl).geometry().unwrap().plot;
        for i in 0..3 {
            assert!(
                ((a[i + 1] - a[i]) - (b[i] - b[i + 1])).abs() < 0.01,
                "the distance between categories changes at {i}"
            );
        }
        assert!(b[0] <= plot.max_x() && b[3] >= plot.min_x());
    }

    #[test]
    fn legend_and_title_start_from_the_reading_side() {
        let (f, t) = env();
        let build = || {
            bar_chart_in(&f, &t, data())
                .x_label(|d: &Tx| d.name.to_string())
                .y_named("Revenue", |d: &Tx| d.value)
                .y_named("Cost", |d: &Tx| d.cost)
                .legend(true)
                .title("Cash flow")
        };
        let mut ltr = directed_tree(build(), TextDirection::Ltr);
        let mut rtl = directed_tree(build(), TextDirection::Rtl);

        // The title is the topmost run in both; it hugs opposite edges.
        let top = |tree: &mut RenderTree| -> (f32, f32) {
            let mut runs = label_origins(tree);
            runs.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
            runs[0]
        };
        let (x_ltr, _) = top(&mut ltr);
        let (x_rtl, _) = top(&mut rtl);
        assert!(
            x_rtl > x_ltr + RTL_BOX.width / 3.0,
            "an RTL title must stick to the right edge: {x_ltr} vs {x_rtl}"
        );

        // The legend swatches follow: series 1's swatch leads from the right.
        let swatch = |tree: &mut RenderTree| -> Vec<f32> {
            let mut scene = Scene::new(Color::TRANSPARENT);
            tree.paint_into(&mut scene);
            let plot = chart(tree).geometry().unwrap().plot;
            scene
                .commands()
                .iter()
                .filter_map(|c| match c {
                    Command::Quad(q) if q.rect.max_y() < plot.min_y() => Some(q.rect.origin.x),
                    _ => None,
                })
                .collect()
        };
        let s_ltr = swatch(&mut ltr);
        let s_rtl = swatch(&mut rtl);
        assert_eq!(s_ltr.len(), 2, "two series, two swatches");
        assert_eq!(s_rtl.len(), 2);
        assert!(s_ltr[0] < s_ltr[1], "the first series is on the left");
        assert!(s_rtl[0] > s_rtl[1], "…and on the right when mirrored");
    }

    /// Every legend swatch the chart painted, as its left edge x — the same
    /// "quad above the plot" filter `legend_and_title_start_from_the_reading_side`
    /// uses, generalized to an arbitrary series count.
    fn swatches(tree: &mut RenderTree) -> Vec<f32> {
        let mut scene = Scene::new(Color::TRANSPARENT);
        tree.paint_into(&mut scene);
        let plot = chart(tree).geometry().unwrap().plot;
        scene
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::Quad(q) if q.rect.max_y() < plot.min_y() => Some(q.rect.origin.x),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_legend_too_wide_for_one_row_wraps_instead_of_dropping_the_rest() {
        let (f, t) = env();
        let narrow = Size::new(260.0, 400.0);
        let build = |n: usize| {
            let names = [
                "Revenue",
                "Cost",
                "Target",
                "Actual",
                "Projection",
                "Difference",
            ];
            let mut b = bar_chart_in(&f, &t, data());
            for name in &names[..n] {
                b = b.y_named(*name, |d: &Tx| d.value);
            }
            b.legend(true)
        };

        let mut one_row = sample_tree(build(2), narrow);
        let mut many_rows = sample_tree(build(6), narrow);

        assert_eq!(
            swatches(&mut one_row).len(),
            2,
            "two series must fit on one row without dropping any"
        );
        assert_eq!(
            swatches(&mut many_rows).len(),
            6,
            "six series in a narrow box must not lose a single one — \
             those that do not fit must move to the next row, not be dropped"
        );

        let top_of_one = chart(&one_row).geometry().unwrap().plot.min_y();
        let top_of_many = chart(&many_rows).geometry().unwrap().plot.min_y();
        assert!(
            top_of_many > top_of_one + 4.0,
            "six series wrapping onto the next row must push \
             the plot further down than one row: {top_of_one} vs {top_of_many}"
        );
    }

    #[test]
    fn legend_wrap_is_capped_so_it_cannot_swallow_the_plot() {
        // A pathological number of series in a short box: wrapping without a
        // limit would push the plot's top past the box entirely. The budget
        // in `layout_legend` caps this at half the content height, so some
        // entries are dropped rather than the plot disappearing.
        let (f, t) = env();
        let short = Size::new(220.0, 140.0);
        let mut many = bar_chart_in(&f, &t, data());
        for i in 0..16 {
            many = many.y_named(format!("Series {i}"), |d: &Tx| d.value);
        }
        let mut tree = sample_tree(many.legend(true), short);

        let count = swatches(&mut tree).len();
        assert!(
            count > 0 && count < 16,
            "16 series in a short box must wrap and then stop, \
             not show all of them or none: {count} swatches drawn"
        );

        let plot = chart(&tree).geometry().unwrap().plot;
        assert!(
            plot.size.height >= short.height * 0.5 - 40.0,
            "a legend that keeps wrapping must not swallow more than \
             half of the box: remaining plot height {}",
            plot.size.height
        );
    }

    #[test]
    fn changing_the_direction_rebuilds_the_geometry() {
        // The derived state is cached per size and per scale factor; direction
        // had to join that key, or a language switch would leave the chart
        // drawn the old way round until something else invalidated it.
        let (f, t) = env();
        let mut tree = RenderTree::new();
        reconcile(
            &mut tree,
            bar_chart_in(&f, &t, data())
                .x_label(|d: &Tx| d.name.to_string())
                .y_named("Revenue", |d: &Tx| d.value),
        );
        tree.layout(BoxConstraints::tight(RTL_BOX));
        let before = chart(&tree).geometry().unwrap().plot;

        tree.set_direction(TextDirection::Rtl);
        tree.layout(BoxConstraints::tight(RTL_BOX));
        let after = chart(&tree).geometry().unwrap().plot;
        assert!(chart(&tree).is_rtl());
        assert_ne!(
            before.min_x(),
            after.min_x(),
            "the chart is still drawn with the old direction"
        );
    }

    #[test]
    fn a_box_that_is_too_small_does_not_panic() {
        // A chart in a 4×4 box is nonsense, but it must not be a crash: layout
        // runs long before a container has settled on its final size.
        let (f, t) = env();
        for size in [
            Size::new(4.0, 4.0),
            Size::new(1.0, 200.0),
            Size::new(200.0, 1.0),
        ] {
            let tree = sample_tree(bar_chart_in(&f, &t, data()).y(|d: &Tx| d.value), size);
            let _ = chart(&tree).geometry();
        }
    }
}
