//! Packing a [`Scene`] into instance data for the SDF shader.
//!
//! Every geometry and color decision happens **here** — on the CPU, in plain
//! values, testable without a GPU at all. The shader only executes what this
//! module already decided:
//!
//! - per-corner radii are already multiplied by the squircle factor and clamped
//!   against the box size (§3.6: corner geometry is a parameter, not a
//!   constant);
//! - the superellipse exponent is already derived from
//!   [`silka_paint::CornerStyle`];
//! - colors are already moved into the right space for the target format.
//!
//! The upshot is that "the shader draws squircles correctly" can be
//! regression-tested in CI without a GPU, and the only thing left to test
//! visually is the rasterization itself.

use silka_paint::{
    Color, Command, Corners, GlyphFormat, GlyphRun, GlyphSource, ImageQuad, ImageSource, Layer,
    Point, Quad, Rect, Scene, ShadowQuad, Size, Stroke, Transform,
};

/// The instance kind in `params.w` — must match the constants in `sdf.wgsl`.
const KIND_QUAD: f32 = 0.0;
const KIND_SHADOW: f32 = 1.0;
const KIND_GLYPH: f32 = 2.0;
const KIND_STROKE: f32 = 3.0;
const KIND_IMAGE: f32 = 4.0;

/// The atlas selector in `params.x` for glyph instances — mirrors `sdf.wgsl`.
const ATLAS_MASK: f32 = 0.0;
const ATLAS_COLOR: f32 = 1.0;

/// The round-cap flag in `border.x` for stroke instances — mirrors `sdf.wgsl`.
const CAP_FLAT: f32 = 0.0;
const CAP_ROUND: f32 = 1.0;

/// One instance for the SDF shader.
///
/// Its layout is a contract with `sdf.wgsl`: six consecutive `vec4<f32>`, with
/// no hidden padding (all fields are `f32`, `repr(C)`).
///
/// Several slots are **reused per kind** rather than added to. That is a
/// deliberate trade: one instance layout means one pipeline, which means the
/// whole scene — boxes, shadows, text, lines, and bitmaps — still fits in a
/// single draw call. A field that would be zero for 95% of instances is a field
/// that costs bandwidth on every frame.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QuadInstance {
    /// xy = center, zw = half size, in logical points.
    ///
    /// The centre is **already transformed**; the half size is not (see
    /// [`QuadInstance::xform`]).
    pub bounds: [f32; 4],
    /// Radii for top-left, top-right, bottom-right, bottom-left — already
    /// final.
    ///
    /// Reused: **glyph** and **image** instances carry the UV rect
    /// `[u0, v0, u1, v1]` here, and **stroke** instances carry their two
    /// endpoints relative to the instance centre, `[ax, ay, bx, by]`.
    pub radii: [f32; 4],
    /// Fill color (shadow color / text color / stroke color / image tint),
    /// straight alpha.
    pub background: [f32; 4],
    /// Border color, straight alpha.
    ///
    /// Reused: **image** instances carry their corner radii here (a rounded mask,
    /// which is what makes an avatar a circle), and **stroke** instances carry
    /// the round-cap flag in `x`.
    pub border: [f32; 4],
    /// x = border width (glyph: atlas selector; stroke: half width),
    /// y = superellipse exponent, z = sigma, w = kind.
    pub params: [f32; 4],
    /// The linear part of the transform in force, **row major** `[a, c, b, d]`.
    ///
    /// Only vertex positions are mapped by it: the fragment stage keeps working
    /// in untransformed local units, so corner radii, border widths, shadow
    /// sigmas, and stroke widths need no scaling, and rotation needs no special
    /// case at all. Anti-aliasing follows automatically, because it is derived
    /// from screen-space derivatives of the *local* coordinate.
    pub xform: [f32; 4],
}

impl Default for QuadInstance {
    /// All zeros **except an identity transform** — a zero matrix would collapse
    /// every vertex onto the instance centre.
    fn default() -> Self {
        Self {
            bounds: [0.0; 4],
            radii: [0.0; 4],
            background: [0.0; 4],
            border: [0.0; 4],
            params: [0.0; 4],
            xform: [1.0, 0.0, 0.0, 1.0],
        }
    }
}

impl QuadInstance {
    /// The size of one instance in bytes (= the vertex buffer `array_stride`).
    pub const SIZE: usize = core::mem::size_of::<QuadInstance>();

    /// True when this instance can actually produce pixels.
    ///
    /// Used to drop invisible commands before they touch the GPU: zero-sized
    /// boxes, fully transparent colors, zero-width borders, and subtrees whose
    /// transform has collapsed to no area.
    fn is_visible(&self) -> bool {
        let has_area = self.bounds[2] > 0.0 && self.bounds[3] > 0.0;
        let content = self.background[3] > 0.0;
        let line = self.params[0] > 0.0 && self.border[3] > 0.0;
        let det = self.xform[0] * self.xform[3] - self.xform[1] * self.xform[2];
        has_area && (content || line) && det.abs() > 1e-9
    }

    /// Apply a transform: the centre moves, the half size does not, and the
    /// linear part travels to the shader.
    fn transformed(mut self, t: Transform) -> Self {
        let c = t.apply(Point::new(self.bounds[0], self.bounds[1]));
        self.bounds[0] = c.x;
        self.bounds[1] = c.y;
        self.xform = t.linear_row_major();
        self
    }
}

/// The color space the render target expects.
///
/// A `*Srgb` format does the encoding back in hardware, so the shader must
/// write **linear** values. This is the same conversion point, held to the same
/// discipline, as `format::clear_color` — skip it and the whole UI looks washed
/// out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorSpace {
    /// A `*Srgb` target: send linear values.
    Linear,
    /// A non-sRGB target: send the values as they are.
    Srgb,
}

impl ColorSpace {
    fn encode(self, color: Color) -> [f32; 4] {
        match self {
            ColorSpace::Linear => color.to_linear(),
            ColorSpace::Srgb => color.components(),
        }
    }
}

/// A consecutive range of instances sharing one clip rect.
///
/// One batch = one `set_scissor_rect` + one `draw`. A new batch is created
/// **only** when the effective clip changes, so a scene without clipping stays
/// a single draw call as before, and a scroll view adds exactly two batches
/// (the clipped content, then back outside) rather than one per command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InstanceBatch {
    /// The effective clip rect in **absolute logical points**; `None` = no
    /// clipping.
    pub clip: Option<Rect>,
    /// Index of the first instance.
    pub start: u32,
    /// Index one past the last instance.
    pub end: u32,
}

/// Compositing one finished layer back into its parent target.
///
/// Produced by [`Command::PopLayer`]; consumed by `crate::frame`, which runs the
/// blur chain and then draws the layer texture over `bounds`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayerComposite {
    /// The layer target slot holding the composed pixels.
    pub source: usize,
    /// Where to composite them: `None` = the frame's final target, `Some(i)` =
    /// the enclosing layer slot.
    pub into: Option<usize>,
    /// The region to composite, in absolute logical points.
    pub bounds: Rect,
    /// Group opacity.
    pub opacity: f32,
    /// Blur radius in logical points; `0.0` = no blur.
    pub blur: f32,
}

/// One render pass in a frame: a run of batches drawn into one target, optionally
/// followed by compositing that target into its parent.
///
/// A frame without layers is exactly **one** step, which is what keeps the
/// ordinary case identical to what it was before layers existed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FrameStep {
    /// Which target: `None` = the frame's final target, `Some(i)` = layer slot i.
    pub target: Option<usize>,
    /// Index of the first batch in [`DrawList::batches`].
    pub first_batch: u32,
    /// Index one past the last batch.
    pub last_batch: u32,
    /// Set on the step that closes a layer.
    pub composite: Option<LayerComposite>,
    /// True when this step is the **first** use of its target this frame and must
    /// therefore clear it.
    ///
    /// Only ever true for layer targets: the frame's final target is cleared once
    /// with the scene's background colour before any step runs. It matters most
    /// for two *sibling* layers, which share one texture — without it, the second
    /// would inherit the first one's pixels.
    pub clear_target: bool,
}

impl FrameStep {
    /// True when this step records no drawing at all (it may still exist to clear
    /// a target or to composite one).
    pub fn is_empty(&self) -> bool {
        self.last_batch <= self.first_batch
    }
}

/// A layer opened by [`Command::PushLayer`] and not yet closed.
#[derive(Debug, Clone, Copy)]
struct OpenLayer {
    slot: usize,
    layer: Layer,
    parent: Option<usize>,
}

/// Everything in one frame: instances ordered back→front, split into batches by
/// clip rect, and batches grouped into render passes by target.
///
/// Reused across frames (`clear` does not release capacity) so the steady-state
/// frame stays allocation-free (§3.5).
#[derive(Debug, Default)]
pub(crate) struct DrawList {
    instances: Vec<QuadInstance>,
    batches: Vec<InstanceBatch>,
    steps: Vec<FrameStep>,
    /// The clip stack — **only for restoring**, never for intersecting.
    ///
    /// Nested clip intersection is already resolved by `silka-core`: a
    /// `PushClip` carries a rect already intersected with the clip outside it
    /// (see `child_clip` in `core::tree::paint`). All the backend still needs
    /// is the **memory** of the parent rect, because `PopClip` means "go back
    /// to the previous clip" and that rect is not sent again. Without the
    /// stack, two nested scroll views would leak the narrower clip onto
    /// siblings outside the inner viewport.
    stack: Vec<Rect>,
    /// The transform stack. Transforms arrive **already composed** (absolute),
    /// so this too is only a memory of what to restore on pop.
    transforms: Vec<Transform>,
    /// Layers opened and not yet closed.
    open_layers: Vec<OpenLayer>,
    /// The target the currently open step draws into.
    step_target: Option<usize>,
    /// The first batch belonging to the currently open step.
    step_first_batch: u32,
    /// Whether the currently open step is the first use of its target.
    step_clear: bool,
    /// How many layer target slots this frame needs (= the deepest nesting).
    slots_needed: usize,
}

impl DrawList {
    /// All instances in this frame, in draw order.
    pub(crate) fn instances(&self) -> &[QuadInstance] {
        &self.instances
    }

    /// This frame's batches, in draw order.
    pub(crate) fn batches(&self) -> &[InstanceBatch] {
        &self.batches
    }

    /// This frame's render passes, in execution order.
    pub(crate) fn steps(&self) -> &[FrameStep] {
        &self.steps
    }

    /// How many layer targets this frame needs.
    pub(crate) fn layer_slots(&self) -> usize {
        self.slots_needed
    }

    /// True when there is not a single instance to draw.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    fn clear(&mut self) {
        self.instances.clear();
        self.batches.clear();
        self.steps.clear();
        self.stack.clear();
        self.transforms.clear();
        self.open_layers.clear();
        self.step_target = None;
        self.step_first_batch = 0;
        self.step_clear = false;
        self.slots_needed = 0;
    }

    /// The clip rect currently in effect.
    fn clip(&self) -> Option<Rect> {
        self.stack.last().copied()
    }

    /// The transform currently in effect.
    fn transform(&self) -> Transform {
        self.transforms
            .last()
            .copied()
            .unwrap_or(Transform::IDENTITY)
    }

    fn push_clip(&mut self, rect: Rect) {
        // An empty clip is pushed through untouched. `map_rect` takes the
        // bounding box of the four mapped corners, which normalises min/max —
        // so a collapsed viewport (a scroll view at zero height, a rect whose
        // size went negative) would come back out with real *positive* area and
        // let through exactly the content the clip existed to hide. Emptiness
        // survives no transform, so there is nothing to map: keep the rect as
        // it came, and the culling below drops its contents.
        if rect.size.is_empty() {
            self.stack.push(rect);
            return;
        }
        // A scissor rect can only ever be axis aligned, so under rotation the
        // clip grows to the bounding box of the rotated rect: conservative, which
        // is the only safe direction for a clip (it may show too much, never too
        // little).
        self.stack.push(self.transform().map_rect(rect));
    }

    fn pop_clip(&mut self) {
        let exists = self.stack.pop().is_some();
        // `Scene` guarantees these are balanced; if they are not, a frame drawn
        // unclipped beats panicking in the middle of the render path.
        debug_assert!(exists, "PopClip without PushClip");
    }

    fn push_transform(&mut self, transform: Transform) {
        self.transforms.push(transform);
    }

    fn pop_transform(&mut self) {
        let exists = self.transforms.pop().is_some();
        debug_assert!(exists, "PopTransform without PushTransform");
    }

    /// Open a layer: close the current step, then start drawing into a fresh
    /// target.
    ///
    /// The slot is the **nesting depth**, so sibling layers reuse the same
    /// texture one after another and only genuinely nested ones need more than
    /// one.
    fn push_layer(&mut self, layer: Layer) {
        // An invisible layer still gets a slot and a matching pop, so the pairs
        // stay balanced whatever the scene did; `pop_layer` is where its
        // composite is dropped. `Scene::with_layer` never emits one.
        let slot = self.open_layers.len();
        self.open_layers.push(OpenLayer {
            slot,
            layer,
            parent: self.step_target,
        });
        self.close_step(None);
        self.step_target = Some(slot);
        // The first step drawing into this fresh target has to clear it.
        self.step_clear = true;
        self.slots_needed = self.slots_needed.max(slot + 1);
    }

    /// Close the innermost layer and record its composite.
    fn pop_layer(&mut self) {
        let Some(rec) = self.open_layers.pop() else {
            debug_assert!(false, "PopLayer without PushLayer");
            return;
        };
        let composite = rec.layer.is_visible().then_some(LayerComposite {
            source: rec.slot,
            into: rec.parent,
            bounds: rec.layer.bounds,
            opacity: rec.layer.opacity,
            blur: rec.layer.blur_radius(),
        });
        self.close_step(composite);
        self.step_target = rec.parent;
        // Back in the parent, whose target already holds pixels: never clear.
        self.step_clear = false;
    }

    /// Finish the currently open step, recording it when it has anything to do.
    fn close_step(&mut self, composite: Option<LayerComposite>) {
        let last = self.batches.len() as u32;
        let step = FrameStep {
            target: self.step_target,
            first_batch: self.step_first_batch,
            last_batch: last,
            composite,
            clear_target: self.step_clear,
        };
        // A step that neither draws, nor composites, nor clears is not worth a
        // render pass. An EMPTY step that clears is worth one: a layer whose
        // contents start with a nested layer still needs its own texture wiped
        // before anything is composited into it.
        if !step.is_empty() || step.composite.is_some() || step.clear_target {
            self.steps.push(step);
        }
        self.step_first_batch = last;
        // Whatever comes next draws into a target that now holds pixels.
        self.step_clear = false;
    }

    /// Close the frame: any unbalanced layer is still composited, because losing
    /// a panel's pixels is worse than an imperfect frame (§9.7).
    fn finish(&mut self) {
        while !self.open_layers.is_empty() {
            debug_assert!(false, "PushLayer without PopLayer");
            self.pop_layer();
        }
        self.close_step(None);
    }

    /// Add one instance to the currently open batch, opening a new batch when
    /// its clip differs.
    fn push(&mut self, instance: QuadInstance) {
        let instance = instance.transformed(self.transform());
        if !instance.is_visible() {
            return;
        }
        let clip = self.clip();
        // A degenerate clip (a viewport collapsed to zero) cannot let a single
        // pixel through — its instances need never reach the GPU.
        if clip.is_some_and(|c| c.size.is_empty()) {
            return;
        }
        let index = self.instances.len() as u32;
        // Batches never straddle a step boundary: two render passes cannot share
        // one `draw`, so merging across them would draw a layer's contents into
        // its parent as well.
        let can_merge = self.batches.len() as u32 > self.step_first_batch
            && self.batches.last().is_some_and(|b| b.clip == clip);
        if can_merge {
            if let Some(batch) = self.batches.last_mut() {
                batch.end = index + 1;
            }
        } else {
            self.batches.push(InstanceBatch {
                clip,
                start: index,
                end: index + 1,
            });
        }
        self.instances.push(instance);
    }

    fn reserve(&mut self, extra: usize) {
        self.instances.reserve(extra);
    }
}

/// Turn all of a scene's commands into instances, ordered back→front.
///
/// **The order is the contract**: instances are emitted in exactly the scene's
/// command order and all of them are drawn in a single draw call by a single
/// pipeline — so text always lands above the background that precedes it and is
/// never painted over (blending follows primitive order within a draw call).
///
/// `scale_factor` is used to **snap glyph destination boxes to the physical
/// pixel grid**: glyph bitmaps are rasterized at screen resolution (§3.3), so
/// one texel must land exactly on one screen pixel. Without that snapping, text
/// on a 2× display goes soft because it is sampled between two texels. Subpixel
/// *positioning* is not lost along the way: it is already baked into the bitmap
/// the text layer picked, not into the box position.
///
/// [`Command::PushClip`]/[`Command::PopClip`] produce **no** instances: they
/// split the list into [`InstanceBatch`]es that later become GPU scissor rects.
/// The rect is used as-is — nested clip intersection was already done by
/// `silka-core` before the command was created.
///
/// Commands this backend does not support yet are skipped **explicitly** (see
/// the `match` arms below) so that "not implemented" never masquerades as
/// "working" — `Command` is deliberately `#[non_exhaustive]`.
pub(crate) fn fill_draw_list(
    scene: &Scene,
    space: ColorSpace,
    scale_factor: f32,
    glyphs: &dyn GlyphSource,
    images: &dyn ImageSource,
    out: &mut DrawList,
) {
    out.clear();
    out.reserve(scene.len());
    for command in scene.commands() {
        match command {
            Command::Quad(q) => out.push(quad_instance(q, space)),
            Command::Shadow(s) => out.push(shadow_instance(s, space)),
            Command::GlyphRun(r) => fill_glyph_run(r, space, scale_factor, glyphs, out),
            Command::Stroke(s) => fill_stroke(s, space, out),
            Command::Image(i) => fill_image(i, space, images, out),
            Command::PushClip(rect) => out.push_clip(*rect),
            Command::PopClip => out.pop_clip(),
            Command::PushTransform(t) => out.push_transform(*t),
            Command::PopTransform => out.pop_transform(),
            Command::PushLayer(l) => out.push_layer(*l),
            Command::PopLayer => out.pop_layer(),
            // `Command` is deliberately `#[non_exhaustive]`: the vocabulary is
            // still growing. A command without a path here is skipped so the
            // frame still draws — but it MUST show up as a named arm above as
            // soon as the backend supports it, so "not implemented" can never
            // masquerade as "working".
            other => debug_assert!(
                false,
                "draw command not supported by this backend: {other:?}"
            ),
        }
    }
    out.finish();
}

/// The self-allocating version — used by tests and headless tooling.
#[cfg(test)]
pub(crate) fn draw_list_from_scene(
    scene: &Scene,
    space: ColorSpace,
    scale_factor: f32,
    glyphs: &dyn GlyphSource,
) -> DrawList {
    let mut out = DrawList::default();
    fill_draw_list(
        scene,
        space,
        scale_factor,
        glyphs,
        &silka_paint::NoImages,
        &mut out,
    );
    out
}

/// The self-allocating version with an image source — tests only.
#[cfg(test)]
pub(crate) fn draw_list_with_images(
    scene: &Scene,
    space: ColorSpace,
    images: &dyn ImageSource,
) -> DrawList {
    let mut out = DrawList::default();
    fill_draw_list(scene, space, 1.0, &silka_paint::NoGlyphs, images, &mut out);
    out
}

/// One [`GlyphRun`] → one textured quad instance per glyph.
///
/// Every glyph in a run shares one color (the `GlyphRun` contract), so that
/// color is encoded once here rather than per glyph.
fn fill_glyph_run(
    run: &GlyphRun,
    space: ColorSpace,
    scale_factor: f32,
    glyphs: &dyn GlyphSource,
    out: &mut DrawList,
) {
    if run.is_empty() || run.color.a <= 0.0 {
        return;
    }
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let color = space.encode(run.color);
    out.reserve(run.len());
    let screen = scale;

    for glyph in &run.glyphs {
        // An id that has gone stale (the atlas was rebuilt when it filled up)
        // is lost for one frame — far better than drawing the wrong glyph.
        let Some(placed_at) = glyphs.placement(glyph.image) else {
            continue;
        };
        if placed_at.region.is_empty() {
            continue;
        }
        let atlas_size = glyphs.atlas_size(placed_at.format);
        if atlas_size == 0 {
            continue;
        }

        // Text inside a magnified view has more pixels in its bitmap than its
        // box asks for (`TextEngine::zoomed`), and the transform makes up the
        // difference. The bitmap's own density is then the pixel grid, moved by
        // whatever part of a pixel the transform's translation adds.
        let density = placed_at.region.width as f32 / glyph.bounds.size.width;
        let zoomed = density.is_finite() && (density / screen - 1.0).abs() > 0.005;
        let (scale, fx, fy) = match out.transforms.last() {
            Some(t) if zoomed => (density, (t.tx * screen).fract(), (t.ty * screen).fract()),
            _ => (screen, 0.0, 0.0),
        };

        // The destination box in PHYSICAL pixels, snapped to the pixel grid:
        // its width and height are exactly the bitmap's size in the atlas.
        let mut x0 = (glyph.bounds.min_x() * scale + fx).round() - fx;
        let mut y0 = (glyph.bounds.min_y() * scale + fy).round() - fy;
        let mut x1 = x0 + placed_at.region.width as f32;
        let mut y1 = y0 + placed_at.region.height as f32;

        let [mut u0, mut v0, mut u1, mut v1] = placed_at.region.uv(atlas_size);

        // Run clipping (truncation/ellipsis, scroll views) is resolved on the
        // CPU: the box is cut and the UVs are cut proportionally with it. That
        // way there is no `discard` in the shader and no per-glyph scissor rect
        // to break up the batch.
        if let Some(clip) = run.clip {
            let (cx0, cy0) = (clip.min_x() * scale, clip.min_y() * scale);
            let (cx1, cy1) = (clip.max_x() * scale, clip.max_y() * scale);
            let nx0 = x0.max(cx0);
            let ny0 = y0.max(cy0);
            let nx1 = x1.min(cx1);
            let ny1 = y1.min(cy1);
            if nx1 <= nx0 || ny1 <= ny0 {
                continue;
            }
            let (width, height) = (x1 - x0, y1 - y0);
            let (du, dv) = (u1 - u0, v1 - v0);
            let (au0, av0) = ((nx0 - x0) / width, (ny0 - y0) / height);
            let (au1, av1) = ((nx1 - x0) / width, (ny1 - y0) / height);
            u1 = u0 + du * au1;
            v1 = v0 + dv * av1;
            u0 += du * au0;
            v0 += dv * av0;
            x0 = nx0;
            y0 = ny0;
            x1 = nx1;
            y1 = ny1;
        }

        // Back to logical points: the shader knows only one coordinate space.
        let instance = QuadInstance {
            bounds: [
                (x0 + x1) * 0.5 / scale,
                (y0 + y1) * 0.5 / scale,
                (x1 - x0) * 0.5 / scale,
                (y1 - y0) * 0.5 / scale,
            ],
            radii: [u0, v0, u1, v1],
            background: color,
            border: [0.0; 4],
            params: [
                match placed_at.format {
                    GlyphFormat::Mask => ATLAS_MASK,
                    GlyphFormat::Color => ATLAS_COLOR,
                },
                // Exponent 2 = the `length()` path in the shader: glyph
                // instances never use the SDF, but the value still has to be
                // sane because `fwidth` is computed before the kind branch.
                2.0,
                0.0,
                KIND_GLYPH,
            ],
            ..QuadInstance::default()
        };
        out.push(instance);
    }
}

/// One [`Stroke`] → one capsule instance per segment (plus a dot per round
/// join).
///
/// The shape drawn per segment is a **capsule**: the distance field to the line
/// segment, thresholded at half the stroke width. That is the geometry a stroke
/// actually has, which is why this replaced both workarounds at once — the chart
/// module's one-box-per-pixel-column rasteriser and the checkbox's stamped pen.
///
/// Two honest limitations, both recorded rather than hidden:
///
/// - **Translucent strokes double-blend at joins.** Each segment is its own
///   instance, so where two overlap the colour is applied twice. At full alpha
///   (every stroke in the framework's own widgets) it is invisible; below that,
///   a join reads slightly darker.
/// - **Mitre spikes are not generated.** `LineJoin::Miter` and
///   `LineJoin::Bevel` both come out as the union of the two segments, which is
///   the bevel. A true mitre needs the wedge as its own geometry; the round join
///   — the one every data line and every icon uses — is exact.
fn fill_stroke(stroke: &Stroke, space: ColorSpace, out: &mut DrawList) {
    if !stroke.is_visible() {
        return;
    }
    let hw = stroke.half_width();
    let color = space.encode(stroke.color);
    let cap = if stroke.cap.is_round() {
        CAP_ROUND
    } else {
        CAP_FLAT
    };
    let extension = stroke.cap.extension(stroke.width);
    let total = stroke.segment_count();
    out.reserve(total + stroke.points.len());

    for (i, (mut a, mut b)) in stroke.segments().enumerate() {
        if !sane_point(a) || !sane_point(b) {
            continue;
        }
        // A square cap is a butt cap on a path extended by half a width — doing
        // that extension here is why the shader needs no cap branch at all. Only
        // the outer ends of an open path have caps.
        if extension > 0.0 && !stroke.closed {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let length = (dx * dx + dy * dy).sqrt();
            if length > 1e-6 {
                let (ux, uy) = (dx / length, dy / length);
                if i == 0 {
                    a = Point::new(a.x - ux * extension, a.y - uy * extension);
                }
                if i + 1 == total {
                    b = Point::new(b.x + ux * extension, b.y + uy * extension);
                }
            }
        }
        if stroke
            .clip
            .is_some_and(|clip| !visible_segment(a, b, hw, clip))
        {
            continue;
        }
        out.push(segment_instance(a, b, hw, color, cap));
    }

    // Round joins: one dot per interior vertex. Affordable for exactly the
    // reason the old stamping approach was not — there are as many vertices as
    // data points, not as many as pixels.
    if stroke.join.needs_vertex_dot() && hw > 0.0 {
        let n = stroke.points.len();
        let (from, until) = if stroke.closed { (0, n) } else { (1, n - 1) };
        for p in stroke.points[from..until.max(from)].iter().copied() {
            if !sane_point(p) {
                continue;
            }
            if stroke
                .clip
                .is_some_and(|clip| !visible_segment(p, p, hw, clip))
            {
                continue;
            }
            out.push(segment_instance(p, p, hw, color, CAP_ROUND));
        }
    }
}

/// One capsule: the endpoints travel in the `radii` slot, relative to the
/// instance centre, so the fragment stage works in the same local space every
/// other kind does.
fn segment_instance(
    a: Point,
    b: Point,
    half_width: f32,
    color: [f32; 4],
    cap: f32,
) -> QuadInstance {
    let cx = (a.x + b.x) * 0.5;
    let cy = (a.y + b.y) * 0.5;
    QuadInstance {
        bounds: [
            cx,
            cy,
            (b.x - a.x).abs() * 0.5 + half_width,
            (b.y - a.y).abs() * 0.5 + half_width,
        ],
        radii: [a.x - cx, a.y - cy, b.x - cx, b.y - cy],
        background: color,
        border: [cap, 0.0, 0.0, 0.0],
        params: [half_width, 2.0, 0.0, KIND_STROKE],
        ..QuadInstance::default()
    }
}

fn sane_point(p: Point) -> bool {
    p.x.is_finite() && p.y.is_finite()
}

/// Whether a segment (fattened by its half width) reaches into the run's clip.
///
/// Whole segments are dropped here rather than cut: a capsule cannot be trimmed
/// proportionally the way a glyph's UV rect can, so partial coverage is left to
/// the scissor rect that a `PushClip` sets anyway.
fn visible_segment(a: Point, b: Point, half_width: f32, clip: Rect) -> bool {
    let min_x = a.x.min(b.x) - half_width;
    let min_y = a.y.min(b.y) - half_width;
    let bounds = Rect::new(
        min_x,
        min_y,
        (a.x.max(b.x) + half_width) - min_x,
        (a.y.max(b.y) + half_width) - min_y,
    );
    bounds.intersects(clip)
}

/// One [`ImageQuad`] → one textured instance sampling the image atlas.
///
/// The corner radii travel in the `border` slot (unused by a bitmap), which is
/// what lets an avatar be a circle without a second texture or a second
/// pipeline: the same superellipse SDF that rounds a box masks the bitmap.
fn fill_image(image: &ImageQuad, space: ColorSpace, images: &dyn ImageSource, out: &mut DrawList) {
    if !image.is_visible() {
        return;
    }
    // A handle that has gone stale (the atlas was rebuilt, or the image was
    // dropped) loses one frame — far better than drawing somebody else's pixels.
    let Some(region) = images.placement(image.image) else {
        return;
    };
    if region.is_empty() {
        return;
    }
    let side = images.atlas_size();
    if side == 0 {
        return;
    }

    // The atlas rect, then the caller's source sub-rect within it: this is how a
    // square photo is cover-cropped into a wide box without resampling a single
    // pixel on the CPU.
    let [au0, av0, au1, av1] = region.uv(side);
    let [su0, sv0, su1, sv1] = image.source_uv;
    let (du, dv) = (au1 - au0, av1 - av0);

    out.push(QuadInstance {
        bounds: bounds_of(image.rect),
        radii: [
            au0 + du * su0,
            av0 + dv * sv0,
            au0 + du * su1,
            av0 + dv * sv1,
        ],
        background: space.encode(image.tint),
        border: radii_of(image.corners, image.rect.size),
        params: [
            0.0,
            image.corners.style.superellipse_exponent(),
            0.0,
            KIND_IMAGE,
        ],
        ..QuadInstance::default()
    });
}

fn quad_instance(quad: &Quad, space: ColorSpace) -> QuadInstance {
    let limit = (quad.rect.size.min_side() * 0.5).max(0.0);
    QuadInstance {
        bounds: bounds_of(quad.rect),
        radii: radii_of(quad.corners, quad.rect.size),
        background: space.encode(quad.background),
        border: space.encode(quad.border_color),
        params: [
            quad.border_width.clamp(0.0, limit),
            quad.corners.style.superellipse_exponent(),
            0.0,
            KIND_QUAD,
        ],
        ..QuadInstance::default()
    }
}

fn shadow_instance(shadow: &ShadowQuad, space: ColorSpace) -> QuadInstance {
    QuadInstance {
        bounds: bounds_of(shadow.rect),
        radii: radii_of(shadow.corners, shadow.rect.size),
        background: space.encode(shadow.color),
        border: [0.0; 4],
        params: [
            0.0,
            shadow.corners.style.superellipse_exponent(),
            shadow.sigma().max(0.0),
            KIND_SHADOW,
        ],
        ..QuadInstance::default()
    }
}

fn bounds_of(rect: Rect) -> [f32; 4] {
    let c = rect.center();
    [
        c.x,
        c.y,
        (rect.size.width * 0.5).max(0.0),
        (rect.size.height * 0.5).max(0.0),
    ]
}

/// The final radius per corner: the nominal radius × the squircle factor,
/// clamped to half the shortest side.
///
/// This factor is what makes an Apple corner "start curving earlier" (≈1.528×
/// the nominal radius, §3.6). Because it is applied here, the shader only
/// receives finished numbers and never needs to know what a preset is.
fn radii_of(corners: Corners, size: Size) -> [f32; 4] {
    let limit = (size.min_side() * 0.5).max(0.0);
    let factor = corners.style.extent_factor();
    let scale = |r: f32| (r.max(0.0) * factor).min(limit);
    [
        scale(corners.radii.top_left),
        scale(corners.radii.top_right),
        scale(corners.radii.bottom_right),
        scale(corners.radii.bottom_left),
    ]
}

/// View a slice of instances as raw bytes for upload to the GPU.
///
/// The `unsafe` here is deliberate and contained: [`QuadInstance`] is `repr(C)`
/// holding only `f32` — no padding, no pointers, no invalid bit patterns — so
/// every one of its bytes is readable. The only alternative is adding a
/// dependency purely for a cast (REKOMENDASI §4: minimize `unsafe`, and
/// concentrate it at the GPU boundary).
pub(crate) fn as_bytes(instances: &[QuadInstance]) -> &[u8] {
    // SAFETY: see the documentation above; the length is exactly n * SIZE and
    // the lifetime is tied to the source slice.
    unsafe {
        core::slice::from_raw_parts(
            instances.as_ptr() as *const u8,
            core::mem::size_of_val(instances),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_paint::{
        AtlasRegion, CornerStyle, Glyph, GlyphImageId, GlyphPlacement, ImageAtlas, ImageId,
        LineCap, LineJoin, NoGlyphs, NoImages, Shadow, ShadowPair,
    };
    use std::collections::HashMap;

    /// A fake atlas: enough to exercise all the glyph arithmetic without fonts
    /// and without a GPU. Proof that the renderer's text path really only talks
    /// through `GlyphSource` (§3.2) — if it secretly needed `silka-text`, this
    /// test could not be written.
    #[derive(Debug, Default)]
    struct FakeAtlas {
        size: u32,
        pixels: Vec<u8>,
        placed_at: HashMap<GlyphImageId, GlyphPlacement>,
        dirty: Option<AtlasRegion>,
    }

    impl FakeAtlas {
        fn new(size: u32) -> Self {
            Self {
                size,
                pixels: vec![0; (size * size) as usize],
                placed_at: HashMap::new(),
                dirty: None,
            }
        }

        fn put(&mut self, raw: u32, region: AtlasRegion) -> GlyphImageId {
            let id = GlyphImageId::from_raw(raw);
            self.placed_at
                .insert(id, GlyphPlacement::new(GlyphFormat::Mask, region));
            self.dirty = Some(region);
            id
        }
    }

    impl GlyphSource for FakeAtlas {
        fn atlas_size(&self, format: GlyphFormat) -> u32 {
            match format {
                GlyphFormat::Mask => self.size,
                GlyphFormat::Color => 0,
            }
        }

        fn atlas_pixels(&self, format: GlyphFormat) -> &[u8] {
            match format {
                GlyphFormat::Mask => &self.pixels,
                GlyphFormat::Color => &[],
            }
        }

        fn take_dirty(&mut self, format: GlyphFormat) -> Option<AtlasRegion> {
            match format {
                GlyphFormat::Mask => self.dirty.take(),
                GlyphFormat::Color => None,
            }
        }

        fn placement(&self, image: GlyphImageId) -> Option<GlyphPlacement> {
            self.placed_at.get(&image).copied()
        }
    }

    fn card(style: CornerStyle) -> Quad {
        Quad::new(Rect::new(20.0, 40.0, 200.0, 100.0))
            .background(Color::hex(0xFFFFFF))
            .corners(Corners::uniform(16.0, style))
    }

    fn instances(scene: &Scene) -> Vec<QuadInstance> {
        draw_list_from_scene(scene, ColorSpace::Srgb, 1.0, &NoGlyphs)
            .instances()
            .to_vec()
    }

    fn text_instances(scene: &Scene, scale: f32, atlas: &FakeAtlas) -> Vec<QuadInstance> {
        draw_list_from_scene(scene, ColorSpace::Srgb, scale, atlas)
            .instances()
            .to_vec()
    }

    fn batches(scene: &Scene) -> Vec<InstanceBatch> {
        draw_list_from_scene(scene, ColorSpace::Srgb, 1.0, &NoGlyphs)
            .batches()
            .to_vec()
    }

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Quad {
        Quad::new(Rect::new(x, y, w, h)).background(Color::WHITE)
    }

    fn scene_with(command: impl Into<Command>) -> Scene {
        let mut s = Scene::new(Color::BLACK);
        s.push(command);
        s
    }

    #[test]
    fn the_instance_layout_is_six_vec4_without_padding() {
        assert_eq!(QuadInstance::SIZE, 96);
        assert_eq!(core::mem::align_of::<QuadInstance>(), 4);
        let two = [QuadInstance::default(); 2];
        assert_eq!(as_bytes(&two).len(), 192);
    }

    #[test]
    fn a_default_instance_carries_the_identity_matrix() {
        // A zero matrix would collapse every vertex onto the instance centre, so
        // "default" must mean identity, not zero.
        assert_eq!(QuadInstance::default().xform, [1.0, 0.0, 0.0, 1.0]);
        let i = instances(&scene_with(card(CornerStyle::Arc)));
        assert_eq!(i[0].xform, [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn a_box_maps_to_its_center_and_half_size() {
        let i = instances(&scene_with(card(CornerStyle::Arc)));
        assert_eq!(i.len(), 1);
        assert_eq!(i[0].bounds, [120.0, 90.0, 100.0, 50.0]);
        assert_eq!(i[0].params[3], KIND_QUAD);
    }

    #[test]
    fn arc_uses_the_radius_as_is_and_exponent_two() {
        let i = instances(&scene_with(card(CornerStyle::Arc)));
        assert_eq!(i[0].radii, [16.0; 4]);
        assert_eq!(i[0].params[1], 2.0);
    }

    #[test]
    fn squircle_widens_the_radius_and_raises_the_exponent() {
        let i = instances(&scene_with(card(CornerStyle::squircle())));
        // 16 × 1.528 — an Apple corner starts curving earlier.
        assert!(
            (i[0].radii[0] - 16.0 * 1.528).abs() < 0.05,
            "{:?}",
            i[0].radii
        );
        assert!((i[0].params[1] - 4.0).abs() < 1e-5);
    }

    #[test]
    fn the_radius_never_exceeds_half_the_shortest_side() {
        // The `radius_full` token (9999) on a pill: it must come out as exactly
        // half the height, both for arc and after the squircle factor.
        for style in [CornerStyle::Arc, CornerStyle::squircle()] {
            let pill = Quad::new(Rect::new(0.0, 0.0, 120.0, 32.0))
                .background(Color::WHITE)
                .corners(Corners::uniform(9999.0, style));
            let i = instances(&scene_with(pill));
            assert_eq!(i[0].radii, [16.0; 4], "{style:?}");
        }
    }

    #[test]
    fn per_corner_radii_are_ordered_tl_tr_br_bl() {
        let q = Quad::new(Rect::new(0.0, 0.0, 100.0, 100.0))
            .background(Color::WHITE)
            .corners(Corners::new(
                silka_paint::CornerRadii {
                    top_left: 1.0,
                    top_right: 2.0,
                    bottom_right: 3.0,
                    bottom_left: 4.0,
                },
                CornerStyle::Arc,
            ));
        let i = instances(&scene_with(q));
        assert_eq!(i[0].radii, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn the_border_is_limited_so_the_shape_does_not_fold() {
        let q = Quad::new(Rect::new(0.0, 0.0, 100.0, 20.0))
            .background(Color::WHITE)
            .border(50.0, Color::BLACK);
        let i = instances(&scene_with(q));
        assert_eq!(i[0].params[0], 10.0);
    }

    #[test]
    fn an_srgb_target_receives_linear_colors() {
        let q = Quad::new(Rect::new(0.0, 0.0, 10.0, 10.0)).background(Color::srgb(0.5, 0.5, 0.5));
        let s = scene_with(q);
        let linear = draw_list_from_scene(&s, ColorSpace::Linear, 1.0, &NoGlyphs);
        let linear = linear.instances();
        let as_is = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        let as_is = as_is.instances();
        assert!((linear[0].background[0] - 0.214_041).abs() < 1e-4);
        assert!((as_is[0].background[0] - 0.5).abs() < 1e-6);
        // Alpha is never linearized.
        assert_eq!(linear[0].background[3], 1.0);
    }

    #[test]
    fn an_invisible_command_never_reaches_the_gpu() {
        let mut s = Scene::new(Color::BLACK);
        // A transparent box with no border.
        s.push(Quad::new(Rect::new(0.0, 0.0, 10.0, 10.0)));
        // A zero-sized box.
        s.push(Quad::new(Rect::new(0.0, 0.0, 0.0, 10.0)).background(Color::WHITE));
        // A zero-width border in a visible color.
        s.push(Quad::new(Rect::new(0.0, 0.0, 10.0, 10.0)).border(0.0, Color::WHITE));
        assert!(instances(&s).is_empty());
    }

    #[test]
    fn a_transparent_box_with_a_border_is_still_drawn() {
        let q = Quad::new(Rect::new(0.0, 0.0, 10.0, 10.0)).border(1.0, Color::WHITE);
        assert_eq!(instances(&scene_with(q)).len(), 1);
    }

    #[test]
    fn a_double_shadow_becomes_two_instances_behind_the_box() {
        let mut s = Scene::new(Color::BLACK);
        s.push_shadowed(
            card(CornerStyle::squircle()),
            ShadowPair::new(
                Shadow::new(Color::BLACK.with_alpha(0.08), 40.0).offset(0.0, 12.0),
                Shadow::new(Color::BLACK.with_alpha(0.14), 12.0).offset(0.0, 4.0),
            ),
        );
        let i = instances(&s);
        assert_eq!(i.len(), 3);
        // Ambient: sigma 20, shifted 12 points down.
        assert_eq!(i[0].params[2], 20.0);
        assert_eq!(i[0].params[3], KIND_SHADOW);
        assert_eq!(i[0].bounds[1], 90.0 + 12.0);
        // Key: tighter and closer.
        assert_eq!(i[1].params[2], 6.0);
        assert_eq!(i[1].bounds[1], 90.0 + 4.0);
        // The box itself is frontmost and unblurred.
        assert_eq!(i[2].params[2], 0.0);
        assert_eq!(i[2].params[3], KIND_QUAD);
    }

    #[test]
    fn a_shadow_inherits_the_corner_exponent_of_its_box() {
        for (style, exponent) in [(CornerStyle::Arc, 2.0), (CornerStyle::squircle(), 4.0)] {
            let mut s = Scene::new(Color::BLACK);
            s.push_shadowed(
                card(style),
                ShadowPair::new(
                    Shadow::new(Color::BLACK.with_alpha(0.2), 20.0),
                    Shadow::NONE,
                ),
            );
            let i = instances(&s);
            assert!((i[0].params[1] - exponent).abs() < 1e-5, "{style:?}");
        }
    }

    #[test]
    fn transparent_shadow_is_dropped() {
        let mut s = Scene::new(Color::BLACK);
        s.push(ShadowQuad::for_quad(
            &card(CornerStyle::Arc),
            Shadow::new(Color::TRANSPARENT, 20.0),
        ));
        assert!(instances(&s).is_empty());
    }

    #[test]
    fn an_empty_scene_produces_no_instances() {
        assert!(instances(&Scene::new(Color::BLACK)).is_empty());
    }

    // ---- Clip batches ----------------------------------------------------

    #[test]
    fn a_scene_without_clips_stays_one_batch() {
        // A regression guard on batching: adding clip support must NOT make an
        // ordinary UI (one that clips nothing) use more than one draw.
        let mut s = Scene::new(Color::BLACK);
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        s.push(bounds(20.0, 0.0, 10.0, 10.0));
        s.push(bounds(40.0, 0.0, 10.0, 10.0));
        assert_eq!(
            batches(&s),
            vec![InstanceBatch {
                clip: None,
                start: 0,
                end: 3
            }]
        );
    }

    #[test]
    fn a_clip_splits_the_list_into_three_consecutive_batches() {
        let clip = Rect::new(0.0, 0.0, 50.0, 50.0);
        let mut s = Scene::new(Color::BLACK);
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        s.push(Command::PushClip(clip));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(Command::PopClip);
        s.push(bounds(60.0, 60.0, 10.0, 10.0));

        assert_eq!(
            batches(&s),
            vec![
                InstanceBatch {
                    clip: None,
                    start: 0,
                    end: 1
                },
                InstanceBatch {
                    clip: Some(clip),
                    start: 1,
                    end: 3
                },
                InstanceBatch {
                    clip: None,
                    start: 3,
                    end: 4
                },
            ],
            "draw order must be kept, and a new batch starts only when the clip changes"
        );
    }

    #[test]
    fn a_nested_clip_restores_the_parent_box_after_pop() {
        // The heart of why the backend still needs a STACK even though core
        // already did the intersecting: `PopClip` does not carry the parent
        // rect. Without the stack, the third box would also be clipped by the
        // inner viewport.
        let outer = Rect::new(0.0, 0.0, 100.0, 100.0);
        let inner = Rect::new(0.0, 0.0, 20.0, 20.0); // already = outer ∩ inner
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(outer));
        s.push(bounds(0.0, 0.0, 200.0, 200.0));
        s.push(Command::PushClip(inner));
        s.push(bounds(0.0, 0.0, 200.0, 200.0));
        s.push(Command::PopClip);
        s.push(bounds(0.0, 0.0, 200.0, 200.0));
        s.push(Command::PopClip);

        let b = batches(&s);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0].clip, Some(outer));
        assert_eq!(b[1].clip, Some(inner));
        assert_eq!(b[2].clip, Some(outer), "the parent clip must apply again");
    }

    #[test]
    fn identical_consecutive_clips_do_not_split_the_batch() {
        // Two sibling scroll views with identical viewports: their batches may
        // merge, but ONLY because the rects are genuinely the same.
        let clip = Rect::new(0.0, 0.0, 50.0, 50.0);
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(clip));
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        s.push(Command::PopClip);
        s.push(Command::PushClip(clip));
        s.push(bounds(20.0, 0.0, 10.0, 10.0));
        s.push(Command::PopClip);
        assert_eq!(batches(&s).len(), 1);
    }

    #[test]
    fn an_empty_clip_drops_its_content_before_touching_the_gpu() {
        // A viewport collapsed to zero: not a single pixel can get through, so
        // its instances need not be uploaded at all.
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(Rect::new(10.0, 10.0, 0.0, 30.0)));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(Command::PopClip);
        s.push(bounds(0.0, 0.0, 10.0, 10.0));

        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert_eq!(list.instances().len(), 1);
        assert_eq!(list.batches().len(), 1);
        assert_eq!(list.batches()[0].clip, None);
    }

    #[test]
    fn an_inverted_clip_is_not_normalised_into_a_filled_box() {
        // A rect whose size went negative is empty, not a rect drawn backwards.
        // `Transform::map_rect` takes the bounding box of the mapped corners and
        // would hand back a rect with real positive area, which is how a clip
        // meant to hide everything ends up revealing a corner of the surface.
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(Rect::new(32.0, 32.0, -48.0, -48.0)));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(Command::PopClip);

        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert!(list.is_empty());
        assert!(list.batches().is_empty());
    }

    #[test]
    fn a_clip_wrapper_without_content_leaves_no_batch() {
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(Rect::new(0.0, 0.0, 50.0, 50.0)));
        s.push(Command::PopClip);
        assert!(batches(&s).is_empty());
    }

    #[test]
    fn glyphs_inside_a_clip_join_the_same_batch() {
        let mut atlas = FakeAtlas::new(64);
        let id = atlas.put(9, AtlasRegion::new(0, 0, 8, 8));
        let clip = Rect::new(0.0, 0.0, 40.0, 4.0);
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(id, Rect::new(0.0, 0.0, 8.0, 8.0)));
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(clip));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(run);
        s.push(Command::PopClip);

        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &atlas);
        assert_eq!(list.instances().len(), 2);
        assert_eq!(
            list.batches(),
            [InstanceBatch {
                clip: Some(clip),
                start: 0,
                end: 2
            }]
        );
    }

    #[test]
    fn an_invisible_instance_does_not_open_a_batch() {
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(Rect::new(0.0, 0.0, 50.0, 50.0)));
        // Transparent: dropped, so this clip's batch is never opened.
        s.push(Quad::new(Rect::new(0.0, 0.0, 10.0, 10.0)));
        s.push(Command::PopClip);
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        assert_eq!(
            batches(&s),
            vec![InstanceBatch {
                clip: None,
                start: 0,
                end: 1
            }]
        );
    }

    #[test]
    fn a_reused_list_keeps_no_clip_from_the_previous_frame() {
        // The clip stack must be reset too: otherwise the next frame inherits
        // the previous frame's viewport and the whole UI gets clipped.
        let mut list = DrawList::default();
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(Rect::new(0.0, 0.0, 10.0, 10.0)));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(Command::PopClip);
        fill_draw_list(&s, ColorSpace::Srgb, 1.0, &NoGlyphs, &NoImages, &mut list);
        assert_eq!(
            list.batches()[0].clip,
            Some(Rect::new(0.0, 0.0, 10.0, 10.0))
        );

        let mut s2 = Scene::new(Color::BLACK);
        s2.push(bounds(0.0, 0.0, 100.0, 100.0));
        fill_draw_list(&s2, ColorSpace::Srgb, 1.0, &NoGlyphs, &NoImages, &mut list);
        assert_eq!(
            list.batches(),
            [InstanceBatch {
                clip: None,
                start: 0,
                end: 1
            }]
        );
    }

    // ---- Glyph path ------------------------------------------------------

    fn text_scene(atlas: &mut FakeAtlas, color: Color) -> Scene {
        let id = atlas.put(1, AtlasRegion::new(8, 16, 6, 10));
        let mut run = GlyphRun::new(color);
        run.push(Glyph::new(id, Rect::new(10.0, 20.0, 6.0, 10.0)));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);
        s
    }

    #[test]
    fn a_glyph_run_becomes_textured_quads_with_atlas_uvs() {
        let mut atlas = FakeAtlas::new(64);
        let s = text_scene(&mut atlas, Color::WHITE);
        let i = text_instances(&s, 1.0, &atlas);

        assert_eq!(i.len(), 1, "one glyph = one instance");
        assert_eq!(i[0].params[3], KIND_GLYPH);
        assert_eq!(i[0].params[0], ATLAS_MASK);
        // Destination box: center (13, 25), half size (3, 5).
        assert_eq!(i[0].bounds, [13.0, 25.0, 3.0, 5.0]);
        // UV = the atlas rect normalized against the 64 px atlas side.
        assert_eq!(
            i[0].radii,
            [8.0 / 64.0, 16.0 / 64.0, 14.0 / 64.0, 26.0 / 64.0]
        );
    }

    #[test]
    fn text_color_comes_from_the_run_not_from_the_atlas() {
        // One and the same bitmap must serve any token color — that is exactly
        // why the mask atlas stores only coverage.
        let mut atlas = FakeAtlas::new(64);
        let label = Color::hex(0xFF3B30);
        let s = text_scene(&mut atlas, label);
        let i = text_instances(&s, 1.0, &atlas);
        assert_eq!(i[0].background, label.components());

        let linear = draw_list_from_scene(&s, ColorSpace::Linear, 1.0, &atlas);
        let linear = linear.instances();
        assert_eq!(linear[0].background, label.to_linear());
    }

    #[test]
    fn transparent_text_never_reaches_the_gpu() {
        let mut atlas = FakeAtlas::new(64);
        let s = text_scene(&mut atlas, Color::TRANSPARENT);
        assert!(text_instances(&s, 1.0, &atlas).is_empty());
    }

    #[test]
    fn glyph_boxes_snap_to_the_physical_pixel_grid_at_2x() {
        // The key to crispness on Retina: one texel must land exactly on one
        // screen pixel. A logical box at 0.3 pt on scale 2 is rounded to the
        // nearest physical pixel, and its width is exactly the atlas bitmap's.
        let mut atlas = FakeAtlas::new(128);
        let id = atlas.put(2, AtlasRegion::new(0, 0, 13, 21));
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(id, Rect::new(10.3, 20.4, 6.5, 10.5)));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);

        let i = text_instances(&s, 2.0, &atlas);
        let (cx, cy, hw, hh) = (
            i[0].bounds[0],
            i[0].bounds[1],
            i[0].bounds[2],
            i[0].bounds[3],
        );
        let physical = |v: f32| v * 2.0;
        // The physical size is the bitmap size, exactly.
        assert!((physical(hw * 2.0) - 13.0).abs() < 1e-4, "{hw}");
        assert!((physical(hh * 2.0) - 21.0).abs() < 1e-4, "{hh}");
        // The left/top edges land on whole physical pixels (round(10.3×2) = 21).
        let x0 = physical(cx - hw);
        let y0 = physical(cy - hh);
        assert!((x0 - 21.0).abs() < 1e-3, "{x0}");
        assert!((y0 - 41.0).abs() < 1e-3, "{y0}");
        assert_eq!(x0.fract(), 0.0);
        assert_eq!(y0.fract(), 0.0);
    }

    #[test]
    fn magnified_text_keeps_its_box_and_still_meets_the_pixels() {
        // Laid out 6.5 points wide, shown three times larger on a 2x screen: the
        // bitmap has 39 pixels.
        let mut atlas = FakeAtlas::new(128);
        let id = atlas.put(2, AtlasRegion::new(0, 0, 39, 60));
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(id, Rect::new(10.3, 20.4, 6.5, 10.0)));
        let mut s = Scene::new(Color::BLACK);
        let t = Transform::new(3.0, 0.0, 0.0, 3.0, 5.2, 7.35);
        s.with_transform(t, |s| {
            s.push(run);
        });

        let i = text_instances(&s, 2.0, &atlas);
        let [cx, cy, hw, hh] = i[0].bounds;
        assert!((hw * 2.0 - 6.5).abs() < 1e-4 && (hh * 2.0 - 10.0).abs() < 1e-4);
        // The centre is already on the screen; the half size is not magnified yet.
        for (edge, at) in [
            (cx - hw * 3.0, 10.3 * 3.0 + 5.2),
            (cy - hh * 3.0, 20.4 * 3.0 + 7.35),
        ] {
            assert!((edge - at).abs() <= 0.26, "{edge} against {at}");
            let pixel = edge * 2.0;
            assert!((pixel - pixel.round()).abs() < 1e-2, "{pixel}");
        }
    }

    #[test]
    fn a_broken_zoom_factor_keeps_the_box_too() {
        // 150 % on a 1x screen, and 50 % on a 2x one, which is a density of 1.
        for (zoom, screen) in [(1.5_f32, 1.0_f32), (0.5, 2.0)] {
            let mut atlas = FakeAtlas::new(128);
            let id = atlas.put(2, AtlasRegion::new(0, 0, 12, 18));
            let size = |texels: f32| texels / (zoom * screen);
            let mut run = GlyphRun::new(Color::WHITE);
            run.push(Glyph::new(
                id,
                Rect::new(10.0, 20.0, size(12.0), size(18.0)),
            ));
            let mut s = Scene::new(Color::BLACK);
            let t = Transform::new(zoom, 0.0, 0.0, zoom, 3.3, 4.6);
            s.with_transform(t, |s| {
                s.push(run);
            });
            let i = text_instances(&s, screen, &atlas);
            let [cx, cy, hw, hh] = i[0].bounds;
            // As many screen pixels as the bitmap has, on the pixel grid.
            assert!((hw * 2.0 * zoom * screen - 12.0).abs() < 1e-3);
            assert!((hh * 2.0 * zoom * screen - 18.0).abs() < 1e-3);
            for (edge, at) in [
                (cx - hw * zoom, 10.0 * zoom + 3.3),
                (cy - hh * zoom, 20.0 * zoom + 4.6),
            ] {
                assert!((edge - at).abs() * screen <= 0.51, "{edge} against {at}");
                let pixel = edge * screen;
                assert!((pixel - pixel.round()).abs() < 1e-2, "{pixel}");
            }
        }
    }

    #[test]
    fn an_expired_glyph_id_is_skipped_not_drawn_anyway() {
        let atlas = FakeAtlas::new(64);
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(
            GlyphImageId::from_raw(404),
            Rect::new(0.0, 0.0, 6.0, 10.0),
        ));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);
        assert!(text_instances(&s, 1.0, &atlas).is_empty());
    }

    #[test]
    fn without_an_atlas_source_text_produces_no_pixels() {
        // The same negative control as the headless rasterization tests.
        let mut atlas = FakeAtlas::new(64);
        let s = text_scene(&mut atlas, Color::WHITE);
        assert!(draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs).is_empty());
    }

    #[test]
    fn a_clip_cuts_the_box_and_uv_proportionally() {
        let mut atlas = FakeAtlas::new(64);
        let id = atlas.put(3, AtlasRegion::new(0, 0, 16, 16));
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(id, Rect::new(0.0, 0.0, 16.0, 16.0)));
        // The right half is cut away.
        let run = run.clip(Rect::new(0.0, 0.0, 8.0, 16.0));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);

        let i = text_instances(&s, 1.0, &atlas);
        assert_eq!(i.len(), 1);
        assert_eq!(i[0].bounds, [4.0, 8.0, 4.0, 8.0], "the box is cut too");
        // The horizontal UV shrinks by half; the vertical one stays whole.
        assert!(
            (i[0].radii[2] - 8.0 / 64.0).abs() < 1e-6,
            "{:?}",
            i[0].radii
        );
        assert!(
            (i[0].radii[3] - 16.0 / 64.0).abs() < 1e-6,
            "{:?}",
            i[0].radii
        );
    }

    #[test]
    fn a_glyph_outside_the_clip_is_not_drawn_at_all() {
        let mut atlas = FakeAtlas::new(64);
        let id = atlas.put(4, AtlasRegion::new(0, 0, 8, 8));
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(id, Rect::new(100.0, 0.0, 8.0, 8.0)));
        let run = run.clip(Rect::new(0.0, 0.0, 40.0, 20.0));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);
        assert!(text_instances(&s, 1.0, &atlas).is_empty());
    }

    #[test]
    fn draw_order_is_kept_between_boxes_and_text() {
        // This is what puts text ABOVE its background: instances come out in
        // scene command order, and it is all one draw call.
        let mut atlas = FakeAtlas::new(64);
        let id = atlas.put(5, AtlasRegion::new(0, 0, 4, 4));
        let mut s = Scene::new(Color::BLACK);
        s.push(Quad::new(Rect::new(0.0, 0.0, 50.0, 50.0)).background(Color::WHITE));
        let mut run = GlyphRun::new(Color::hex(0x0A84FF));
        run.push(Glyph::new(id, Rect::new(4.0, 4.0, 4.0, 4.0)));
        s.push(run);
        s.push(Quad::new(Rect::new(60.0, 0.0, 10.0, 10.0)).background(Color::WHITE));

        let kind: Vec<f32> = text_instances(&s, 1.0, &atlas)
            .iter()
            .map(|i| i.params[3])
            .collect();
        assert_eq!(kind, vec![KIND_QUAD, KIND_GLYPH, KIND_QUAD]);
    }

    #[test]
    fn one_run_of_many_glyphs_becomes_one_contiguous_batch() {
        let mut atlas = FakeAtlas::new(64);
        let a = atlas.put(6, AtlasRegion::new(0, 0, 5, 9));
        let b = atlas.put(7, AtlasRegion::new(6, 0, 5, 9));
        let mut run = GlyphRun::with_capacity(Color::WHITE, 2);
        run.push(Glyph::new(a, Rect::new(0.0, 0.0, 5.0, 9.0)));
        run.push(Glyph::new(b, Rect::new(6.0, 0.0, 5.0, 9.0)));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);

        let i = text_instances(&s, 1.0, &atlas);
        assert_eq!(i.len(), 2);
        assert!(i.iter().all(|x| x.params[3] == KIND_GLYPH));
        assert!(i[1].bounds[0] > i[0].bounds[0], "ordered left to right");
        // Same color = one batch: nothing separates the two.
        assert_eq!(i[0].background, i[1].background);
    }

    #[test]
    fn a_glyph_without_pixels_produces_no_instance() {
        let mut atlas = FakeAtlas::new(64);
        let id = atlas.put(8, AtlasRegion::new(0, 0, 0, 0));
        let mut run = GlyphRun::new(Color::WHITE);
        run.push(Glyph::new(id, Rect::new(0.0, 0.0, 0.0, 0.0)));
        let mut s = Scene::new(Color::BLACK);
        s.push(run);
        assert!(text_instances(&s, 1.0, &atlas).is_empty());
    }

    #[test]
    fn a_nonsense_scale_factor_does_not_make_nan_boxes() {
        let mut atlas = FakeAtlas::new(64);
        let s = text_scene(&mut atlas, Color::WHITE);
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let i = text_instances(&s, scale, &atlas);
            assert_eq!(i.len(), 1, "scale {scale}");
            assert!(i[0].bounds.iter().all(|v| v.is_finite()), "scale {scale}");
        }
    }

    // ---- Stroke ----------------------------------------------------------

    fn zigzag_line(width: f32) -> Stroke {
        let mut s = Stroke::new(Color::hex(0x0A84FF), width);
        s.extend([
            Point::new(0.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(20.0, 0.0),
        ]);
        s
    }

    #[test]
    fn a_stroke_becomes_one_capsule_per_segment() {
        // The claim that made this command worth writing: a two-segment line is
        // two instances, not forty boxes.
        let i = instances(&scene_with(zigzag_line(2.0).join(LineJoin::Bevel)));
        assert_eq!(i.len(), 2);
        assert!(i.iter().all(|x| x.params[3] == KIND_STROKE));
        assert!(i.iter().all(|x| x.params[0] == 1.0), "half the width");
    }

    #[test]
    fn segment_ends_are_relative_to_the_instance_center() {
        let s = Stroke::line(
            Point::new(0.0, 10.0),
            Point::new(40.0, 10.0),
            Color::WHITE,
            4.0,
        );
        let i = instances(&scene_with(s));
        assert_eq!(i.len(), 1);
        // Centre of the segment, and a box grown by half the width on each side.
        assert_eq!(i[0].bounds, [20.0, 10.0, 20.0 + 2.0, 2.0]);
        // Endpoints, relative to that centre.
        assert_eq!(i[0].radii, [-20.0, 0.0, 20.0, 0.0]);
    }

    #[test]
    fn a_diagonal_segment_does_not_lose_its_thickness() {
        // The bug the old column rasteriser had: a steep segment must stay as
        // thick as a flat one, because the shape is a capsule, not a stack of
        // boxes.
        let flat = instances(&scene_with(Stroke::line(
            Point::ZERO,
            Point::new(100.0, 0.0),
            Color::WHITE,
            2.0,
        )));
        let steep = instances(&scene_with(Stroke::line(
            Point::ZERO,
            Point::new(10.0, 100.0),
            Color::WHITE,
            2.0,
        )));
        assert_eq!(flat[0].params[0], steep[0].params[0]);
    }

    #[test]
    fn a_round_join_adds_a_dot_at_each_inner_vertex() {
        let round = instances(&scene_with(zigzag_line(2.0).join(LineJoin::Round)));
        let bevel = instances(&scene_with(zigzag_line(2.0).join(LineJoin::Bevel)));
        assert_eq!(bevel.len(), 2);
        assert_eq!(round.len(), 3, "two segments + one join dot");
        // The dot sits on the shared vertex and is a circle: both endpoints
        // coincide with its centre.
        let point = round.last().unwrap();
        assert_eq!(point.radii, [0.0; 4]);
        assert_eq!(point.bounds[0], 10.0);
        assert_eq!(point.bounds[1], 10.0);
    }

    #[test]
    fn square_cap_extends_only_the_outer_ends() {
        let butt = instances(&scene_with(zigzag_line(4.0).cap(LineCap::Butt)));
        let square = instances(&scene_with(zigzag_line(4.0).cap(LineCap::Square)));
        // The first segment's start moved outwards, so its box got wider.
        assert!(square[0].bounds[2] > butt[0].bounds[2]);
        // A round cap is the shader's job, not the geometry's.
        let round = instances(&scene_with(zigzag_line(4.0).cap(LineCap::Round)));
        assert_eq!(round[0].bounds[2], butt[0].bounds[2]);
        assert_eq!(round[0].border[0], CAP_ROUND);
        assert_eq!(butt[0].border[0], CAP_FLAT);
    }

    #[test]
    fn a_closed_stroke_has_no_caps() {
        let s = Stroke::rect(Rect::new(0.0, 0.0, 20.0, 10.0), Color::WHITE, 2.0)
            .cap(LineCap::Square)
            .join(LineJoin::Round);
        let i = instances(&scene_with(s));
        // Four sides plus a dot at each of the four corners.
        assert_eq!(i.len(), 8);
    }

    #[test]
    fn an_invisible_stroke_never_reaches_the_gpu() {
        let mut s = Scene::new(Color::BLACK);
        s.push(zigzag_line(0.0));
        s.push(Stroke::new(Color::TRANSPARENT, 2.0));
        s.push(Stroke::line(
            Point::ZERO,
            Point::new(10.0, 0.0),
            Color::TRANSPARENT,
            2.0,
        ));
        assert!(instances(&s).is_empty());
    }

    #[test]
    fn a_nan_point_loses_its_segments_not_the_whole_line() {
        let mut s = Stroke::new(Color::WHITE, 2.0);
        s.extend([
            Point::new(0.0, 0.0),
            Point::new(f32::NAN, 5.0),
            Point::new(20.0, 0.0),
        ]);
        let i = instances(&scene_with(s.join(LineJoin::Bevel)));
        assert!(i.is_empty() || i.iter().all(|x| x.bounds.iter().all(|v| v.is_finite())));
    }

    #[test]
    fn segments_outside_the_run_clip_are_dropped() {
        let s = Stroke::line(
            Point::new(500.0, 500.0),
            Point::new(600.0, 500.0),
            Color::WHITE,
            2.0,
        )
        .clip(Rect::new(0.0, 0.0, 100.0, 100.0));
        assert!(instances(&scene_with(s)).is_empty());
    }

    #[test]
    fn strokes_join_the_same_order_and_batch() {
        let clip = Rect::new(0.0, 0.0, 200.0, 200.0);
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushClip(clip));
        s.push(bounds(0.0, 0.0, 100.0, 100.0));
        s.push(zigzag_line(2.0).join(LineJoin::Bevel));
        s.push(Command::PopClip);
        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert_eq!(list.instances().len(), 3);
        assert_eq!(
            list.batches(),
            [InstanceBatch {
                clip: Some(clip),
                start: 0,
                end: 3
            }]
        );
    }

    // ---- Image -----------------------------------------------------------

    fn image_atlas() -> (ImageAtlas, ImageId) {
        let mut atlas = ImageAtlas::new();
        let id = atlas.insert_mask(16, 16, &[255; 256]).expect("goes in");
        (atlas, id)
    }

    #[test]
    fn an_image_becomes_a_textured_instance_with_atlas_uvs() {
        let (atlas, id) = image_atlas();
        let placed_at = silka_paint::ImageSource::placement(&atlas, id).unwrap();
        let side = silka_paint::ImageSource::atlas_size(&atlas) as f32;

        let mut s = Scene::new(Color::BLACK);
        s.push(ImageQuad::new(Rect::new(10.0, 20.0, 32.0, 32.0), id));
        let list = draw_list_with_images(&s, ColorSpace::Srgb, &atlas);
        let i = list.instances();

        assert_eq!(i.len(), 1);
        assert_eq!(i[0].params[3], KIND_IMAGE);
        assert_eq!(i[0].bounds, [26.0, 36.0, 16.0, 16.0]);
        assert_eq!(
            i[0].radii,
            [
                placed_at.x as f32 / side,
                placed_at.y as f32 / side,
                placed_at.max_x() as f32 / side,
                placed_at.max_y() as f32 / side
            ]
        );
        // A photo is drawn as authored: the tint is opaque white.
        assert_eq!(i[0].background, Color::WHITE.components());
    }

    #[test]
    fn the_icon_tint_comes_from_the_token_not_the_atlas() {
        // The same reason the glyph mask atlas stores coverage only: one icon
        // bitmap has to serve label, secondary, and accent.
        let (atlas, id) = image_atlas();
        let accent = Color::hex(0x0A84FF);
        let mut s = Scene::new(Color::BLACK);
        s.push(ImageQuad::new(Rect::new(0.0, 0.0, 16.0, 16.0), id).tint(accent));
        let list = draw_list_with_images(&s, ColorSpace::Linear, &atlas);
        assert_eq!(list.instances()[0].background, accent.to_linear());
    }

    #[test]
    fn image_corners_are_carried_in_the_border_slot() {
        // What makes an avatar a circle without a second texture: the corner
        // radii ride in the slot a bitmap does not use.
        let (atlas, id) = image_atlas();
        let mut s = Scene::new(Color::BLACK);
        s.push(
            ImageQuad::new(Rect::new(0.0, 0.0, 32.0, 32.0), id)
                .corners(Corners::uniform(9999.0, CornerStyle::Arc)),
        );
        let list = draw_list_with_images(&s, ColorSpace::Srgb, &atlas);
        assert_eq!(list.instances()[0].border, [16.0; 4]);
        assert_eq!(list.instances()[0].params[1], 2.0);
    }

    #[test]
    fn source_uv_selects_a_part_of_the_bitmap() {
        let (atlas, id) = image_atlas();
        let mut s = Scene::new(Color::BLACK);
        s.push(ImageQuad::new(Rect::new(0.0, 0.0, 16.0, 16.0), id).source_uv(0.5, 0.0, 1.0, 1.0));
        let list = draw_list_with_images(&s, ColorSpace::Srgb, &atlas);
        let uv = list.instances()[0].radii;
        let placed_at = silka_paint::ImageSource::placement(&atlas, id).unwrap();
        let side = silka_paint::ImageSource::atlas_size(&atlas) as f32;
        // The left edge moved halfway across the entry; the right edge did not.
        assert!(
            (uv[0] - (placed_at.x as f32 + 8.0) / side).abs() < 1e-6,
            "{uv:?}"
        );
        assert!(
            (uv[2] - placed_at.max_x() as f32 / side).abs() < 1e-6,
            "{uv:?}"
        );
    }

    #[test]
    fn an_image_without_a_source_or_with_a_dead_id_draws_nothing() {
        let (atlas, id) = image_atlas();
        let mut s = Scene::new(Color::BLACK);
        s.push(ImageQuad::new(Rect::new(0.0, 0.0, 16.0, 16.0), id));
        assert!(draw_list_with_images(&s, ColorSpace::Srgb, &NoImages).is_empty());

        let mut burnt = Scene::new(Color::BLACK);
        burnt.push(ImageQuad::new(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            ImageId::from_raw(404),
        ));
        assert!(draw_list_with_images(&burnt, ColorSpace::Srgb, &atlas).is_empty());
    }

    // ---- Transform -------------------------------------------------------

    #[test]
    fn transform_moves_the_center_and_sends_its_matrix() {
        // Scale-on-press: the WHOLE subtree shrinks, and the fragment stage still
        // sees untransformed local units — which is why radii and border widths
        // are unchanged here.
        let button_box = Rect::new(0.0, 0.0, 120.0, 44.0);
        let mut s = Scene::new(Color::BLACK);
        s.with_transform(
            Transform::scale_around(button_box.center(), 0.5, 0.5),
            |s| {
                s.push(
                    Quad::new(button_box)
                        .background(Color::WHITE)
                        .corners(Corners::uniform(8.0, CornerStyle::Arc)),
                );
                s.push(Quad::new(Rect::new(10.0, 10.0, 20.0, 20.0)).background(Color::BLACK));
            },
        );
        let i = instances(&s);
        assert_eq!(i.len(), 2);
        assert_eq!(i[0].xform, [0.5, 0.0, 0.0, 0.5]);
        // The button's own centre is the fixed point.
        assert_eq!(i[0].bounds[0], 60.0);
        assert_eq!(i[0].bounds[1], 22.0);
        // The label box moved toward that centre — this is the part the old
        // "shrink the background rect" workaround could not do.
        assert!(i[1].bounds[0] > 20.0 && i[1].bounds[0] < 60.0);
        // Half size and radii stay local.
        assert_eq!(i[0].bounds[2], 60.0);
        assert_eq!(i[0].radii, [8.0; 4]);
    }

    #[test]
    fn a_rotation_transform_sends_the_full_matrix() {
        let mut s = Scene::new(Color::BLACK);
        s.with_transform(Transform::rotate(core::f32::consts::FRAC_PI_2), |s| {
            s.push(bounds(0.0, 0.0, 10.0, 10.0));
        });
        let i = instances(&s);
        // Row major [a, c, b, d] — a quarter turn.
        assert!((i[0].xform[0]).abs() < 1e-6);
        assert!((i[0].xform[1] + 1.0).abs() < 1e-6);
        assert!((i[0].xform[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_clip_inside_a_transform_becomes_its_bounding_box() {
        // A scissor rect can only be axis aligned, so a rotated clip has to grow
        // to its bounding box: too much shown is recoverable, too little is not.
        let mut s = Scene::new(Color::BLACK);
        s.with_transform(Transform::scale(2.0, 2.0), |s| {
            s.push(Command::PushClip(Rect::new(10.0, 10.0, 20.0, 20.0)));
            s.push(bounds(10.0, 10.0, 20.0, 20.0));
            s.push(Command::PopClip);
        });
        let b = batches(&s);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].clip, Some(Rect::new(20.0, 20.0, 40.0, 40.0)));
    }

    #[test]
    fn the_transform_is_restored_after_pop() {
        let mut s = Scene::new(Color::BLACK);
        s.with_transform(Transform::scale(2.0, 2.0), |s| {
            s.push(bounds(0.0, 0.0, 10.0, 10.0));
        });
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        let i = instances(&s);
        assert_eq!(i[0].xform, [2.0, 0.0, 0.0, 2.0]);
        assert_eq!(i[1].xform, [1.0, 0.0, 0.0, 1.0], "must return to identity");
    }

    // ---- Layer -----------------------------------------------------------

    #[test]
    fn a_frame_without_layers_stays_one_pass() {
        // The regression guard: adding layers must not cost an extra render pass
        // for a UI that has none.
        let mut s = Scene::new(Color::BLACK);
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        s.push(bounds(20.0, 0.0, 10.0, 10.0));
        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert_eq!(list.layer_slots(), 0);
        assert_eq!(list.steps().len(), 1);
        assert_eq!(list.steps()[0].target, None);
        assert!(list.steps()[0].composite.is_none());
    }

    #[test]
    fn a_layer_splits_the_frame_into_three_passes() {
        let layer_box = Rect::new(0.0, 0.0, 260.0, 720.0);
        let mut s = Scene::new(Color::BLACK);
        s.push(bounds(0.0, 0.0, 10.0, 10.0));
        s.with_layer(silka_paint::Layer::new(layer_box).blur(24.0), |s| {
            s.push(bounds(0.0, 0.0, 100.0, 100.0));
        });
        s.push(bounds(300.0, 0.0, 10.0, 10.0));

        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert_eq!(list.layer_slots(), 1);
        let steps = list.steps();
        assert_eq!(steps.len(), 3, "{steps:?}");
        // Before the layer, into the final target.
        assert_eq!(steps[0].target, None);
        // The layer's own contents, into slot 0, then composited.
        assert_eq!(steps[1].target, Some(0));
        let k = steps[1].composite.expect("must be composited");
        assert_eq!(k.source, 0);
        assert_eq!(k.into, None);
        assert_eq!(k.bounds, layer_box);
        assert_eq!(k.blur, 24.0);
        // And back to the final target afterwards.
        assert_eq!(steps[2].target, None);
        // Batches never straddle a pass boundary.
        assert_eq!(list.batches().len(), 3);
    }

    #[test]
    fn nested_layers_use_one_slot_per_depth() {
        let outer = Rect::new(0.0, 0.0, 200.0, 200.0);
        let inner = Rect::new(10.0, 10.0, 50.0, 50.0);
        let mut s = Scene::new(Color::BLACK);
        s.with_layer(silka_paint::Layer::new(outer).opacity(0.5), |s| {
            s.push(bounds(0.0, 0.0, 100.0, 100.0));
            s.with_layer(silka_paint::Layer::new(inner).blur(8.0), |s| {
                s.push(bounds(10.0, 10.0, 20.0, 20.0));
            });
        });
        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert_eq!(list.layer_slots(), 2, "two depths = two textures");
        let composite: Vec<_> = list.steps().iter().filter_map(|st| st.composite).collect();
        assert_eq!(composite.len(), 2);
        // The inner layer composites into the outer one, which composites into
        // the frame — the order the passes must run in.
        assert_eq!(composite[0].source, 1);
        assert_eq!(composite[0].into, Some(0));
        assert_eq!(composite[1].source, 0);
        assert_eq!(composite[1].into, None);
    }

    #[test]
    fn two_sibling_layers_use_the_same_slot() {
        let a = Rect::new(0.0, 0.0, 50.0, 50.0);
        let b = Rect::new(60.0, 0.0, 50.0, 50.0);
        let mut s = Scene::new(Color::BLACK);
        for layer_box in [a, b] {
            s.with_layer(silka_paint::Layer::new(layer_box).blur(6.0), |s| {
                s.push(bounds(layer_box.min_x(), layer_box.min_y(), 20.0, 20.0));
            });
        }
        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        assert_eq!(
            list.layer_slots(),
            1,
            "consecutive, so one texture is enough"
        );
        assert_eq!(
            list.steps().iter().filter(|s| s.target == Some(0)).count(),
            2
        );
    }

    #[test]
    fn a_reused_list_keeps_no_layer_from_the_previous_frame() {
        let mut list = DrawList::default();
        let mut s = Scene::new(Color::BLACK);
        s.with_layer(
            silka_paint::Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0)).blur(4.0),
            |s| {
                s.push(bounds(0.0, 0.0, 10.0, 10.0));
            },
        );
        fill_draw_list(&s, ColorSpace::Srgb, 1.0, &NoGlyphs, &NoImages, &mut list);
        assert_eq!(list.layer_slots(), 1);

        let mut s2 = Scene::new(Color::BLACK);
        s2.push(bounds(0.0, 0.0, 10.0, 10.0));
        fill_draw_list(&s2, ColorSpace::Srgb, 1.0, &NoGlyphs, &NoImages, &mut list);
        assert_eq!(
            list.layer_slots(),
            0,
            "the previous frame's slots must not leak"
        );
        assert_eq!(list.steps().len(), 1);
        assert_eq!(list.steps()[0].target, None);
    }

    #[test]
    fn a_layer_without_content_leaves_no_drawing_pass() {
        let mut s = Scene::new(Color::BLACK);
        s.push(Command::PushLayer(
            silka_paint::Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0)).blur(4.0),
        ));
        s.push(Command::PopLayer);
        let list = draw_list_from_scene(&s, ColorSpace::Srgb, 1.0, &NoGlyphs);
        // The composite step still exists (the scene asked for it), but it draws
        // nothing at all.
        assert!(list.instances().is_empty());
        assert!(list.steps().iter().all(|st| st.is_empty()));
    }
}
