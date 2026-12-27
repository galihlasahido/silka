//! The marks that are not lines or bars: dots, candles, cells, stacked bands,
//! and the parts of a whole.

use silka_core::tree::PaintCtx;
use silka_paint::{Color, Corners, LineCap, LineJoin, Point, Quad, Rect, Size, Stroke};

use super::{ChartBox, Mark, Part};
use crate::format::NumberFormat;
use crate::model::{ChartKind, GaugeZone, PlotGeometry};
use crate::stroke::{self, COLUMN_STEP};
use crate::tooltip::{ChartHover, HoverEntry};
use crate::treemap::squarify;

/// The total of one series, and its tiles as (series, point, value).
type TileGroup = (f64, Vec<(usize, usize, f64)>);

/// Ring thickness as a share of the donut's radius.
const RING: f32 = 0.32;
/// The width of the strokes a pie slice is filled with, in points.
const WEDGE_STROKE: f32 = 2.0;
/// The same for a gauge, which is read by its length and can be slimmer.
const RING_GAUGE: f32 = 0.2;
/// How much of a turn a gauge covers: three quarters, open at the bottom.
const GAUGE_SWEEP: f32 = std::f32::consts::PI * 1.5;
/// How strongly the empty part of a gauge is tinted.
const GAUGE_TRACK: f32 = 0.2;
/// The longest arc drawn as one straight piece, in radians.
const ARC_STEP: f32 = 0.03;
/// How strongly a treemap tile is tinted: enough to tell the groups apart, and
/// little enough that the label ink stays readable on all of them.
const TILE_TINT: f32 = 0.32;

impl ChartBox {
    // -- legend --------------------------------------------------------------

    /// What the legend lists, which is not always the series.
    pub(super) fn legend_entries(&self) -> Vec<(String, Color)> {
        let series = || {
            self.data
                .series
                .iter()
                .enumerate()
                .map(|(i, s)| (s.name.clone(), self.style.series_color(i, s.color)))
                .collect()
        };
        match self.spec.kind {
            ChartKind::Donut | ChartKind::Pie => self
                .part_values()
                .into_iter()
                .map(|(s, i, _)| (self.point_name(i), self.part_color(s, i)))
                .collect(),
            ChartKind::Candlestick => vec![
                ("Up".into(), self.style.palette.slot(0)),
                ("Down".into(), self.style.palette.slot(1)),
            ],
            ChartKind::Gauge => self
                .spec
                .zones
                .iter()
                .map(|z| (z.name.clone(), z.color))
                .collect(),
            // The key to a ramp is its ends and its middle.
            ChartKind::Heatmap => {
                let (lo, hi) = self.data.value_domain(false);
                [0.0, 0.5, 1.0]
                    .iter()
                    .map(|t| {
                        let value = lo + (hi - lo) * t;
                        (self.format_value(value), self.style.ramp(*t as f32))
                    })
                    .collect()
            }
            _ => series(),
        }
    }

    pub(super) fn paint_swatches(&self, ctx: &mut PaintCtx<'_>) {
        let corners = Corners::uniform(self.style.swatch_size * 0.25, self.style.bar_corners.style);
        for s in &self.swatches {
            ctx.quad(Quad::new(s.rect).background(s.color).corners(corners));
        }
    }

    fn format_value(&self, value: f64) -> String {
        self.spec.value_format.format(value, &self.spec.locale)
    }

    fn point_name(&self, index: usize) -> String {
        self.data
            .label(index, &self.spec.locale, &self.spec.category_format)
    }

    // -- dots ----------------------------------------------------------------

    fn dot_radius(&self, series: usize, index: usize) -> f32 {
        let smallest = self.style.marker_size * 0.5;
        let largest = self
            .data
            .series
            .iter()
            .flat_map(|s| s.sizes.iter().copied())
            .filter(|v| v.is_finite())
            .fold(0.0f64, f64::max);
        let size = self.data.series[series].sizes.get(index).copied();
        match size {
            // Area, not radius, is what the eye compares.
            Some(v) if v > 0.0 && largest > 0.0 => {
                ((v / largest).sqrt() as f32 * self.style.bubble_radius).max(smallest)
            }
            Some(_) => smallest,
            None => smallest * 1.35,
        }
    }

    /// Every dot as (series, index, center, radius), largest first so a small
    /// one is never buried under a big one.
    fn dots(&self, geometry: &PlotGeometry) -> Vec<(usize, usize, Point, f32)> {
        let mut out = Vec::new();
        // A dot exactly on the last tick is still on the chart.
        let plot = geometry.plot.deflate(silka_paint::Insets::all(-0.5));
        for si in 0..self.data.series.len() {
            for i in 0..self.data.len() {
                let Some(v) = self.drawn_value(si, i) else {
                    continue;
                };
                let p = geometry.point(i, self.data.x[i], v);
                if plot.contains(p) {
                    out.push((si, i, p, self.dot_radius(si, i)));
                }
            }
        }
        out.sort_by(|a, b| b.3.total_cmp(&a.3));
        out
    }

    pub(super) fn paint_dots(&self, ctx: &mut PaintCtx<'_>, geometry: &PlotGeometry) {
        for (si, _, p, r) in self.dots(geometry) {
            let color = self.style.series_color(si, self.data.series[si].color);
            let bubble = !self.data.series[si].sizes.is_empty();
            ctx.quad(
                Quad::new(stroke::marker_rect(p, r * 2.0))
                    .background(if bubble {
                        color.with_alpha(color.a * 0.72)
                    } else {
                        color
                    })
                    .corners(self.round(r))
                    .border(self.style.hover_ring * 0.5, self.style.segment_gap_color),
            );
        }
    }

    fn round(&self, radius: f32) -> Corners {
        Corners::uniform(radius, silka_paint::CornerStyle::Arc)
    }

    // -- candles -------------------------------------------------------------

    /// The series of a candle, in the order `candlestick_chart` adds them.
    const OPEN: usize = 0;
    const HIGH: usize = 1;
    const LOW: usize = 2;
    const CLOSE: usize = 3;

    fn is_rising(&self, index: usize) -> bool {
        let value = |s: usize| self.data.series.get(s).and_then(|s| s.value(index));
        value(Self::CLOSE) >= value(Self::OPEN)
    }

    /// Blue up, orange down: the pair stays apart for every kind of color
    /// vision, which the customary green and red do not.
    pub(super) fn candle_color(&self, index: usize) -> Color {
        self.style.palette.slot(usize::from(!self.is_rising(index)))
    }

    pub(super) fn paint_candles(&self, ctx: &mut PaintCtx<'_>, geometry: &PlotGeometry) {
        let band = geometry.category.band_width(self.data.len());
        let width = (band * 0.8).min(self.style.marker_size * 3.0);
        let line = self.style.line_width * 0.75;
        for i in 0..self.data.len() {
            let v = |s| self.drawn_value(s, i);
            let (Some(open), Some(high), Some(low), Some(close)) =
                (v(Self::OPEN), v(Self::HIGH), v(Self::LOW), v(Self::CLOSE))
            else {
                continue;
            };
            let color = self.candle_color(i);
            let center = geometry.category.position(i, self.data.x[i]);
            let wick = geometry.bar_rect(center, line, low, high);
            let body = geometry.bar_rect(center, width, open, close);
            if let Some(r) = wick.intersect(geometry.plot) {
                ctx.quad(Quad::new(r).background(color));
            }
            if let Some(r) = body.intersect(geometry.plot) {
                let fill = if self.is_rising(i) {
                    self.style.segment_gap_color
                } else {
                    color
                };
                ctx.quad(
                    Quad::new(r)
                        .background(fill)
                        .border(line.min(r.size.min_side() * 0.5), color)
                        .corners(self.round(line).clamp_to(r.size)),
                );
            }
        }
    }

    // -- cells ---------------------------------------------------------------

    fn cell(&self, geometry: &PlotGeometry, series: usize, index: usize) -> Option<Rect> {
        let rows = geometry.rows.as_ref()?;
        let (w, h) = (
            geometry.category.band_width(self.data.len()),
            rows.band_width(),
        );
        let x = geometry.category.position(index, *self.data.x.get(index)?);
        // The gap is part of the cell's own share, so the grid stays regular.
        let gap = self.style.segment_gap.min(w * 0.25).min(h * 0.25);
        Some(Rect::new(
            x - (w - gap) * 0.5,
            rows.center(series) - (h - gap) * 0.5,
            w - gap,
            h - gap,
        ))
    }

    pub(super) fn paint_cells(&self, ctx: &mut PaintCtx<'_>, geometry: &PlotGeometry) {
        let (lo, hi) = self.data.value_domain(false);
        let span = if hi > lo { hi - lo } else { 1.0 };
        for si in 0..self.data.series.len() {
            for i in 0..self.data.len() {
                let (Some(v), Some(r)) = (self.drawn_value(si, i), self.cell(geometry, si, i))
                else {
                    continue;
                };
                let corners = self.style.bar_corners;
                ctx.quad(
                    Quad::new(r)
                        .background(self.style.ramp(((v - lo) / span) as f32))
                        .corners(
                            Corners::uniform(self.style.segment_gap, corners.style)
                                .clamp_to(r.size),
                        ),
                );
            }
        }
    }

    // -- stacked bands -------------------------------------------------------

    pub(super) fn paint_bands(&self, ctx: &mut PaintCtx<'_>, geometry: &PlotGeometry) {
        let n = self.data.len();
        let edge = |totals: &[f64]| -> Vec<Point> {
            (0..n)
                .map(|i| geometry.point(i, self.data.x[i], totals[i]))
                .collect()
        };
        let mut totals = vec![0.0f64; n];
        let mut lower = edge(&totals);
        for (si, series) in self.data.series.iter().enumerate() {
            for (i, total) in totals.iter_mut().enumerate() {
                *total += self.drawn_value(si, i).unwrap_or(0.0);
            }
            let upper = edge(&totals);
            let ends = stroke::extent(&upper);
            let color = self.style.series_color(si, series.color);
            for (top, bottom) in upper.windows(2).zip(lower.windows(2)) {
                paint_band_piece(ctx, geometry.plot, top, bottom, ends, color);
            }
            // The page's own color between two bands, as between bar segments.
            let mut line = Stroke::with_capacity(
                self.style.segment_gap_color,
                self.style.segment_gap * 0.75,
                n,
            )
            .cap(LineCap::Butt)
            .join(LineJoin::Round)
            .clip(geometry.plot);
            line.extend(upper.iter().copied());
            if n >= 2 {
                ctx.stroke(line);
            }
            lower = upper;
        }
    }

    // -- parts of a whole ----------------------------------------------------

    /// (series, index, value) of everything that has a share.
    fn part_values(&self) -> Vec<(usize, usize, f64)> {
        let mut out = Vec::new();
        for (si, s) in self.data.series.iter().enumerate() {
            for i in 0..self.data.len() {
                if let Some(v) = s.value(i).filter(|v| *v > 0.0) {
                    out.push((si, i, v));
                }
            }
        }
        out
    }

    fn part_color(&self, series: usize, index: usize) -> Color {
        match self.spec.kind {
            ChartKind::Donut | ChartKind::Pie => self.style.palette.slot(index),
            _ => self
                .style
                .series_color(series, self.data.series[series].color),
        }
    }

    fn whole(&self) -> f64 {
        self.part_values().iter().map(|p| p.2).sum()
    }

    fn share(&self, value: f64) -> String {
        NumberFormat::Percent(0).format(value / self.whole(), &self.spec.locale)
    }

    pub(super) fn place_parts(&mut self, content: Rect) {
        match self.spec.kind {
            ChartKind::Donut | ChartKind::Pie => self.place_ring(content),
            ChartKind::Gauge => self.place_gauge(content),
            _ => self.place_tiles(content),
        }
    }

    /// How much of the radius a slice covers, from the outside in.
    fn ring(&self) -> f32 {
        match self.spec.kind {
            ChartKind::Pie => 1.0,
            _ => RING,
        }
    }

    fn place_ring(&mut self, content: Rect) {
        let side = content.size.min_side();
        let c = content.center();
        let rect = Rect::new(c.x - side * 0.5, c.y - side * 0.5, side, side);
        self.parts = self
            .part_values()
            .into_iter()
            .map(|(series, index, _)| Part {
                series,
                index,
                rect,
            })
            .collect();

        let total = self.format_value(self.whole());
        let style = self.style.title_text.clone();
        let size = self.measure(&total, &style);
        if size.width < side * (1.0 - self.ring()) * 0.95 {
            let at = Point::new(c.x - size.width * 0.5, c.y - size.height * 0.5);
            self.push_label(&total, at, self.style.label, &style);
        }
    }

    fn place_tiles(&mut self, content: Rect) {
        // Two levels: the groups divide the box, then the tiles divide their
        // group, largest first at both levels.
        let mut groups: Vec<TileGroup> = Vec::new();
        for si in 0..self.data.series.len() {
            let mut own: Vec<_> = self
                .part_values()
                .into_iter()
                .filter(|p| p.0 == si)
                .collect();
            own.sort_by(|a, b| b.2.total_cmp(&a.2));
            groups.push((own.iter().map(|p| p.2).sum(), own));
        }
        groups.sort_by(|a, b| b.0.total_cmp(&a.0));
        let sums: Vec<f64> = groups.iter().map(|g| g.0).collect();
        for ((_, own), area) in groups.iter().zip(squarify(&sums, content)) {
            let values: Vec<f64> = own.iter().map(|p| p.2).collect();
            for ((series, index, _), rect) in own.iter().zip(squarify(&values, area)) {
                self.parts.push(Part {
                    series: *series,
                    index: *index,
                    rect,
                });
            }
        }

        let (name_style, value_style) =
            (self.style.legend_text.clone(), self.style.tick_text.clone());
        let inset = self.style.tick_gap;
        for part in self.parts.clone() {
            let room = Size::new(
                part.rect.size.width - inset * 2.0,
                part.rect.size.height - inset * 2.0,
            );
            let x = |width: f32| {
                if self.rtl {
                    part.rect.max_x() - inset - width
                } else {
                    part.rect.min_x() + inset
                }
            };
            let name = self.point_name(part.index);
            let size = self.measure(&name, &name_style);
            if size.width > room.width || size.height > room.height {
                // A clipped name is worse than none; the tooltip has it.
                continue;
            }
            let y = part.rect.min_y() + inset;
            let at = Point::new(x(size.width), y);
            let value = self.data.series[part.series]
                .value(part.index)
                .map(|v| self.format_value(v))
                .unwrap_or_default();
            let below = self.measure(&value, &value_style);
            let below_at = Point::new(x(below.width), y + size.height);
            self.push_label(&name, at, self.style.label, &name_style);
            if below.width <= room.width && size.height + below.height <= room.height {
                self.push_label(&value, below_at, self.style.label, &value_style);
            }
        }
    }

    /// The angles of every slice, clockwise from the top.
    fn slices(&self) -> Vec<(Part, f32, f32)> {
        let drawn: Vec<f64> = self
            .parts
            .iter()
            .map(|p| self.drawn_value(p.series, p.index).unwrap_or(0.0).max(0.0))
            .collect();
        // Against the final total, so the ring sweeps open; never past a full
        // turn while a change is on its way.
        let whole = self.whole().max(drawn.iter().sum()).max(f64::EPSILON);
        let mut at = 0.0f64;
        self.parts
            .iter()
            .zip(drawn)
            .map(|(part, v)| {
                let start = at / whole;
                at += v;
                let turn = std::f64::consts::TAU;
                (*part, (start * turn) as f32, (at / whole * turn) as f32)
            })
            .collect()
    }

    pub(super) fn paint_parts(&self, ctx: &mut PaintCtx<'_>) {
        if self.parts.is_empty() {
            return;
        }
        match self.spec.kind {
            ChartKind::Donut => return self.paint_ring(ctx),
            ChartKind::Pie => return self.paint_pie(ctx),
            ChartKind::Gauge => return self.paint_gauge(ctx),
            _ => {}
        }
        for part in &self.parts {
            let target = self.data.series[part.series]
                .value(part.index)
                .unwrap_or(0.0);
            let drawn = self.drawn_value(part.series, part.index).unwrap_or(0.0);
            let grown = if target > 0.0 {
                (drawn / target).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let gap = self.style.segment_gap;
            let c = part.rect.center();
            let size = Size::new(
                (part.rect.size.width - gap).max(1.0) * grown,
                (part.rect.size.height - gap).max(1.0) * grown,
            );
            let r = Rect::new(
                c.x - size.width * 0.5,
                c.y - size.height * 0.5,
                size.width,
                size.height,
            );
            let hovered = self.hover.is_some_and(|m| m.is(part.series, part.index));
            let color = self.part_color(part.series, part.index);
            let tint = if hovered { TILE_TINT * 1.5 } else { TILE_TINT };
            ctx.quad(
                Quad::new(r)
                    .background(self.style.segment_gap_color.lerp(color, tint))
                    .corners(self.style.bar_corners.clamp_to(r.size)),
            );
        }
    }

    fn paint_ring(&self, ctx: &mut PaintCtx<'_>) {
        let slices = self.slices();
        let several = slices.len() > 1;
        for (part, from, to) in slices {
            let radius = part.rect.size.min_side() * 0.5;
            let width = radius * RING;
            let middle = radius - width * 0.5;
            if middle <= 0.0 {
                continue;
            }
            let half_gap = if several {
                (self.style.segment_gap * 0.5 / middle).min((to - from) * 0.25)
            } else {
                0.0
            };
            let (from, to) = (from + half_gap, to - half_gap);
            if to - from <= 0.001 {
                continue;
            }
            let mut color = self.part_color(part.series, part.index);
            if self.hover.is_some_and(|m| !m.is(part.series, part.index)) {
                // Mixed, not translucent: the pieces of an arc overlap.
                color = self.style.segment_gap_color.lerp(color, 0.35);
            }
            paint_arc(ctx, part.rect.center(), middle, width, (from, to), color);
        }
    }

    fn paint_pie(&self, ctx: &mut PaintCtx<'_>) {
        let slices = self.slices();
        for (part, from, to) in &slices {
            let mut color = self.part_color(part.series, part.index);
            if self.hover.is_some_and(|m| !m.is(part.series, part.index)) {
                color = self.style.segment_gap_color.lerp(color, 0.35);
            }
            let radius = part.rect.size.min_side() * 0.5;
            paint_wedge(ctx, part.rect.center(), radius, (*from, *to), color);
        }
        // Nothing to separate, or not open yet.
        let turn: f32 = slices.iter().map(|(_, from, to)| to - from).sum();
        if slices.len() < 2 || turn < 0.05 {
            return;
        }
        // The gaps go on top, from the middle outwards. That also hides what the
        // slices spill over each other where they are narrower than one stroke.
        for (part, from, _) in &slices {
            let (c, radius) = (part.rect.center(), part.rect.size.min_side() * 0.5);
            let end = Point::new(c.x + radius * from.sin(), c.y - radius * from.cos());
            let gap = self.style.segment_gap.max(WEDGE_STROKE);
            ctx.stroke(Stroke::line(c, end, self.style.segment_gap_color, gap).cap(LineCap::Butt));
        }
    }

    // -- gauge ---------------------------------------------------------------

    /// How far along the dial `value` is, from 0 to 1.
    fn dial_position(&self, value: f64) -> f32 {
        let (least, most) = self.spec.range;
        let span = most - least;
        if span == 0.0 || !value.is_finite() {
            return 0.0;
        }
        ((value - least) / span).clamp(0.0, 1.0) as f32
    }

    /// The zone `value` is in; past the last one, the last one.
    fn zone_of(&self, value: f64) -> Option<&GaugeZone> {
        let zones = &self.spec.zones;
        zones.iter().find(|z| value <= z.up_to).or(zones.last())
    }

    fn gauge_value(&self) -> Option<f64> {
        self.data.series.first()?.value(0)
    }

    fn place_gauge(&mut self, content: Rect) {
        let ticks = self.style.tick_text.clone();
        let (least, most) = self.spec.range;
        let ends = [least, most].map(|v| self.format_value(v));
        let sizes = [
            self.measure(&ends[0], &ticks),
            self.measure(&ends[1], &ticks),
        ];
        let below = self.style.tick_gap + sizes[0].height.max(sizes[1].height);

        // The dial is open at the bottom, so it is less tall than it is wide.
        let drop = -(GAUGE_SWEEP * 0.5).cos();
        let radius = (content.size.width * 0.5)
            .min((content.size.height - below) / (1.0 + drop))
            .max(0.0);
        let tall = radius * (1.0 + drop) + below;
        let c = Point::new(
            content.center().x,
            content.min_y() + (content.size.height - tall).max(0.0) * 0.5 + radius,
        );
        self.parts = vec![Part {
            series: 0,
            index: 0,
            rect: stroke::marker_rect(c, radius * 2.0),
        }];
        if radius <= 0.0 {
            return;
        }

        // The limits, each under its own end of the dial.
        let out = (GAUGE_SWEEP * 0.5).sin() * radius * (1.0 - RING_GAUGE * 0.5);
        let mirror = if self.rtl { -1.0 } else { 1.0 };
        for ((text, size), side) in ends.iter().zip(sizes).zip([-mirror, mirror]) {
            let at = Point::new(
                c.x + out * side - size.width * 0.5,
                c.y + radius * drop + self.style.tick_gap,
            );
            self.push_label(text, at, self.style.tick_label, &ticks);
        }

        let value = self.gauge_value();
        let text = value.map_or("–".to_string(), |v| self.format_value(v));
        let zone = value.and_then(|v| self.zone_of(v)).map(|z| z.name.clone());
        let room = radius * 2.0 * (1.0 - RING_GAUGE) * 0.9;
        let mut figure = self.style.figure_text.clone();
        if self.measure(&text, &figure).width > room {
            figure = self.style.title_text.clone();
        }
        let size = self.measure(&text, &figure);
        let at = Point::new(c.x - size.width * 0.5, c.y - size.height * 0.5);
        self.push_label(&text, at, self.style.label, &figure);
        if let Some(name) = zone {
            let style = self.style.legend_text.clone();
            let below = self.measure(&name, &style);
            if below.width <= room {
                let at = Point::new(c.x - below.width * 0.5, at.y + size.height);
                self.push_label(&name, at, self.style.tick_label, &style);
            }
        }
    }

    fn paint_gauge(&self, ctx: &mut PaintCtx<'_>) {
        let Some(part) = self.parts.first() else {
            return;
        };
        let radius = part.rect.size.min_side() * 0.5;
        let width = radius * RING_GAUGE;
        let middle = radius - width * 0.5;
        if middle <= 0.0 {
            return;
        }
        let c = part.rect.center();
        let angles = |from: f32, to: f32| {
            let at = |t: f32| (t - 0.5) * GAUGE_SWEEP;
            if self.rtl {
                (at(1.0 - to), at(1.0 - from))
            } else {
                (at(from), at(to))
            }
        };
        let faint = |color: Color| self.style.segment_gap_color.lerp(color, GAUGE_TRACK);

        // The whole dial first, each zone in its own faint color.
        let plain = self.style.series_color(0, self.data.series[0].color);
        if self.spec.zones.is_empty() {
            paint_arc(ctx, c, middle, width, angles(0.0, 1.0), faint(plain));
        }
        let gap = self.style.segment_gap * 0.5 / (middle * GAUGE_SWEEP);
        let mut from = 0.0;
        let last = self.spec.zones.len().saturating_sub(1);
        for (i, zone) in self.spec.zones.iter().enumerate() {
            let to = if i == last {
                1.0
            } else {
                self.dial_position(zone.up_to).max(from)
            };
            let start = if i == 0 { from } else { from + gap };
            let end = if i == last { to } else { to - gap };
            paint_arc(ctx, c, middle, width, angles(start, end), faint(zone.color));
            from = to;
        }

        // Then the value, in the color of the zone it is really in: a color that
        // changed on the way there would announce zones it only passes through.
        let Some(value) = self.gauge_value() else {
            return;
        };
        let color = self.zone_of(value).map_or(plain, |z| z.color);
        let shown = self.dial_position(self.drawn_value(0, 0).unwrap_or(value));
        paint_arc(ctx, c, middle, width, angles(0.0, shown), color);
    }

    pub(super) fn gauge_summary(&self) -> String {
        let (least, most) = self.spec.range;
        let value = self.gauge_value();
        let mut out = format!(
            "gauge, {} on a scale from {} to {}",
            value.map_or("no value".to_string(), |v| self.format_value(v)),
            self.format_value(least),
            self.format_value(most),
        );
        if let Some(zone) = value.and_then(|v| self.zone_of(v)) {
            out.push_str(", ");
            out.push_str(&zone.name);
        }
        out
    }

    pub(super) fn partition_summary(&self) -> String {
        let kind = match self.spec.kind {
            ChartKind::Donut => "donut chart",
            ChartKind::Pie => "pie chart",
            _ => "treemap",
        };
        let mut parts = self.part_values();
        let count = parts.len();
        parts.sort_by(|a, b| b.2.total_cmp(&a.2));
        let largest: Vec<String> = parts
            .iter()
            .take(6)
            .map(|(_, i, v)| format!("{} {}", self.point_name(*i), self.share(*v)))
            .collect();
        format!(
            "{kind}, {count} parts, {} in total: {}",
            self.format_value(self.whole()),
            largest.join(", ")
        )
    }

    // -- hover ---------------------------------------------------------------

    /// What the pointer is on.
    pub(super) fn mark_at(&self, at: Point) -> Option<Mark> {
        let on = |series, index| Mark {
            index,
            series: Some(series),
        };
        if matches!(self.spec.kind, ChartKind::Donut | ChartKind::Pie) {
            let ring = self.parts.first()?.rect;
            let (dx, dy) = (at.x - ring.center().x, at.y - ring.center().y);
            let distance = dx.hypot(dy);
            let radius = ring.size.min_side() * 0.5;
            if distance > radius || distance < radius * (1.0 - self.ring()) {
                return None;
            }
            let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
            return self
                .slices()
                .into_iter()
                .find(|(_, from, to)| (*from..*to).contains(&angle))
                .map(|(p, ..)| on(p.series, p.index));
        }
        if self.spec.kind == ChartKind::Gauge {
            // Everything there is to say is already written on it.
            return None;
        }
        if self.spec.kind == ChartKind::Treemap {
            return self
                .parts
                .iter()
                .find(|p| p.rect.contains(at))
                .map(|p| on(p.series, p.index));
        }

        let geometry = self.geometry.as_ref().filter(|g| g.plot.contains(at))?;
        match self.spec.kind {
            // The nearest dot, from further away than anyone can miss it by.
            ChartKind::Scatter => self
                .dots(geometry)
                .into_iter()
                .map(|(s, i, p, r)| (s, i, (p.x - at.x).hypot(p.y - at.y) - r))
                .filter(|d| d.2 <= self.style.bubble_radius)
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(s, i, _)| on(s, i)),
            ChartKind::Heatmap => {
                let index = geometry.index_at(at, &self.data)?;
                let series = geometry.rows.as_ref()?.index_at(at.y)?;
                self.data.series.get(series)?.value(index)?;
                Some(on(series, index))
            }
            _ => Some(Mark {
                index: geometry.index_at(at, &self.data)?,
                series: None,
            }),
        }
    }

    /// The box of one mark, in the node's own coordinates.
    fn mark_rect(&self, mark: Mark) -> Option<Rect> {
        let series = mark.series?;
        match self.spec.kind {
            ChartKind::Donut | ChartKind::Pie => {
                let (part, from, to) = self
                    .slices()
                    .into_iter()
                    .find(|(p, ..)| mark.is(p.series, p.index))?;
                let radius = part.rect.size.min_side() * 0.5;
                let (middle, angle) = (radius * (1.0 - self.ring() * 0.5), (from + to) * 0.5);
                let c = part.rect.center();
                let p = Point::new(c.x + middle * angle.sin(), c.y - middle * angle.cos());
                Some(stroke::marker_rect(p, radius * RING * 0.5))
            }
            ChartKind::Treemap => self
                .parts
                .iter()
                .find(|p| mark.is(p.series, p.index))
                .map(|p| p.rect),
            ChartKind::Heatmap => self.cell(self.geometry.as_ref()?, series, mark.index),
            _ => {
                let v = self.data.series.get(series)?.value(mark.index)?;
                let x = *self.data.x.get(mark.index)?;
                let p = self.geometry.as_ref()?.point(mark.index, x, v);
                let r = self.dot_radius(series, mark.index);
                Some(stroke::marker_rect(p, r * 2.0))
            }
        }
    }

    pub(super) fn paint_mark_outline(&self, ctx: &mut PaintCtx<'_>) {
        let Some(r) = self.hover.and_then(|m| self.mark_rect(m)) else {
            return;
        };
        let w = self.style.hover_ring;
        let r = r.deflate(silka_paint::Insets::all(-w));
        let corners = if self.spec.kind == ChartKind::Scatter {
            self.round(r.size.min_side() * 0.5)
        } else {
            Corners::uniform(w * 2.0, self.style.bar_corners.style)
        };
        ctx.quad(
            Quad::new(r)
                .background(Color::TRANSPARENT)
                .corners(corners)
                .border(w, self.style.label),
        );
    }

    pub(super) fn mark_payload(&self, mark: Mark, node_origin: Point) -> Option<ChartHover> {
        let si = mark.series?;
        let series = self.data.series.get(si)?;
        let value = series.value(mark.index)?;
        let entry = |name: &str, value: f64, text: String, color: Color| HoverEntry {
            series: si,
            name: name.to_string(),
            value,
            text,
            color,
        };
        let point = self.point_name(mark.index);
        let text = self.format_value(value);
        let (title, entries) = match self.spec.kind {
            ChartKind::Heatmap => {
                let (lo, hi) = self.data.value_domain(false);
                let t = ((value - lo) / (hi - lo).max(f64::EPSILON)) as f32;
                let color = self.style.ramp(t);
                (series.name.clone(), vec![entry(&point, value, text, color)])
            }
            ChartKind::Scatter => {
                let color = self.style.series_color(si, series.color);
                let mut entries = vec![entry(&series.name, value, text, color)];
                if let Some(size) = series.sizes.get(mark.index) {
                    let text = NumberFormat::Compact.format(*size, &self.spec.locale);
                    entries.push(entry(&self.spec.size_name, *size, text, color));
                }
                (point, entries)
            }
            _ => {
                let text = format!("{text} · {}", self.share(value));
                let color = self.part_color(si, mark.index);
                (point, vec![entry(&series.name, value, text, color)])
            }
        };
        Some(ChartHover {
            index: mark.index,
            title,
            entries,
            anchor: self.mark_rect(mark)?.translated(node_origin),
            layer_origin: Point::ZERO,
            layer_scale: 1.0,
        })
    }
}

/// A thick arc between two angles, clockwise from the top.
fn paint_arc(
    ctx: &mut PaintCtx<'_>,
    c: Point,
    radius: f32,
    width: f32,
    (from, to): (f32, f32),
    color: Color,
) {
    if to - from <= 0.001 {
        return;
    }
    let pieces = ((to - from) / ARC_STEP).ceil().max(1.0) as usize;
    let turn = (to - from) / pieces as f32;
    let on_ring = |a: f32| Point::new(c.x + radius * a.sin(), c.y - radius * a.cos());
    for k in 0..pieces {
        // Every piece but the last reaches under the next one. Pieces that only
        // touch leave a hairline of background between them, and one thick
        // polyline does the same at each of its joints.
        let start = from + turn * k as f32;
        let end = if k + 1 < pieces {
            start + turn * 2.0
        } else {
            to
        };
        let line = Stroke::line(on_ring(start), on_ring(end), color, width);
        ctx.stroke(line.cap(LineCap::Butt));
    }
}

/// A slice of a disc: strokes from the middle to the rim, side by side.
///
/// The first and the last are moved half their width inwards, so both edges of
/// the slice are exact.
fn paint_wedge(
    ctx: &mut PaintCtx<'_>,
    c: Point,
    radius: f32,
    (from, to): (f32, f32),
    color: Color,
) {
    let rim = (to - from) * radius;
    if rim <= 0.05 {
        return;
    }
    let width = WEDGE_STROKE.min(rim);
    // Closer together than they are wide: strokes that only touch leave
    // hairlines.
    let steps = (rim / (width * 0.7)).ceil();
    for k in 0..=steps as usize {
        let t = k as f32 / steps;
        let (sin, cos) = (from + (to - from) * t).sin_cos();
        let aside = width * (0.5 - t);
        let start = Point::new(c.x + cos * aside, c.y + sin * aside);
        let end = Point::new(start.x + radius * sin, start.y - radius * cos);
        ctx.stroke(Stroke::line(start, end, color, width).cap(LineCap::Butt));
    }
}

impl Mark {
    fn is(self, series: usize, index: usize) -> bool {
        self.index == index && self.series == Some(series)
    }
}

/// The part of a band between two neighbouring points, one column at a time.
fn paint_band_piece(
    ctx: &mut PaintCtx<'_>,
    plot: Rect,
    top: &[Point],
    bottom: &[Point],
    ends: (f32, f32),
    color: Color,
) {
    let (x0, x1) = (top[0].x, top[1].x);
    let (lo, hi) = (x0.min(x1), x0.max(x1));
    let at = |edge: &[Point], x: f32| {
        let t = (x - x0) / (x1 - x0);
        edge[0].y + (edge[1].y - edge[0].y) * t
    };
    let (mut x, hi) = stroke::whole_columns(lo, hi, ends.0, ends.1, COLUMN_STEP);
    while x < hi {
        let end = stroke::next_column(x, COLUMN_STEP).min(hi);
        let middle = (x + end) * 0.5;
        let (a, b) = (at(top, middle), at(bottom, middle));
        let r = Rect::new(x, a.min(b), end - x, (a - b).abs());
        if let Some(r) = r.intersect(plot).filter(|r| !r.size.is_empty()) {
            ctx.quad(Quad::new(r).background(color));
        }
        x = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        area_chart_in, candlestick_chart_in, donut_chart_in, gauge_chart_in, heatmap_chart_in,
        pie_chart_in, scatter_chart_in, treemap_chart_in, Candle, ChartBuilder,
    };
    use silka_core::animation::{Motion, Tick};
    use silka_core::input::{Event, InputRouter, PointerEvent, PointerPhase};
    use silka_core::tree::{BoxConstraints, NodeId, RenderTree};
    use silka_core::view::{pad, reconcile, View};
    use silka_paint::{Command, Insets};
    use silka_theme::{Appearance, ColorToken, Theme};
    use silka_widgets::{overlay_layer, Fonts};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    const SIZE: Size = Size::new(400.0, 300.0);

    type Row = (&'static str, f64, f64);
    const ROWS: [Row; 4] = [
        ("a", 40.0, 10.0),
        ("b", 30.0, 25.0),
        ("c", 20.0, 5.0),
        ("d", 10.0, 60.0),
    ];

    fn env() -> (Fonts, Theme) {
        (Fonts::bundled_only(), Theme::cupertino(Appearance::Light))
    }

    fn named(chart: ChartBuilder<Row>) -> ChartBuilder<Row> {
        chart.x_label(|r| r.0.to_string())
    }

    fn tree(view: impl Into<View>) -> RenderTree {
        let mut tree = RenderTree::new();
        reconcile(&mut tree, view);
        tree.layout(BoxConstraints::tight(SIZE));
        crate::settle(&mut tree);
        tree
    }

    fn find(tree: &RenderTree, id: NodeId) -> Option<NodeId> {
        if tree.node_ref::<ChartBox>(id).is_some() {
            return Some(id);
        }
        tree.children(id).iter().find_map(|c| find(tree, *c))
    }

    fn chart(tree: &RenderTree) -> &ChartBox {
        let id = find(tree, tree.root()).expect("a chart");
        tree.node_ref(id).expect("a chart")
    }

    #[test]
    fn a_donut_gives_each_part_its_share_of_the_turn() {
        let (f, t) = env();
        let tree = tree(named(donut_chart_in(&f, &t, ROWS)).y_named("n", |r| r.1));
        let c = chart(&tree);
        let turns: Vec<f32> = c
            .slices()
            .iter()
            .map(|(_, a, b)| (b - a) / std::f32::consts::TAU)
            .collect();
        for (got, want) in turns.iter().zip([0.4, 0.3, 0.2, 0.1]) {
            assert!((got - want).abs() < 0.01, "{turns:?}");
        }
        // Just right of the top is the first part; the hole is nothing.
        let ring = c.parts[0].rect;
        let top = Point::new(ring.center().x + 4.0, ring.min_y() + 6.0);
        assert_eq!(c.mark_at(top).map(|m| m.index), Some(0));
        assert_eq!(c.mark_at(ring.center()), None);
        assert!(c.summary().contains("a 40%"), "{}", c.summary());
    }

    #[test]
    fn a_pie_is_filled_to_the_middle() {
        let (f, t) = env();
        let chart_view = named(pie_chart_in(&f, &t, ROWS)).y_named("n", |r| r.1);
        let mut tree = tree(chart_view.legend(true));
        let c = chart(&tree);
        let legend = c.legend_entries();
        assert_eq!(legend.len(), 4, "one entry for each part");
        assert_eq!(
            (legend[2].0.as_str(), legend[2].1),
            ("c", c.part_color(0, 2))
        );
        let disc = c.parts[0].rect;
        // Clockwise from the top: 40 %, then 30 %.
        for (dx, dy, part) in [(3.0, -30.0, 0), (30.0, 30.0, 0), (-30.0, 30.0, 1)] {
            let at = Point::new(disc.center().x + dx, disc.center().y + dy);
            assert_eq!(c.mark_at(at).map(|m| m.index), Some(part), "{dx} {dy}");
        }
        let outside = Point::new(disc.min_x() + 2.0, disc.min_y() + 2.0);
        assert_eq!(c.mark_at(outside), None);
        assert!(c.summary().starts_with("pie chart"), "{}", c.summary());
        assert!(c.summary().contains("a 40%"), "{}", c.summary());

        // Every part is drawn in a colour of its own.
        let scene = tree.paint();
        let mut colors = Vec::new();
        for command in scene.commands() {
            if let Command::Stroke(s) = command {
                if !colors.contains(&s.color) {
                    colors.push(s.color);
                }
            }
        }
        assert!(colors.len() >= ROWS.len(), "{colors:?}");
    }

    #[test]
    fn a_gauge_names_its_zone_and_keeps_its_value_on_the_dial() {
        let (f, t) = env();
        let gauge = |value: f64| {
            let chart = gauge_chart_in(&f, &t, value)
                .range(0.0, 200.0)
                .zone(100.0, "Fine", ColorToken::Success)
                .zone(200.0, "Hot", ColorToken::Destructive);
            tree(chart)
        };
        for (value, position, zone) in [
            (0.0, 0.0, "Fine"),
            (100.0, 0.5, "Fine"),
            (150.0, 0.75, "Hot"),
            (900.0, 1.0, "Hot"),
        ] {
            let mut tree = gauge(value);
            let c = chart(&tree);
            assert_eq!(c.dial_position(value), position);
            assert!(c.summary().ends_with(zone), "{}", c.summary());
            assert_eq!(c.mark_at(c.parts[0].rect.center()), None);

            // Full color only where there is a value to show.
            let color = c.zone_of(value).unwrap().color;
            let scene = tree.paint();
            let strokes = scene.commands().iter().filter_map(|c| match c {
                Command::Stroke(s) => Some(s),
                _ => None,
            });
            assert_eq!(
                strokes.filter(|s| s.color == color).count() > 0,
                value > 0.0
            );
        }
    }

    #[test]
    fn treemap_groups_stay_together_and_every_tile_answers() {
        let (f, t) = env();
        let tree = tree(
            named(treemap_chart_in(&f, &t, ROWS))
                .y_opt("first", |r| (r.0 < "c").then_some(r.1))
                .y_opt("second", |r| (r.0 >= "c").then_some(r.1)),
        );
        let c = chart(&tree);
        assert_eq!(c.parts.len(), 4);
        for p in &c.parts {
            let hit = c.mark_at(p.rect.center()).expect("a tile");
            assert!(hit.is(p.series, p.index));
        }
        let area = |s: usize| -> f32 {
            let own = c.parts.iter().filter(|p| p.series == s);
            own.map(|p| p.rect.size.width * p.rect.size.height).sum()
        };
        assert!((area(0) / area(1) - 70.0 / 30.0).abs() < 0.05);
    }

    #[test]
    fn a_heatmap_reads_rows_and_columns() {
        let (f, t) = env();
        let tree = tree(
            named(heatmap_chart_in(&f, &t, ROWS))
                .y_named("top", |r| r.1)
                .y_named("bottom", |r| r.2),
        );
        let c = chart(&tree);
        let g = c.geometry().expect("geometry");
        assert_eq!(g.value_ticks[1].label, "bottom");
        let cell = c.cell(g, 1, 3).expect("a cell");
        let mark = c.mark_at(cell.center()).expect("a hit");
        assert!(mark.is(1, 3));
        let hover = c.mark_payload(mark, Point::ZERO).expect("a payload");
        assert_eq!(
            (hover.title.as_str(), hover.entries[0].value),
            ("bottom", 60.0)
        );
    }

    #[test]
    fn bubbles_scale_by_area_and_the_nearest_one_answers() {
        let (f, t) = env();
        let tree = tree(
            scatter_chart_in(&f, &t, ROWS)
                .x(|r| r.1)
                .y_named("y", |r| r.2)
                .size_named("size", |r| r.1),
        );
        let c = chart(&tree);
        assert!((c.dot_radius(0, 0) / c.dot_radius(0, 3) - 2.0).abs() < 0.01);
        let g = c.geometry().expect("geometry");
        assert_eq!(c.dots(g).len(), 4, "no dot falls outside the axes");
        let p = g.point(1, ROWS[1].1, ROWS[1].2);
        let near = Point::new(p.x + c.dot_radius(0, 1) + 3.0, p.y);
        assert_eq!(c.mark_at(near).map(|m| m.index), Some(1));
    }

    #[test]
    fn a_candle_tells_up_from_down_without_color() {
        let (f, t) = env();
        let days = [(10.0, 14.0, 8.0, 12.0), (12.0, 13.0, 7.0, 9.0)];
        let mut tree = tree(
            candlestick_chart_in(&f, &t, days, |d| Candle {
                open: d.0,
                high: d.1,
                low: d.2,
                close: d.3,
            })
            .grid(false),
        );
        let scene = tree.paint();
        let c = chart(&tree);
        assert!(c.is_rising(0) && !c.is_rising(1));
        assert_ne!(c.candle_color(0), c.candle_color(1));
        let bodies: Vec<_> = scene
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::Quad(q) if q.border_width > 0.0 => Some(q.background),
                _ => None,
            })
            .collect();
        assert_eq!(bodies.len(), 2);
        assert_ne!(bodies[0], c.candle_color(0), "a rising body is hollow");
        assert_eq!(bodies[1], c.candle_color(1), "a falling body is filled");
    }

    #[test]
    fn stacked_areas_reach_the_total_and_start_at_zero() {
        let (f, t) = env();
        let tree = tree(
            area_chart_in(&f, &t, ROWS)
                .y_named("one", |r| r.1)
                .y_named("two", |r| r.2)
                .stacked(),
        );
        let g = chart(&tree).geometry().expect("geometry");
        let (lo, hi) = g.value.domain();
        assert!(lo == 0.0 && hi >= 70.0, "{lo}..{hi}");
    }

    /// Every kind draws something, describes itself, and settles.
    #[test]
    fn every_new_kind_is_drawn_and_described() {
        let (f, t) = env();
        let kinds: [(&str, View); 4] = [
            (
                "scatter plot",
                scatter_chart_in(&f, &t, ROWS).y_named("y", |r| r.2).into(),
            ),
            (
                "heatmap",
                heatmap_chart_in(&f, &t, ROWS).y_named("y", |r| r.2).into(),
            ),
            (
                "donut",
                donut_chart_in(&f, &t, ROWS).y_named("y", |r| r.2).into(),
            ),
            (
                "treemap",
                treemap_chart_in(&f, &t, ROWS).y_named("y", |r| r.2).into(),
            ),
        ];
        for (name, view) in kinds {
            let mut tree = tree(view);
            assert!(chart(&tree).summary().starts_with(name));
            assert!(!crate::is_animating(&tree));
            let scene = tree.paint();
            assert!(scene.commands().len() >= 4, "{name}");
        }
    }

    /// The tooltip hangs off the overlay layer, which is beside a sidebar in a
    /// real window, not at its corner.
    #[test]
    fn the_hover_anchor_is_in_the_coordinates_of_its_layer() {
        let (f, t) = env();
        let seen = Rc::new(RefCell::new(None));
        let sink = seen.clone();
        let chart_view = named(donut_chart_in(&f, &t, ROWS))
            .y_named("n", |r| r.1)
            .on_hover(move |h| *sink.borrow_mut() = h);
        let beside = Insets {
            left: 120.0,
            top: 50.0,
            right: 0.0,
            bottom: 0.0,
        };
        let mut tree = tree(pad(beside, overlay_layer(chart_view)));
        let id = find(&tree, tree.root()).expect("a chart");
        let ring = chart(&tree).parts[0].rect;
        let at = Point::new(ring.center().x + 4.0 + 120.0, ring.min_y() + 6.0 + 50.0);
        InputRouter::new().dispatch(
            &mut tree,
            &Event::Pointer(PointerEvent::new(PointerPhase::Move, at, Duration::ZERO)),
        );
        let tick = Tick::manual(Duration::from_millis(16), Motion::Full);
        crate::advance(&mut tree, &tick);

        let hover: ChartHover = seen.borrow().clone().expect("a hover");
        let node = tree.node_ref::<ChartBox>(id).expect("a chart");
        let local = node.mark_rect(node.hover.expect("a mark")).expect("a rect");
        let silka_widgets::overlay::Anchor::Rect(anchor) = hover.anchor() else {
            panic!("no rect to anchor to");
        };
        assert!((anchor.min_x() - local.min_x()).abs() < 0.01);
        assert!((anchor.min_y() - local.min_y()).abs() < 0.01);
    }
}
