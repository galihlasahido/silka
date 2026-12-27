//! # silka-gallery
//!
//! A Flutter Gallery-style app — **a product, not a side example**
//! (REKOMENDASI §9.9): every component of `KOMPONEN.md` on its own interactive
//! page, inside one application with a sidebar, and doubling as the day-to-day
//! manual visual test harness.
//!
//! Started without arguments, it opens the shell ([`shell`]):
//!
//! - a **sidebar listing every component**, grouped by the tiers of
//!   `KOMPONEN.md` — the answer to "what does this framework have?" is a look,
//!   not a source dive;
//! - a **live preset switcher** (Cupertino ⇄ Tailwind) and a light/dark/system
//!   switcher, both applied without a restart, so a token regression is two
//!   clicks away instead of two rebuilds away (§2.7);
//! - a **reduced-motion switch**, so that line of every component's Definition
//!   of Done can be checked by hand;
//! - and the **spring playground** ([`spring`]), the one page that exists to
//!   make the thing a screenshot cannot show — motion — visible and touchable.
//!
//! Two small seams belong to the gallery rather than to the framework, and both
//! ride the one callback that runs after a layout: [`anchor`] publishes a
//! trigger's rectangle to the panel floating above it, and [`touch`] turns
//! "the pointer is resting on that node" into a signal. Anchored overlays
//! ([`tooltip`], [`popover`], [`hover_card`]) take both as parameters, because
//! they do not own the trigger and must not guess which node the application
//! meant.
//!
//! ```text
//! cargo run -p silka-gallery                             # the gallery
//! cargo run -p silka-gallery -- --page table             # opened on one page
//! cargo run -p silka-gallery -- --page table --solo      # that page, no chrome
//! cargo run -p silka-gallery -- --preset tailwind --appearance dark
//! cargo run -p silka-gallery -- --page text              # legacy scene pages
//! cargo run -p silka-gallery -- --page card
//! ```
//!
//! `--preset` and `--appearance` set the **starting** theme; from then on the
//! top bar owns it. Without `--appearance` the gallery follows OS dark mode
//! live (INTEGRASI-NATIVE §6).
//!
//! `--solo` drops the chrome and gives a single page the whole window: the
//! shape wanted for pixel-level QA, where a sidebar would only be noise.
//!
//! Two pages predate the widget layer and still assemble a `Scene` by hand —
//! the typography specimen (`--page text`) and the squircle-vs-arc comparison
//! (`--page card`). They are not part of the shell; their content lives on in
//! the `Text & container` page, which shows the same two things through the
//! widget layer.

#![warn(missing_docs)]
// The gallery is documentation as much as it is an application: every page is
// the worked example for one component, so the same rustdoc gates the library
// crates keep apply here too.
#![deny(rustdoc::broken_intra_doc_links)]
#![warn(
    rustdoc::private_intra_doc_links,
    rustdoc::invalid_codeblock_attributes,
    rustdoc::invalid_html_tags,
    rustdoc::bare_urls,
    rustdoc::unescaped_backticks
)]

pub mod accordion;
pub mod anchor;
pub mod avatar;
pub mod badge;
pub mod banner;
pub mod button;
pub mod calendar;
pub mod card;
pub mod cards;
pub mod catalog;
pub mod chart;
pub mod checkbox;
pub mod color_picker;
pub mod counter;
pub mod date_picker;
pub mod design_surface;
pub mod dialog;
pub mod drag_drop;
pub mod drawer;
pub mod file_field;
pub mod file_upload;
pub mod header;
pub mod hover_card;
pub mod layout;
pub mod list;
pub mod menu;
pub mod popover;
pub mod primitives;
pub mod progress;
pub mod reactive;
pub mod scroll_view;
pub mod select;
pub mod sheet;
pub mod shell;
pub mod skeleton;
pub mod slider;
pub mod spring;
pub mod stat;
pub mod switch;
pub mod table;
pub mod tabs;
pub mod tag;
pub mod text_area;
pub mod text_field;
pub mod toast;
pub mod tooltip;
pub mod touch;
pub mod tree;
pub mod typography;
pub mod utility;
pub mod wysiwyg;

use catalog::Page;
use silka_platform::{window, PlatformError, RgbaImage};
use silka_theme::{Appearance, Preset, Theme};
use silka_widgets::{install_fonts, Fonts};

/// The icon in the Dock and the taskbar.
const ICON: &[u8] = include_bytes!("../../../packaging/icons/512x512.png");

fn main() -> Result<(), PlatformError> {
    let options = Options::from_arguments(std::env::args().skip(1));

    // One text engine for the whole application: scanning system fonts is
    // expensive, and the glyph atlas must be shared so the same glyph is not
    // rasterized twice (REKOMENDASI §3.3).
    //
    // The same engine is used twice per frame: to assemble the scene, then to
    // upload the atlas to the GPU (inside the backend, via `.glyphs(…)`). That
    // is why it is shared through `Rc<RefCell<…>>`.
    let fonts = Fonts::new();
    // …and this is the line that lets every page write `text("…")` instead of
    // `text_in(fonts, "…")`: installed once, at the entry point, it is the
    // handle every short constructor resolves against (§2.5). Forgetting it
    // would not crash — it would quietly fall back to the bundled faces, so
    // CJK and emoji would turn into tofu on a machine that has them.
    install_fonts(&fonts);

    let mut config = window("silka — Gallery")
        .icon(RgbaImage::from_png(ICON).expect("the bundled icon is a PNG"))
        .size(1200.0, 750.0)
        .min_size(840.0, 520.0)
        .preset(options.preset);

    config = match options.appearance {
        Some(a) => config.appearance(a),
        // Without an argument the gallery follows OS dark mode live — the
        // fastest way to spot token regressions (INTEGRASI-NATIVE §6).
        None => config.follow_system_appearance(),
    };

    // The two legacy pages still assemble their own scene, because both show
    // off things that had no widget when they were written.
    if let Some(page) = options.scene {
        let for_scene = fonts.shared();
        return config
            .on_frame(move |frame| {
                let mut engine = for_scene.borrow_mut();
                // Text is rasterized at the real screen resolution; the logical
                // sizes do not change with it (§3.3 subpixel positioning).
                engine.set_scale_factor(frame.scale_factor() as f32);
                match page {
                    ScenePage::Card => cards::scene(frame.theme(), frame.size()),
                    ScenePage::Text => typography::scene(&mut engine, frame.theme(), frame.size()),
                }
            })
            // Without this line the `GlyphRun` commands have no bitmaps and the
            // text page renders blank — the atlas is what crosses over to the
            // GPU.
            .glyphs(fonts.shared())
            .run();
    }

    let theme = Theme::new(options.preset, options.appearance.unwrap_or_default());
    shell::run(config, theme, fonts, options.page(), options.solo)
}

/// The two pages that predate the widget layer and draw straight into a
/// `Scene`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScenePage {
    /// Typography specimen (`glyph-atlas` milestone).
    Text,
    /// Squircle vs arc card grid (`sdf-shader` milestone).
    Card,
}

impl ScenePage {
    fn from_name(name: &str) -> Option<ScenePage> {
        match name {
            "typography" | "text" => Some(ScenePage::Text),
            "cards" => Some(ScenePage::Card),
            _ => None,
        }
    }
}

/// The command line, parsed.
struct Options {
    preset: Preset,
    appearance: Option<Appearance>,
    /// The page the shell opens on, if `--page` named one.
    initial: Option<Page>,
    /// A legacy scene page, which bypasses the shell entirely.
    scene: Option<ScenePage>,
    /// `--solo`: that page alone, without the shell's chrome.
    solo: bool,
}

impl Options {
    fn from_arguments(args: impl Iterator<Item = String>) -> Self {
        let mut options = Options {
            preset: Preset::Cupertino,
            appearance: None,
            initial: None,
            scene: None,
            solo: false,
        };
        let args: Vec<String> = args.collect();
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--preset" => {
                    if let Some(v) = args.get(i + 1) {
                        options.preset = match v.as_str() {
                            "tailwind" | "shadcn" => Preset::Tailwind,
                            _ => Preset::Cupertino,
                        };
                        i += 1;
                    }
                }
                "--appearance" => {
                    if let Some(v) = args.get(i + 1) {
                        options.appearance = match v.as_str() {
                            "dark" => Some(Appearance::Dark),
                            "light" => Some(Appearance::Light),
                            _ => None,
                        };
                        i += 1;
                    }
                }
                "--page" => {
                    if let Some(v) = args.get(i + 1) {
                        // The catalogue is asked first, so a page can never be
                        // shadowed by a legacy name.
                        options.initial = Page::from_name(v);
                        if options.initial.is_none() {
                            options.scene = ScenePage::from_name(v);
                        }
                        i += 1;
                    }
                }
                "--solo" => options.solo = true,
                _ => {}
            }
            i += 1;
        }
        options
    }

    /// The page the shell should open on.
    fn page(&self) -> Page {
        self.initial.unwrap_or(Page::INITIAL)
    }

    #[cfg(test)]
    fn theme(&self) -> Theme {
        Theme::new(self.preset, self.appearance.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Options {
        Options::from_arguments(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn no_arguments_uses_cupertino_and_follows_the_os() {
        let o = options(&[]);
        assert_eq!(o.preset, Preset::Cupertino);
        assert!(o.appearance.is_none());
    }

    #[test]
    fn no_arguments_opens_the_gallery_not_a_single_page() {
        let o = options(&[]);
        assert!(o.scene.is_none(), "the gallery, not an old scene page");
        assert!(!o.solo, "the gallery shell is shown too");
        assert_eq!(o.page(), Page::INITIAL);
    }

    #[test]
    fn tailwind_preset_is_recognised() {
        assert_eq!(options(&["--preset", "tailwind"]).preset, Preset::Tailwind);
        assert_eq!(options(&["--preset", "shadcn"]).preset, Preset::Tailwind);
        assert_eq!(options(&["--preset", "nonsense"]).preset, Preset::Cupertino);
    }

    #[test]
    fn the_appearance_is_recognised_and_pinned() {
        assert_eq!(
            options(&["--appearance", "dark"]).appearance,
            Some(Appearance::Dark)
        );
        assert_eq!(
            options(&["--appearance", "light"]).appearance,
            Some(Appearance::Light)
        );
        assert!(options(&["--appearance"]).appearance.is_none());
    }

    #[test]
    fn a_page_can_be_chosen_through_an_argument() {
        for (arg, page) in [
            ("cards", None),
            ("tabs", Some(Page::Tabs)),
            ("tab", Some(Page::Tabs)),
            ("reactive", Some(Page::Reactive)),
            ("counter", Some(Page::Counter)),
            ("dialog", Some(Page::Dialog)),
            ("scroll", Some(Page::Scroll)),
            ("list", Some(Page::List)),
            ("table", Some(Page::Table)),
            ("toggle", Some(Page::Switch)),
            ("switch", Some(Page::Switch)),
            ("checkbox", Some(Page::Checkbox)),
            ("alert", Some(Page::Dialog)),
            ("select", Some(Page::Select)),
            ("dropdown", Some(Page::Select)),
            ("spring", Some(Page::Animation)),
            ("chart", Some(Page::Chart)),
        ] {
            assert_eq!(options(&["--page", arg]).initial, page, "--page {arg}");
        }
    }

    #[test]
    fn the_old_scene_pages_can_still_be_opened() {
        assert_eq!(options(&["--page", "text"]).scene, Some(ScenePage::Text));
        assert_eq!(options(&["--page", "cards"]).scene, Some(ScenePage::Card));
        // …and they never claim a shell page at the same time.
        assert!(options(&["--page", "text"]).initial.is_none());
    }

    #[test]
    fn a_nonsense_page_name_still_opens_the_gallery() {
        let o = options(&["--page", "nonsense"]);
        assert!(o.initial.is_none());
        assert!(o.scene.is_none());
        assert_eq!(o.page(), Page::INITIAL);
    }

    #[test]
    fn solo_is_recognised() {
        assert!(options(&["--page", "table", "--solo"]).solo);
        assert!(!options(&["--page", "table"]).solo);
    }

    #[test]
    fn arguments_can_be_combined() {
        let o = options(&["--preset", "tailwind", "--appearance", "dark"]);
        assert_eq!(o.theme(), Theme::tailwind(Appearance::Dark));
    }

    #[test]
    fn the_gallery_background_is_always_the_background_token() {
        let mut engine = silka_text::TextEngine::bundled_only();
        let size = silka_paint::Size::new(1024.0, 720.0);
        for o in [
            options(&["--preset", "cupertino", "--appearance", "dark"]),
            options(&["--preset", "tailwind", "--appearance", "light"]),
        ] {
            let theme = o.theme();
            assert_eq!(
                cards::scene(&theme, size).clear_color(),
                theme.color.background
            );
            assert_eq!(
                typography::scene(&mut engine, &theme, size).clear_color(),
                theme.color.background
            );
        }
    }
}
