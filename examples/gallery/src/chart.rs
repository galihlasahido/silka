//! Demo page: **charts** (`silka-chart`).
//!
//! One page holding every mark the library ships, because the interesting
//! questions are the ones that only appear when several charts share a window:
//! do they agree on their colors, do their tooltips fight each other, does one
//! of them keep the GPU awake after the others have settled.
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | Every mark | Lines, areas, bars, dots, candles, cells, rings and tiles, grouped by the question they answer |
//! | Spring data transitions | "New data" — the marks **travel** to their new values instead of jumping, carrying their velocity if you click again mid-flight |
//! | The tooltip rides the overlay system | Hover any chart: the panel is placed, flipped at the window edge, and sprung by `silka_widgets::overlay` — this page computes no positions |
//! | Colorblind-safe categorical palette | The series keep their hues across light/dark and both presets; slot order never shifts when a series is added |
//! | Locale-aware formatting | "Switch locale" — the same numbers become `1,5 jt` / `1.5M` / `1,5 Mio.` and the dates re-order with them |
//! | Time axis on real calendar boundaries | The line chart's labels sit on month starts, not every-30-days |
//! | Bars start at zero, lines do not | The bar axis includes 0; the line axis frames its own range |
//! | Empty state | "Clear" — the axes go, the message stays |
//! | AccessKit node | VoiceOver announces each chart and reads out what it shows |
//! | Both presets & dark mode | `--preset tailwind`, `--appearance dark` |
//! | Reduced motion | Turn on "Reduce motion" in the OS: values are immediately in place, the tooltip stops sliding |
//!
//! ```text
//! cargo run -p silka-gallery -- --page chart
//! cargo run -p silka-gallery -- --page chart --preset tailwind --appearance light
//! ```
//!
//! What is **absent** from this file: hand-assembled `Scene`s, layout
//! arithmetic, colour numbers, and any placement code for the tooltip.

use silka_chart::format::{Locale, NumberFormat};
use silka_chart::tooltip::{tooltip_overlay, ChartHover};
use silka_chart::{
    area_chart, bar_chart, candlestick_chart, donut_chart, gauge_chart, heatmap_chart, histogram,
    line_chart, pie_chart, scatter_chart, sparkline, treemap_chart, Candle, ChartBuilder,
    ChartStyle, Date,
};
use silka_core::app::{BuildCtx, ScaleFactor};
use silka_core::signals::{use_signal, Signal};
use silka_core::tree::{BoxConstraints, CrossAlign, MainAlign};
use silka_core::view::{column, constrained, expanded, row, View};
use silka_paint::Insets;
use silka_text::FontWeight;
use silka_theme::{ColorToken, Theme};
use silka_widgets::{
    active_fonts, button, button_variant, overlay_layer, scroll_view, text, ButtonVariant,
};

/// The page title.
pub const TITLE: &str = "Chart";

/// The line chart's name — also the anchor the a11y tests look for.
pub const LINE_NAME: &str = "Daily cash flow";
/// The area chart's name.
pub const AREA_NAME: &str = "Cash balance";
/// The grouped bar chart's name.
pub const BAR_NAME: &str = "Revenue per quarter";
/// The stacked horizontal bar chart's name.
pub const STACK_NAME: &str = "Cost breakdown";

/// The charts below the first four, in page order.
pub const MORE_CHARTS: [&str; 13] = [
    "Energy mix",
    "Average temperature",
    "Profit and loss by region",
    "Response time",
    "Weight by height",
    "Income and life expectancy",
    "Household budget",
    "Disk usage",
    "Visits by hour",
    "Share price",
    "Processor load",
    "Storage used (GB)",
    "Orders by channel",
];

/// The button that regenerates the dataset.
pub const DATA_BUTTON: &str = "New data";
/// The button that empties every chart.
pub const EMPTY_BUTTON: &str = "Clear";
/// The button that fills them again.
pub const FILL_BUTTON: &str = "Refill";
/// The button that cycles the locale.
pub const LOCALE_BUTTON: &str = "Switch locale";

/// The empty-state text.
pub const EMPTY: &str = "No data for this period";

/// A chart's height, in spacing-scale steps (§2.6 — never a raw number).
const STEP_HEIGHT: f32 = 72.0;
/// How many days the line chart covers.
const DAY: usize = 120;

// ---------------------------------------------------------------------------
// Data that looks like data
// ---------------------------------------------------------------------------

/// One day of cash flow.
pub struct Day {
    /// Day number since 1970-01-01 — the vocabulary `silka-chart` speaks for
    /// time (see `silka_chart::date`).
    pub date: f64,
    /// Money in.
    pub entering: f64,
    /// Money out.
    pub leaving: f64,
}

/// One quarter.
pub struct Quarter {
    /// Its name, e.g. "K1".
    pub name: String,
    /// Revenue.
    pub revenue: f64,
    /// Target.
    pub target: f64,
}

/// One cost category.
pub struct Cost {
    /// The category name.
    pub name: String,
    /// Fixed cost.
    pub fixed: f64,
    /// Variable cost.
    pub variable: f64,
    /// One-off cost.
    pub once: f64,
}

/// A deterministic pseudo-random stream — the same `seed` always produces the
/// same data, so "New data" is reproducible and the tests below are not
/// flaky.
fn random(seed: u64, i: u64) -> f64 {
    let mut x = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(i.wrapping_mul(1_442_695_040_888_963_407));
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    (x % 10_000) as f64 / 10_000.0
}

/// The daily series.
pub fn daily(seed: u64) -> Vec<Day> {
    let start = Date::new(2026, 4, 1).to_days();
    (0..DAY)
        .map(|i| {
            let n = i as u64;
            let season = ((i as f64) * 0.11).sin() * 0.35 + 1.0;
            Day {
                date: (start + i as i64) as f64,
                entering: (6.0e6 + random(seed, n) * 4.0e6) * season,
                leaving: (4.2e6 + random(seed, n + 977) * 2.6e6) * season,
            }
        })
        .collect()
}

/// The running balance — a cumulative quantity, which is what earns an area
/// chart its fill.
pub fn balance(seed: u64) -> Vec<Day> {
    let mut total = 3.0e7;
    daily(seed)
        .into_iter()
        .map(|h| {
            total += h.entering - h.leaving;
            Day {
                date: h.date,
                entering: total,
                leaving: 0.0,
            }
        })
        .collect()
}

/// The quarterly series.
pub fn quarterly(seed: u64) -> Vec<Quarter> {
    (0..4)
        .map(|i| Quarter {
            name: format!("K{}", i + 1),
            revenue: 8.0e8 + random(seed, 31 + i) * 6.0e8,
            target: 1.0e9,
        })
        .collect()
}

/// The cost breakdown.
pub fn cost(seed: u64) -> Vec<Cost> {
    ["Operations", "Payroll", "Rent", "Marketing"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let n = i as u64;
            Cost {
                name: (*name).to_string(),
                fixed: 1.5e8 + random(seed, 61 + n) * 1.0e8,
                variable: 0.8e8 + random(seed, 91 + n) * 1.2e8,
                once: 0.2e8 + random(seed, 121 + n) * 0.6e8,
            }
        })
        .collect()
}

/// The three locales the switcher cycles through.
pub const LOCALE: [Locale; 3] = [Locale::ID_ID, Locale::EN_US, Locale::DE_DE];

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/// The view tree for the whole page — this is what gets handed to
/// `run_app_with`.
pub fn page(cx: &BuildCtx) -> View {
    let t: Theme = cx.expect_env::<Signal<Theme>>().get();
    // Text is rasterized at the real screen resolution (§3.3).
    let dpi: ScaleFactor = cx.expect_env::<Signal<ScaleFactor>>().get();
    active_fonts().set_scale_factor(dpi.get());

    let seed = use_signal(|| 1u64);
    let filled = use_signal(|| true);
    let idx_locale = use_signal(|| 0usize);
    // **One** hover signal for the whole page: the tooltip is a single overlay
    // entry, so two charts can never have one each open at the same time.
    let hover = use_signal(|| None::<ChartHover>);

    let l = LOCALE[idx_locale.get() % LOCALE.len()];
    let seed_value = if filled.get() { seed.get() } else { 0 };
    let empty = !filled.get();

    let shown = Shown {
        theme: t,
        locale: l,
        seed: seed_value,
        empty,
        hover,
    };
    let pair = |a: View, b: View| -> View { row([a, b]).spacing(t.space(4.0)).into() };
    let heading = |name: &str| crate::header::part(&t, name);

    let body = column([
        title(cx, &t),
        control_panel(&t, seed, filled, idx_locale, l),
        heading("Change over time"),
        pair(
            line(&t, l, seed_value, empty, hover),
            area(&t, l, seed_value, empty, hover),
        ),
        pair(shown.energy_mix(), shown.temperature()),
        spark(&t, l, seed_value, empty),
        heading("Comparison"),
        pair(
            bar(&t, l, seed_value, empty, hover),
            stack(&t, l, seed_value, empty, hover),
        ),
        pair(shown.profit_and_loss(), shown.response_time()),
        heading("Relationship"),
        pair(shown.weight_by_height(), shown.income_and_life()),
        heading("Parts of a whole"),
        pair(shown.budget(), shown.disk_usage()),
        shown.channels(),
        heading("One value"),
        pair(shown.processor_load(), shown.storage_used()),
        heading("Patterns"),
        pair(shown.visits(), shown.share_price()),
    ])
    .spacing(t.space(4.0))
    .main(MainAlign::Start)
    .cross(CrossAlign::Stretch)
    .padding(Insets::all(t.space(5.0)));

    // Content first, the tooltip after: this order **is** the stacking order,
    // and the panel's position belongs entirely to the overlay system.
    overlay_layer(scroll_view(body).label(TITLE))
        .overlay(tooltip_overlay(
            &ChartStyle::from_theme(&t),
            hover.get().as_ref(),
            hover.get().map(|h| h.anchor()).unwrap_or_default(),
        ))
        .into()
}

fn title(cx: &BuildCtx, t: &Theme) -> View {
    crate::header::opener(
        cx,
        t,
        TITLE,
        "Every chart in silka-chart, grouped by the question it answers. \
                 Point at one to read its values, then press \"New data\" a \
                 few times to watch them move.",
    )
}

fn control_panel(
    t: &Theme,
    seed: Signal<u64>,
    filled: Signal<bool>,
    idx_locale: Signal<usize>,
    l: Locale,
) -> View {
    let content = filled.get();
    let content_label = if content { EMPTY_BUTTON } else { FILL_BUTTON };
    row([
        View::from(button(DATA_BUTTON).on_press(move || seed.set(seed.get() + 1))),
        View::from(
            button_variant(content_label, ButtonVariant::Secondary)
                .on_press(move || filled.set(!filled.get())),
        ),
        View::from(
            button_variant(LOCALE_BUTTON, ButtonVariant::Ghost)
                .on_press(move || idx_locale.set(idx_locale.get() + 1)),
        ),
        View::from(
            text(l.tag)
                .size(t.typography.footnote.size)
                .weight(FontWeight::MEDIUM)
                .color(t.color.accent)
                .single_line(),
        ),
    ])
    .spacing(t.space(3.0))
    .cross(CrossAlign::Center)
    .into()
}

/// A chart's box: every chart on this page gets the same one, so the row
/// heights line up without a single hand-computed number.
fn bounds(t: &Theme, content: impl Into<View>) -> View {
    let bounds = constrained(
        BoxConstraints::new(
            0.0,
            f32::INFINITY,
            t.space(STEP_HEIGHT),
            t.space(STEP_HEIGHT),
        ),
        silka_core::view::pad(Insets::all(t.space(3.0)), content),
    )
    .background(t.color.surface)
    .corners(t.corners_of(silka_theme::RadiusToken::Md))
    .border(t.space_of(silka_theme::SpaceToken::Px), t.color.separator);
    // Two boxes share a row equally, so the page fills whatever pane it is in.
    expanded(bounds).into()
}

/// The line chart: two series over a **time** axis.
fn line(t: &Theme, l: Locale, seed: u64, empty: bool, hover: Signal<Option<ChartHover>>) -> View {
    let data = if empty { Vec::new() } else { daily(seed) };
    bounds(
        t,
        line_chart(data)
            .key("line")
            .x(|d: &Day| d.date)
            .y_named("In", |d: &Day| d.entering)
            .y_named("Out", |d: &Day| d.leaving)
            .time()
            .title(LINE_NAME)
            .legend(true)
            .animated(true)
            .locale(l)
            .value_format(NumberFormat::Compact)
            .empty(EMPTY)
            .on_hover(move |h| hover.set(h)),
    )
}

/// The area chart: **one** cumulative series, which is what earns a fill.
fn area(t: &Theme, l: Locale, seed: u64, empty: bool, hover: Signal<Option<ChartHover>>) -> View {
    let data = if empty { Vec::new() } else { balance(seed) };
    bounds(
        t,
        area_chart(data)
            .key("area")
            .x(|d: &Day| d.date)
            .y_named("Balance", |d: &Day| d.entering)
            .time()
            .title(AREA_NAME)
            .animated(true)
            .locale(l)
            .value_format(NumberFormat::Compact)
            .empty(EMPTY)
            .on_hover(move |h| hover.set(h)),
    )
}

/// Grouped vertical bars: revenue against target, side by side.
fn bar(t: &Theme, l: Locale, seed: u64, empty: bool, hover: Signal<Option<ChartHover>>) -> View {
    let data = if empty { Vec::new() } else { quarterly(seed) };
    bounds(
        t,
        bar_chart(data)
            .key("bar")
            .x_label(|d: &Quarter| d.name.clone())
            .y_named("Revenue", |d: &Quarter| d.revenue)
            .y_named("Target", |d: &Quarter| d.target)
            .grouped()
            .title(BAR_NAME)
            .legend(true)
            .animated(true)
            .locale(l)
            .value_format(NumberFormat::Compact)
            .empty(EMPTY)
            .on_hover(move |h| hover.set(h)),
    )
}

/// Stacked **horizontal** bars — the layout to reach for when the category
/// names are words, because horizontal labels never need rotating.
fn stack(t: &Theme, l: Locale, seed: u64, empty: bool, hover: Signal<Option<ChartHover>>) -> View {
    let data = if empty { Vec::new() } else { cost(seed) };
    bounds(
        t,
        bar_chart(data)
            .key("stack")
            .x_label(|d: &Cost| d.name.clone())
            .y_named("Fixed", |d: &Cost| d.fixed)
            .y_named("Variable", |d: &Cost| d.variable)
            .y_named("One-off", |d: &Cost| d.once)
            .stacked()
            .horizontal()
            .title(STACK_NAME)
            .legend(true)
            .animated(true)
            .locale(l)
            .value_format(NumberFormat::Compact)
            .empty(EMPTY)
            .on_hover(move |h| hover.set(h)),
    )
}

/// A row of sparklines: word-sized graphics beside their own numbers, which is
/// the only place a chart with no axes makes sense.
fn spark(t: &Theme, l: Locale, seed: u64, empty: bool) -> View {
    let day = if empty { Vec::new() } else { daily(seed) };
    let entry: Vec<View> = ["In", "Out", "Delta"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let value: Vec<f64> = day
                .iter()
                .map(|h| match i {
                    0 => h.entering,
                    1 => h.leaving,
                    _ => h.entering - h.leaving,
                })
                .collect();
            let last = value.last().copied().unwrap_or(0.0);
            row([
                View::from(
                    text(*name)
                        .size(t.typography.footnote.size)
                        .color(t.color.secondary_label)
                        .single_line(),
                ),
                View::from(constrained(
                    BoxConstraints::new(t.space(24.0), t.space(24.0), t.space(6.0), t.space(6.0)),
                    sparkline(value)
                        .key(format!("spark-{i}"))
                        .animated(true)
                        .empty(""),
                )),
                View::from(
                    text(NumberFormat::Compact.format(last, &l))
                        .size(t.typography.footnote.size)
                        .weight(FontWeight::SEMIBOLD)
                        .color(t.color.label)
                        .single_line(),
                ),
            ])
            .spacing(t.space(2.0))
            .cross(CrossAlign::Center)
            .into()
        })
        .collect();

    row(entry)
        .spacing(t.space(6.0))
        .cross(CrossAlign::Center)
        .into()
}

/// What every chart on the page needs to know.
#[derive(Clone, Copy)]
struct Shown {
    theme: Theme,
    locale: Locale,
    seed: u64,
    empty: bool,
    hover: Signal<Option<ChartHover>>,
}

/// One dot: which group it belongs to, where it is, how large.
struct Dot {
    group: usize,
    x: f64,
    y: f64,
    size: f64,
    name: String,
}

/// Roughly normal noise around zero, from three draws of the stream.
fn noise(seed: u64, i: u64) -> f64 {
    (0..3).map(|k| random(seed, i * 3 + k + 5_000)).sum::<f64>() / 1.5 - 1.0
}

impl Shown {
    /// The rows, or none while the page is cleared.
    fn rows<T>(&self, rows: impl IntoIterator<Item = T>) -> Vec<T> {
        if self.empty {
            return Vec::new();
        }
        rows.into_iter().collect()
    }

    /// The finishing every chart shares: name, locale, empty state, tooltip.
    fn frame<T>(&self, name: &str, chart: ChartBuilder<T>) -> View {
        let hover = self.hover;
        bounds(
            &self.theme,
            chart
                .key(name)
                .title(name)
                .legend(true)
                .locale(self.locale)
                .empty(EMPTY)
                .on_hover(move |h| hover.set(h)),
        )
    }

    /// A stacked area: parts and their total, over time.
    fn energy_mix(&self) -> View {
        let start = Date::new(2024, 1, 1).to_days();
        let months = self.rows((0..24u64).map(|m| {
            let sun = (m as f64 / 12.0 * std::f64::consts::TAU).cos();
            let wobble = |k: u64| random(self.seed, 300 + m * 4 + k) * 9.0;
            (
                (start + m as i64 * 30) as f64,
                62.0 + wobble(0),
                34.0 + 8.0 * sun + wobble(1),
                26.0 - 14.0 * sun + wobble(2) + m as f64,
            )
        }));
        self.frame(
            MORE_CHARTS[0],
            area_chart(months)
                .x(|m| m.0)
                .y_named("Hydro", |m| m.1)
                .y_named("Wind", |m| m.2)
                .y_named("Solar", |m| m.3)
                .time()
                .stacked()
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// Several lines with markers, one of them with a gap where nobody measured.
    fn temperature(&self) -> View {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let rows = self.rows((0..12usize).map(|m| {
            let season = ((m as f64 - 6.5) / 12.0 * std::f64::consts::TAU).cos();
            let n = |k: u64| noise(self.seed, 400 + m as u64 * 3 + k) * 1.5;
            (
                MONTHS[m],
                27.5 + 0.8 * season + n(0) * 0.4,
                15.5 + 10.5 * season + n(1),
                (!(4..6).contains(&m)).then_some(9.0 + 11.0 * season + n(2)),
            )
        }));
        self.frame(
            MORE_CHARTS[1],
            line_chart(rows)
                .category()
                .x_label(|r| r.0.to_string())
                .y_named("Jakarta", |r| r.1)
                .y_named("Tokyo", |r| r.2)
                .y_opt("Berlin", |r| r.3)
                .markers(true)
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// Diverging bars: two series sharing one baseline, one on each side of it.
    fn profit_and_loss(&self) -> View {
        const REGIONS: [&str; 6] = ["Java", "Sumatra", "Bali", "Borneo", "Celebes", "Papua"];
        let rows = self.rows(REGIONS.iter().enumerate().map(|(i, name)| {
            let trend = 42.0 - i as f64 * 15.0;
            (*name, trend + noise(self.seed, 500 + i as u64) * 24.0)
        }));
        self.frame(
            MORE_CHARTS[2],
            bar_chart(rows)
                .x_label(|r| r.0.to_string())
                .y_opt("Profit", |r| (r.1 >= 0.0).then_some(r.1))
                .y_opt("Loss", |r| (r.1 < 0.0).then_some(r.1))
                .stacked()
                .horizontal()
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// A histogram, with the long tail that response times have.
    fn response_time(&self) -> View {
        let times = self.rows((0..600u64).map(|i| {
            let n = noise(self.seed, 600 + i);
            120.0 * (n * 0.9).exp()
        }));
        self.frame(MORE_CHARTS[3], histogram(times, 16))
    }

    fn dots(&self) -> Vec<Dot> {
        // Center, spread and lean of three groups that overlap a little.
        const GROUPS: [(f64, f64); 3] = [(158.0, 54.0), (170.0, 68.0), (182.0, 84.0)];
        self.rows((0..120u64).map(|i| {
            let group = (i % 3) as usize;
            let (height, weight) = GROUPS[group];
            let taller = noise(self.seed, 1_300 + i) * 11.0;
            Dot {
                group,
                x: height + taller,
                y: weight + taller * 0.7 + noise(self.seed, 1_700 + i) * 9.0,
                size: 0.0,
                name: String::new(),
            }
        }))
    }

    /// A scatter plot of three groups.
    fn weight_by_height(&self) -> View {
        let of = |group: usize| move |d: &Dot| (d.group == group).then_some(d.y);
        self.frame(
            MORE_CHARTS[4],
            scatter_chart(self.dots())
                .x(|d| d.x)
                .y_opt("Gymnasts", of(0))
                .y_opt("Swimmers", of(1))
                .y_opt("Rowers", of(2))
                .value_format(NumberFormat::Fixed(0))
                .category_format(NumberFormat::Fixed(0)),
        )
    }

    /// A bubble chart: income across, life expectancy up, population as area.
    fn income_and_life(&self) -> View {
        // Invented countries: the shape is the example, not the figures.
        const NAMES: [&str; 14] = [
            "Arda", "Belmar", "Corvia", "Dorne", "Elbonia", "Freland", "Genosha", "Hyrule",
            "Istan", "Jurai", "Kasnia", "Latveria", "Myrkr", "Novac",
        ];
        let rows = self.rows(NAMES.iter().enumerate().map(|(i, name)| {
            let n = i as u64;
            let income = 4.0 + i as f64 * 4.2 + noise(self.seed, 2_100 + n) * 3.0;
            Dot {
                group: usize::from(i >= 7),
                x: income,
                y: 52.0 + income.ln() * 7.4 + noise(self.seed, 2_200 + n) * 3.0,
                size: 2.0e6 + random(self.seed, 2_300 + n).powi(2) * 2.4e8,
                name: (*name).to_string(),
            }
        }));
        self.frame(
            MORE_CHARTS[5],
            scatter_chart(rows)
                .x(|d| d.x)
                .x_label(|d| d.name.clone())
                .y_opt("South", |d| (d.group == 0).then_some(d.y))
                .y_opt("North", |d| (d.group == 1).then_some(d.y))
                .size_named("Population", |d| d.size)
                .value_format(NumberFormat::Fixed(0))
                .category_format(NumberFormat::Fixed(0)),
        )
    }

    /// A donut, with its total in the middle.
    fn budget(&self) -> View {
        const PARTS: [(&str, f64); 5] = [
            ("Housing", 3.4e6),
            ("Food", 2.6e6),
            ("Transport", 1.3e6),
            ("Savings", 1.8e6),
            ("Leisure", 0.8e6),
        ];
        let rows = self.rows(PARTS.iter().enumerate().map(|(i, (name, usual))| {
            (
                *name,
                usual * (0.7 + random(self.seed, 2_400 + i as u64) * 0.6),
            )
        }));
        self.frame(
            MORE_CHARTS[6],
            donut_chart(rows)
                .x_label(|p| p.0.to_string())
                .y_named("Spent", |p| p.1)
                .value_format(NumberFormat::Compact),
        )
    }

    /// A pie of four parts, named in the legend.
    fn channels(&self) -> View {
        const PARTS: [(&str, f64); 4] = [
            ("Shop", 420.0),
            ("Website", 310.0),
            ("Phone", 90.0),
            ("Partners", 24.0),
        ];
        let rows = self.rows(PARTS.iter().enumerate().map(|(i, (name, usual))| {
            let factor = 0.8 + random(self.seed, 2_450 + i as u64) * 0.4;
            (*name, usual * factor)
        }));
        self.frame(
            MORE_CHARTS[12],
            pie_chart(rows)
                .x_label(|p| p.0.to_string())
                .y_named("Orders", |p| p.1)
                .legend(true)
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// A treemap in three groups.
    fn disk_usage(&self) -> View {
        const FILES: [(usize, &str, f64); 14] = [
            (0, "Photos", 86.0),
            (0, "Videos", 124.0),
            (0, "Music", 38.0),
            (0, "Podcasts", 9.0),
            (1, "Projects", 64.0),
            (1, "Containers", 47.0),
            (1, "Toolchains", 28.0),
            (1, "Logs", 7.0),
            (1, "Cache", 18.0),
            (2, "macOS", 34.0),
            (2, "Library", 26.0),
            (2, "Fonts", 5.0),
            (2, "Swap", 12.0),
            (2, "Updates", 8.0),
        ];
        let rows = self.rows(FILES.iter().enumerate().map(|(i, (group, name, usual))| {
            let factor = 0.6 + random(self.seed, 2_500 + i as u64) * 0.8;
            (*group, *name, usual * factor)
        }));
        let of = |group: usize| move |r: &(usize, &'static str, f64)| (r.0 == group).then_some(r.2);
        self.frame(
            MORE_CHARTS[7],
            treemap_chart(rows)
                .x_label(|r| r.1.to_string())
                .y_opt("Media", of(0))
                .y_opt("Development", of(1))
                .y_opt("System", of(2))
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// A gauge with zones: the value takes the color of the zone it is in.
    fn processor_load(&self) -> View {
        let load = 20.0 + random(self.seed, 2_500) * 78.0;
        self.frame(
            MORE_CHARTS[10],
            gauge_chart(if self.empty { f64::NAN } else { load.round() })
                .zone(60.0, "Normal", ColorToken::Success)
                .zone(85.0, "Busy", ColorToken::Warning)
                .zone(100.0, "Overloaded", ColorToken::Destructive)
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// A plain gauge on a scale of its own.
    fn storage_used(&self) -> View {
        let used = 90.0 + random(self.seed, 2_510) * 400.0;
        self.frame(
            MORE_CHARTS[11],
            gauge_chart(if self.empty { f64::NAN } else { used.round() })
                .range(0.0, 512.0)
                .value_format(NumberFormat::Fixed(0)),
        )
    }

    /// A heatmap: when during the week people visit.
    fn visits(&self) -> View {
        const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let mut chart = heatmap_chart(self.rows(0..24u64)).x_label(|h| format!("{h:02}"));
        for (d, day) in DAYS.iter().enumerate() {
            let seed = self.seed;
            chart = chart.y_named(*day, move |hour| {
                let h = *hour as f64;
                let bump = |at: f64, width: f64| (-((h - at) / width).powi(2)).exp();
                let shape = if d < 5 {
                    bump(10.0, 2.6) + 0.8 * bump(15.0, 2.8)
                } else {
                    0.6 * bump(20.0, 3.4)
                };
                let extra = random(seed, 2_600 + d as u64 * 24 + hour) * 70.0;
                (20.0 + shape * 420.0 + extra).round()
            });
        }
        self.frame(MORE_CHARTS[8], chart.value_format(NumberFormat::Fixed(0)))
    }

    /// Candlesticks: a price wandering through eight weeks.
    fn share_price(&self) -> View {
        let start = Date::new(2026, 9, 1).to_days();
        let mut price = 1_480.0;
        let days = self.rows((0..40u64).map(|i| {
            let open = price;
            let close = open + noise(self.seed, 2_900 + i) * 48.0 + 2.0;
            price = close;
            let reach = |k: u64| 4.0 + random(self.seed, 3_100 + i * 2 + k) * 22.0;
            let candle = Candle {
                open,
                high: open.max(close) + reach(0),
                low: open.min(close) - reach(1),
                close,
            };
            (start + i as i64, candle)
        }));
        let locale = self.locale;
        self.frame(
            MORE_CHARTS[9],
            candlestick_chart(days, |d| d.1)
                .x_label(move |d| locale.date(d.0 as f64, silka_chart::TimeUnit::Day))
                .value_format(NumberFormat::Fixed(0)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::app::AppRuntime;
    use silka_core::input::{Event, PointerEvent, PointerPhase};
    use silka_paint::{Command, Point, Size};
    use silka_platform::headless_app;
    use silka_theme::{Appearance, Preset};

    const VIEWPORT: Size = Size::new(1024.0, 720.0);
    /// A Retina screen — which also exercises the scale-factor path.
    const SCALE: f64 = 2.0;

    fn application(preset: Preset, appearance: Appearance) -> AppRuntime {
        application_with(preset, appearance)
    }

    /// A headless app assembled **exactly the way `run_app` does it**.
    fn application_with(preset: Preset, appearance: Appearance) -> AppRuntime {
        let theme = Theme::new(preset, appearance);
        let ui = headless_app(theme, page).sized(VIEWPORT.width, VIEWPORT.height);
        ui.env::<Signal<silka_core::app::ScaleFactor>>()
            .expect("run_app provides the scale factor")
            .set(silka_core::app::ScaleFactor(SCALE as f32));
        ui
    }

    /// A chart's box **according to the accessibility tree**.
    ///
    /// Deliberately via the a11y path: the geometry then comes from the layout
    /// result rather than from coordinates restated in the test, and what the
    /// test looks at is exactly what a screen reader points at (§3.8).
    fn chart_box(ui: &AppRuntime, name: &str) -> silka_paint::Rect {
        let tree = ui.access_tree();
        tree.find_label(name)
            .unwrap_or_else(|| panic!("no node labelled {name:?}:\n{}", tree.dump()))
            .bounds
    }

    #[test]
    fn the_page_builds_in_every_preset_and_appearance() {
        for preset in Preset::ALL {
            for appearance in [Appearance::Light, Appearance::Dark] {
                let mut ui = application(preset, appearance);
                ui.frame();
                assert!(
                    !ui.scene().is_empty(),
                    "{preset:?}/{appearance:?}: the page is empty"
                );
            }
        }
    }

    #[test]
    fn every_chart_has_a_node_that_can_be_announced() {
        // Four charts, four descriptions — the promise §3.8 makes, checked on
        // the page rather than only in the crate's own tests.
        let mut ui = application(Preset::Cupertino, Appearance::Dark);
        ui.frame();
        let a11y = ui.tree().access_tree(None);
        let first = [LINE_NAME, AREA_NAME, BAR_NAME, STACK_NAME];
        for name in first.iter().chain(&MORE_CHARTS) {
            let e = a11y
                .find_label(name)
                .unwrap_or_else(|| panic!("{name} is not in the a11y tree:\n{}", a11y.dump()));
            assert_eq!(e.node.role, silka_core::access::AccessRole::Image);
            assert!(
                e.node.value.as_ref().is_some_and(|v| !v.is_empty()),
                "{name} must have a summary"
            );
        }
    }

    /// Inside the shell the page is beside a sidebar and below a toolbar; the
    /// tooltip still belongs next to what the pointer is on.
    #[test]
    fn the_tooltip_opens_next_to_the_pointer_inside_the_shell() {
        let theme = Theme::cupertino(Appearance::Light);
        let mut ui = crate::shell::application(theme, crate::catalog::Page::Chart, false)
            .sized(1200.0, 750.0);
        let mut now = std::time::Instant::now();
        let mut run = |ui: &mut AppRuntime, frames: usize| {
            for _ in 0..frames {
                now += std::time::Duration::from_millis(16);
                ui.animate_at(now, crate::shell::forward);
                ui.frame();
            }
        };
        run(&mut ui, 200);
        let chart = chart_box(&ui, LINE_NAME);
        let at = Point::new(chart.min_x() + chart.size.width * 0.3, chart.center().y);
        let move_to = PointerEvent::new(PointerPhase::Move, at, std::time::Duration::ZERO);
        ui.dispatch(&Event::Pointer(move_to));
        run(&mut ui, 60);
        let tree = ui.tree();
        let id = silka_widgets::overlay::topmost(tree).expect("a tooltip");
        let entry: &silka_widgets::overlay::OverlayEntry = tree.node_ref(id).expect("an entry");
        let tip = entry.panel_rect().translated(tree.global_offset(id));
        let sideways = (tip.center().x - at.x).abs();
        assert!(sideways < 30.0, "pointer {at:?}, tooltip {tip:?}");
    }

    #[test]
    fn hover_opens_a_tooltip_through_the_overlay_system() {
        let mut ui = application(Preset::Cupertino, Appearance::Dark);
        ui.frame();

        // Aim at the middle of the first chart's box. The exact point does not
        // matter — that is the whole point of hovering the plot rather than the
        // mark.
        let bounds = ui
            .tree()
            .access_tree(None)
            .find_label(LINE_NAME)
            .expect("the line chart")
            .bounds;
        let center = Point::new(
            bounds.origin.x + bounds.size.width * 0.5,
            bounds.origin.y + bounds.size.height * 0.5,
        );
        ui.dispatch(&Event::Pointer(PointerEvent::new(
            PointerPhase::Move,
            center,
            std::time::Duration::ZERO,
        )));
        ui.frame();

        let visible = silka_widgets::overlay::topmost(ui.tree());
        assert!(
            visible.is_some(),
            "the tooltip must open through the overlay"
        );
    }

    #[test]
    fn the_chart_draws_bars_gridlines_and_labels() {
        let mut ui = application(Preset::Tailwind, Appearance::Light);
        ui.frame();
        let quad = ui
            .scene()
            .commands()
            .iter()
            .filter(|c| matches!(c, Command::Quad(_)))
            .count();
        let glyph = ui
            .scene()
            .commands()
            .iter()
            .filter(|c| matches!(c, Command::GlyphRun(_)))
            .count();
        assert!(quad > 40, "four charts must produce many quads: {quad}");
        assert!(glyph > 20, "axes, legends and titles: {glyph} glyph runs");
    }

    #[test]
    fn values_move_toward_their_target_and_then_stop() {
        // The claim `advance` makes: charts ask for frames while their springs
        // travel, and stop asking the moment they arrive. Driving it through
        // `AppRuntime::animate` is exactly the path `run_app_with` takes, so
        // this test exercises the wiring and not just the crate.
        let mut ui = application(Preset::Cupertino, Appearance::Light);
        ui.frame();
        assert!(silka_chart::is_animating(ui.tree()));

        // A caller-supplied clock, not `Instant::now()`: in a tight loop the
        // real clock advances by microseconds and the spring would never
        // arrive — the very trap §3.5 warns about from the other direction.
        let mut time = std::time::Instant::now();
        let mut frame = 0;
        loop {
            time += std::time::Duration::from_micros(8_333); // 120 Hz
            let dirty = ui.animate_at(time, silka_chart::advance);
            ui.frame();
            frame += 1;
            if !dirty.contains(silka_core::scheduler::Dirty::ANIMATION) || frame > 600 {
                break;
            }
        }
        assert!(frame <= 600, "the chart spring never finishes");
        assert!(!silka_chart::is_animating(ui.tree()));
    }

    #[test]
    fn the_empty_state_is_still_readable() {
        // Emptying the page must not blank it: the message is the state.
        let theme = Theme::cupertino(Appearance::Dark);
        let mut ui = headless_app(theme, move |_cx| {
            let hover = use_signal(|| None::<ChartHover>);
            overlay_layer(column([line(
                &Theme::cupertino(Appearance::Dark),
                Locale::ID_ID,
                0,
                true,
                hover,
            )]))
            .into()
        })
        .sized(600.0, 400.0);
        ui.frame();
        assert!(ui
            .scene()
            .commands()
            .iter()
            .any(|c| matches!(c, Command::GlyphRun(_))));
    }

    // -- pixel proof: the marks are not merely in the scene, they are on screen

    /// Count the pixels inside a logical rect that are neither the page
    /// background nor the chart's own surface, and hash the region.
    ///
    /// Two colours rather than one because a chart sits on a card: the surface
    /// is not "content", so counting it would make an empty chart pass.
    fn snippet(
        img: &silka_renderer::Rgba8Image,
        territory: silka_paint::Rect,
        background: [silka_paint::Color; 2],
    ) -> (u32, u64) {
        let f = |v: f32| (v as f64 * SCALE).round().max(0.0) as u32;
        let mut n = 0u32;
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for y in f(territory.min_y())..f(territory.max_y()).min(img.height()) {
            for x in f(territory.min_x())..f(territory.max_x()).min(img.width()) {
                let p = img.pixel(x, y);
                for c in p {
                    hash ^= c as u64;
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                }
                let near = |color: silka_paint::Color| {
                    let far = |c: u8, token: f32| (c as f32 - token * 255.0).abs() > 24.0;
                    !(far(p[0], color.r) || far(p[1], color.g) || far(p[2], color.b))
                };
                if !near(background[0]) && !near(background[1]) {
                    n += 1;
                }
            }
        }
        (n, hash)
    }

    /// **The test this milestone would otherwise be missing.** Every other test
    /// on this page stops on the CPU side and would stay green with a blank
    /// window — the failure mode this project has already been bitten by three
    /// times (text not drawn in Phase 0; a render tree that could not paint and
    /// signals that triggered nothing in Phase 1).
    ///
    /// So: render the page through the **same** GPU path the window uses, and
    /// count pixels. Three claims, one of them negative:
    ///
    /// 1. The line chart's plot area really has marks in it.
    /// 2. A band of pure page padding really has none — which is what proves
    ///    the sampling threshold is not passing everything by accident.
    /// 3. Changing the dataset really changes those pixels.
    #[test]
    fn chart_marks_really_reach_the_pixels() {
        let Ok(gpu) = silka_renderer::Gpu::headless() else {
            eprintln!("skipped: no GPU for headless rendering");
            return;
        };

        // The **ambient** engine, not a second one: the camera has to upload
        // the very atlas the layout measured against (§3.3).
        let fonts = active_fonts();
        let theme = Theme::cupertino(Appearance::Dark);
        let mut ui = application_with(Preset::Cupertino, Appearance::Dark);
        ui.frame();
        // Springs settled: what is measured is the finished chart, not a frame
        // caught halfway through its entrance.
        finish(&mut ui);

        let mut target = silka_renderer::OffscreenTarget::new(
            &gpu,
            silka_renderer::SurfaceGeometry::from_logical(VIEWPORT, SCALE),
        )
        .expect("target headless");
        let draw = |ui: &AppRuntime, target: &mut silka_renderer::OffscreenTarget| {
            fonts
                .with(|engine| target.render_with_glyphs(&gpu, ui.scene(), engine))
                .expect("render the chart page")
        };

        let background = [theme.color.background, theme.color.surface];
        let bounds = chart_box(&ui, LINE_NAME);

        let before = draw(&ui, &mut target);
        let (n0, h0) = snippet(&before, bounds, background);
        assert!(
            n0 > 500,
            "the line chart is barely drawn: only {n0} non-background pixels"
        );

        // Negative control: the page's top padding, above the title, must be
        // exactly background.
        let empty = silka_paint::Rect::new(0.0, 0.0, VIEWPORT.width, theme.space(4.0));
        assert_eq!(
            snippet(&before, empty, background).0,
            0,
            "wrong sample threshold: the empty band already has non-background pixels"
        );

        // A new dataset must move pixels, not merely state.
        let button = chart_box(&ui, DATA_BUTTON).center();
        click(&mut ui, button);
        ui.frame();
        finish(&mut ui);

        let after = draw(&ui, &mut target);
        let (n1, h1) = snippet(&after, bounds, background);
        assert!(
            n1 > 500,
            "the chart disappeared after the data changed: {n1} pixels"
        );
        assert_ne!(h0, h1, "the new data did not change a single pixel");
    }

    /// Put every chart spring at its destination, then draw the frame.
    ///
    /// `AppRuntime::animate` is the only door to a mutable tree, and it is also
    /// the door the real shell uses — so settling this way exercises the same
    /// wiring rather than reaching around it.
    fn finish(ui: &mut AppRuntime) {
        ui.animate(|tree, _tick| {
            silka_chart::settle(tree);
            silka_core::scheduler::Dirty::PAINT
        });
        ui.frame();
    }

    /// One full click through the input layer: move, press, release.
    fn click(ui: &mut AppRuntime, point: Point) {
        use silka_core::input::PointerButton;
        let t = std::time::Duration::from_millis(10);
        ui.dispatch(&Event::Pointer(PointerEvent::new(
            PointerPhase::Move,
            point,
            t,
        )));
        ui.dispatch(&Event::Pointer(
            PointerEvent::new(PointerPhase::Down, point, t).button(PointerButton::Primary),
        ));
        ui.dispatch(&Event::Pointer(
            PointerEvent::new(PointerPhase::Up, point, t).button(PointerButton::Primary),
        ));
    }

    /// A **visual review aid**, not a gate — hence `#[ignore]`.
    ///
    /// Renders the page in both presets through the real GPU path and drops the
    /// raw RGBA into the temp directory, so a human (or a golden-image job,
    /// §9.5) can look at what the pixel counters above only measure. Counting
    /// pixels proves something is drawn; it cannot tell you that an axis is
    /// speaking two units at once, which is exactly the kind of thing that
    /// looking finds in five seconds.
    ///
    /// ```text
    /// cargo test -p silka-gallery chart::tests::write_snapshots_for_review -- --ignored
    /// ```
    #[test]
    #[ignore = "a visual review aid, not a gate"]
    fn write_snapshots_for_review() {
        let Ok(gpu) = silka_renderer::Gpu::headless() else {
            eprintln!("skipped: no GPU for headless rendering");
            return;
        };
        for (name, preset, appearance) in [
            ("cupertino-dark", Preset::Cupertino, Appearance::Dark),
            ("tailwind-light", Preset::Tailwind, Appearance::Light),
        ] {
            // Real system fonts here, unlike every other test on this page: the
            // point is to see what a user sees, not to be deterministic.
            let fonts = silka_widgets::Fonts::new();
            silka_widgets::install_fonts(&fonts);
            let mut ui = application_with(preset, appearance);
            ui.frame();
            finish(&mut ui);
            let mut target = silka_renderer::OffscreenTarget::new(
                &gpu,
                silka_renderer::SurfaceGeometry::from_logical(VIEWPORT, SCALE),
            )
            .expect("target headless");
            let img = fonts
                .with(|m| target.render_with_glyphs(&gpu, ui.scene(), m))
                .expect("render the chart page");
            // width, height, then raw RGBA — no PNG encoder is worth a
            // dependency for a debugging aid.
            let mut buf = Vec::with_capacity(img.pixels().len() + 8);
            buf.extend_from_slice(&img.width().to_le_bytes());
            buf.extend_from_slice(&img.height().to_le_bytes());
            buf.extend_from_slice(img.pixels());
            let path = std::env::temp_dir().join(format!("silka-chart-{name}.rgba"));
            std::fs::write(&path, buf).expect("write the snapshot");
            eprintln!("snapshot: {}", path.display());
        }
    }

    #[test]
    fn the_data_is_deterministic_so_the_tests_do_not_flake() {
        // "New data" has to be reproducible, otherwise every test on this page
        // becomes a coin flip.
        let a = daily(7);
        let b = daily(7);
        assert_eq!(a.len(), DAY);
        assert!(a.iter().zip(&b).all(|(x, y)| x.entering == y.entering));
        assert!(daily(8)
            .iter()
            .zip(&a)
            .any(|(x, y)| x.entering != y.entering));
        let _ = Size::ZERO;
    }
}
