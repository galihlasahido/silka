//! # silka
//!
//! The crate an application depends on. It holds no widgets and no renderer of
//! its own; it puts the framework's crates behind one name and assembles them,
//! so that a window with working text, animation, dark mode and accessibility
//! is this much code:
//!
//! ```no_run
//! use silka::prelude::*;
//!
//! fn main() -> silka::Result {
//!     app("Counter").size(360.0, 240.0).run(counter)
//! }
//!
//! fn counter(_cx: &BuildCtx) -> View {
//!     let count = use_signal(|| 0);
//!     div()
//!         .p_8()
//!         .gap_4()
//!         .items_center()
//!         .child(text(format!("Count: {}", count.get())).font(FontToken::Title1))
//!         .child(button("Add").on_press(move || count.set(count.get() + 1)))
//!         .into()
//! }
//! ```
//!
//! | To | Use |
//! | --- | --- |
//! | open a window | [`app()`] |
//! | give it a title bar, sidebar and status bar | [`scaffold()`] |
//! | import everything an ordinary screen needs | [`prelude`] |
//! | change light/dark or the preset while running | [`ThemeControl`], [`appearance_button`] |
//! | test it without a window | `App::test`, with the `testing` feature |
//! | reach something the prelude leaves out | [`core`], [`widgets`], [`chart`], [`theme`], [`platform`], [`paint`], [`text`] |

#![warn(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![warn(
    rustdoc::private_intra_doc_links,
    rustdoc::invalid_codeblock_attributes,
    rustdoc::invalid_html_tags,
    rustdoc::bare_urls,
    rustdoc::unescaped_backticks
)]

mod app;
mod file_chooser;
pub mod prelude;
mod scaffold;

pub use app::{advance, app, App};
pub use file_chooser::FileChooser;
pub use scaffold::{appearance_button, navigation, scaffold, Navigation, Scaffold};

pub use silka_platform::{PlatformError as Error, ThemeChoice, ThemeControl};

pub use silka_chart as chart;
pub use silka_core as core;
pub use silka_paint as paint;
pub use silka_platform as platform;
#[cfg(feature = "testing")]
pub use silka_testing as testing;
pub use silka_text as text;
pub use silka_theme as theme;
pub use silka_widgets as widgets;

/// What `main` returns.
pub type Result<T = (), E = Error> = std::result::Result<T, E>;

/// Compiles and runs every Rust example in this crate's `README.md`.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

/// Compiles and runs every recipe in `docs/COOKBOOK.md`.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/COOKBOOK.md")]
pub struct CookbookDoctests;
