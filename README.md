# silka

A desktop GUI framework for Rust with a declarative widget model and
Apple-grade visual polish. Targets **macOS, Windows, and Linux** (X11/Wayland).

> Status: under active development. The API is still changing.

## Philosophy

Silka is built on three convictions:

1. **Writing UI should feel good.** The API is nested composition with method
   chaining — close to the feel of writing Flutter widgets, while staying
   idiomatic Rust and checked at compile time.
2. **Motion is part of the design.** Every animation is a spring that carries
   both position and velocity, so it can be retargeted mid-flight without
   snapping — not a rigid easing curve.
3. **Small details decide how it feels.** Squircle corners, layered shadows,
   and optical-size typography are not decoration; they are the reason an
   interface feels smooth.

## Quick start

Start from a template and run it:

```bash
cargo install cargo-generate
cargo generate --git https://github.com/advancedynamic/silka templates/sidebar --name my-app
cd my-app && cargo run
```

`templates/blank` is one window with one button, `templates/sidebar` an
application with pages and settings, and `templates/dashboard` figures, a chart
and a table loaded in the background.

Or add the dependency yourself, which gives you this as a complete program:

```toml
[dependencies]
silka = "0.1"
```

```rust
use silka::prelude::*;

fn main() -> silka::Result {
    app("Counter").size(360.0, 240.0).run(|_cx| {
        let count = use_signal(|| 0);
        div()
            .p_8()
            .gap_4()
            .child(text(format!("Count: {}", count.get())))
            .child(button("Add").on_press(move || count.set(count.get() + 1)))
            .into()
    })
}
```

On Linux, install the packages in
[`linux-deps.sh`](.github/scripts/linux-deps.sh) first. Rust 1.81 or later.

Where to go next: the [cookbook](docs/COOKBOOK.md) answers "how do I…" (forms,
tables, dialogs, loading data, testing) and the [tutorial](docs/TUTORIAL.md), in
Indonesian, builds one application step by step.

Styling follows a utility-first pattern like Tailwind, but as compiler-checked
methods — a typo is a build error, not a silent no-op.

## Theming

Every component is written once against semantic tokens, then renders according
to the active preset:

| Preset | Character |
| --- | --- |
| **Cupertino** (default) | Squircle corners, Apple HIG palette, layered ambient + key shadows |
| **Tailwind** | Plain arc corners, slate/blue palette, Tailwind-style shadows |

Both support light and dark mode, and both use the same spring animations —
smooth motion is the framework's identity, not a property of one theme.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `silka` | What applications depend on: `app()`, the window layout, the prelude, and every crate below re-exported |
| `paint` | Drawing command vocabulary (quads, shadows, glyphs, clips), free of GPU types |
| `renderer` | wgpu backend with SDF shaders; the whole scene renders in a single draw call |
| `text` | Text shaping, glyph atlas, and measurement for layout |
| `core` | Signals, arena-backed render tree, constraint layout, animation, input, accessibility |
| `theme` | Semantic tokens and theme presets |
| `widgets` | The component library |
| `chart` | Line, area, bar, scatter, donut, pie, gauge, treemap, heatmap, candlestick, and sparkline charts on the same tokens and the same overlay system |
| `platform` | Window shell, application lifecycle, and OS integration |
| `dist` | Shipping: update feeds, download verification, staged installs, crash reports |

Widget code never touches GPU types directly. Everything goes through the
`paint` layer, so the rendering backend can be swapped without changing a
single component.

## Accessibility

Every component emits an accessibility node as part of its contract, not as a
later addition. Keyboard navigation, focus rings, and honoring the system
*reduce motion* setting are requirements for a component to be considered
done — not optional extras.

## Running the gallery

```bash
cargo run -p silka-gallery
```

The gallery showcases the available components and their variants, with a theme
switcher and dark mode toggle. Every component of `KOMPONEN.md` has its own
page, reachable from the sidebar or directly: `--page chart` opens the chart
catalogue, `--page date-picker` the date field and its calendar, `--page toast`
the notification stack. Adding `--solo` gives that page the whole window.

## Example applications

```bash
cargo run -p silka-todo        # the app built step by step in docs/TUTORIAL.md
cargo run -p silka-dashboard   # an internal ERP dashboard: table, chart, navigation
cargo run -p silka-notes       # a Markdown note editor: wysiwyg, tree, split view, auto-save
```

`silka-notes` keeps its notes as ordinary `.md` files — `--dir <path>` says
where, and `$SILKA_NOTES_DIR` does the same without an argument.

## Shipping an application

Bundling, code signing, notarization, the update feed, and crash symbols are a
pipeline, not an afterthought: `.github/workflows/release.yml` builds and signs
for all three platforms, and [`docs/RELEASE.md`](docs/RELEASE.md) walks a release
from an empty Apple Developer account to a published feed.

The half that runs inside the shipped binary — which update applies, whether the
download is the file the feed described, what happens at the next restart — is
the `dist` crate, and it has no dependencies on purpose: an updater is the one
component that cannot be repaired by an update.

## License

Licensed under either of [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE) at your option — the dual licence the Rust
ecosystem has settled on, so this crate can be depended on from a project under
either one.

Unless you state otherwise, any contribution you intentionally submit for
inclusion in this work is licensed the same way, without additional terms.

### Third-party assets

Bundled assets keep their own licences, which are not the same as the licence
above:

| Asset | Source | Licence |
| --- | --- | --- |
| Icon paths in `silka-widgets` | [Material Symbols](https://github.com/google/material-design-icons) (Rounded, filled) | Apache-2.0 — see [`crates/widgets/ICONS.md`](crates/widgets/ICONS.md) |

`ICONS.md` carries the upstream version, the per-icon mapping, and the
statement of modification that Apache-2.0 §4(b) requires.

## Support

If silka is useful to you, consider supporting its development:

[![Support via PayPal](https://img.shields.io/badge/PayPal-Support-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://paypal.me/abahido)
[![Support via Lynk.id](https://img.shields.io/badge/Lynk.id-Support-FB6B35?style=for-the-badge&logo=kofi&logoColor=white)](https://lynk.id/abahido/s/z52m3ekew032)
