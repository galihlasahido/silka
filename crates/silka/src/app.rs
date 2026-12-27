//! [`app()`]: a window and everything a view tree needs around it.

use std::path::PathBuf;

use silka_core::animation::Tick;
use silka_core::app::{AppRuntime, BuildCtx, ScaleFactor};
use silka_core::scheduler::Dirty;
use silka_core::signals::{Runtime, Signal};
use silka_core::tree::RenderTree;
use silka_core::view::View;
use silka_paint::Color;
use silka_platform::{
    headless_app, run_runtime, window, FrameContext, RgbaImage, WindowButtonsInset, WindowConfig,
};
use silka_theme::{Appearance, Density, Preset, Theme};
use silka_widgets::{
    active_fonts, active_images, fonts_installed, install_fonts, Fonts, TITLE_BAR_HEIGHT,
};

use crate::FileChooser;

type Animator = Box<dyn FnMut(&mut RenderTree, &Tick) -> Dirty>;
type Provide = Box<dyn FnOnce(AppRuntime) -> AppRuntime>;

/// Small enough not to overrule the size a utility window asks for.
const MIN_SIZE: (f32, f32) = (240.0, 160.0);

/// Describe an application; [`App::run`] opens its window.
///
/// The defaults are those of an ordinary desktop window: compact controls, the
/// Cupertino preset, and light or dark following the OS.
///
/// ```no_run
/// use silka::prelude::*;
///
/// app("Hello").run(|_cx| text("Hello").into()).unwrap();
/// ```
pub fn app(title: impl Into<String>) -> App {
    App {
        window: window(title)
            .min_size(MIN_SIZE.0, MIN_SIZE.1)
            .density(Density::Compact),
        fonts: None,
        provide: Vec::new(),
        animate: None,
    }
}

/// One tick of every spring in the widget catalogue and the chart crate.
///
/// [`App`] already runs it each frame; it is public for code that drives an
/// [`AppRuntime`] by hand.
pub fn advance(tree: &mut RenderTree, tick: &Tick) -> Dirty {
    silka_widgets::advance(tree, tick) | silka_chart::advance(tree, tick)
}

/// An application being described. See [`app()`].
pub struct App {
    window: WindowConfig,
    fonts: Option<Fonts>,
    provide: Vec<Provide>,
    animate: Option<Animator>,
}

impl App {
    /// The window's initial size, in points.
    pub fn size(self, width: f32, height: f32) -> Self {
        self.window(|w| w.size(width, height))
    }

    /// The application's icon, as the bytes of a PNG.
    ///
    /// Use one square picture of at least 512 pixels. It appears in the Dock on
    /// macOS and in the title bar and taskbar on Windows and X11. The icons of
    /// an installed application are files; `docs/RELEASE.md` in the repository
    /// shows how to make them from the same PNG.
    ///
    /// Bytes that are not a PNG are reported on stderr, and the application
    /// opens without an icon.
    ///
    /// ```no_run
    /// use silka::prelude::*;
    ///
    /// # const ICON: &[u8] = &[];
    /// app("Editor")
    ///     .icon(ICON) // include_bytes!("../icon.png")
    ///     .run(|_cx| text("…").into())
    ///     .unwrap();
    /// ```
    pub fn icon(self, png: impl AsRef<[u8]>) -> Self {
        match RgbaImage::from_png(png.as_ref()) {
            Ok(icon) => self.window(|w| w.icon(icon)),
            Err(e) => {
                eprintln!("silka: the icon was not applied: {e}");
                self
            }
        }
    }

    /// The smallest size the window can be resized to, in points.
    pub fn min_size(self, width: f32, height: f32) -> Self {
        self.window(|w| w.min_size(width, height))
    }

    /// The design language the window opens in.
    pub fn preset(self, preset: Preset) -> Self {
        self.window(|w| w.preset(preset))
    }

    /// Open in light or dark instead of following the OS.
    pub fn appearance(self, appearance: Appearance) -> Self {
        self.window(|w| w.appearance(appearance))
    }

    /// How tightly controls are drawn. [`Density::Compact`] unless set.
    pub fn density(self, density: Density) -> Self {
        self.window(|w| w.density(density))
    }

    /// The brand colour, instead of the accent colour the user chose in the OS.
    pub fn accent(self, accent: Color) -> Self {
        self.window(|w| w.accent(accent))
    }

    /// Draw the top band of the window yourself, under the window's own buttons.
    ///
    /// Use it together with [`scaffold()`](crate::scaffold()), which draws that
    /// band and leaves room for the buttons. Only macOS merges the two; on other
    /// systems the native title bar stays and this changes nothing.
    pub fn merged_title_bar(self) -> Self {
        self.window(|w| w.unified_titlebar(TITLE_BAR_HEIGHT))
    }

    /// Read `--preset`, `--appearance` and `--density` from the command line.
    ///
    /// Unknown arguments and values are left alone, so an application can parse
    /// its own next to them.
    pub fn theme_args(self) -> Self {
        self.theme_args_from(std::env::args().skip(1))
    }

    /// [`App::theme_args`] over an explicit list.
    pub fn theme_args_from(mut self, args: impl IntoIterator<Item = String>) -> Self {
        let mut args = args.into_iter().peekable();
        while let Some(flag) = args.next() {
            let Some(value) = args.peek() else { break };
            self = match (flag.as_str(), value.as_str()) {
                ("--preset", "cupertino") => self.preset(Preset::Cupertino),
                ("--preset", "tailwind" | "shadcn") => self.preset(Preset::Tailwind),
                ("--appearance", "light") => self.appearance(Appearance::Light),
                ("--appearance", "dark") => self.appearance(Appearance::Dark),
                ("--density", "compact") => self.density(Density::Compact),
                ("--density", "comfortable") => self.density(Density::Comfortable),
                _ => continue,
            };
            args.next();
        }
        self
    }

    /// Follow a theme token file while the application runs, in debug builds.
    ///
    /// Save the file and the open window changes colour, spacing or type size
    /// without a compile. It may hold as little as `color.accent = #7C3AED`;
    /// [`silka_theme::dev`] describes the format. A release build ignores it.
    pub fn theme_file(self, path: impl Into<PathBuf>) -> Self {
        if cfg!(debug_assertions) {
            self.window(|w| w.theme_file(path))
        } else {
            self
        }
    }

    /// Share a value with every component, which reads it with
    /// [`BuildCtx::expect_env`].
    ///
    /// Values are found by type, so give each its own type.
    ///
    /// ```no_run
    /// use silka::prelude::*;
    ///
    /// #[derive(Clone, Copy)]
    /// struct Session {
    ///     user: Signal<String>,
    /// }
    ///
    /// app("Mail")
    ///     .provide(|rt| Session { user: rt.signal("Ada".to_string()) })
    ///     .run(|cx| {
    ///         let session: Session = cx.expect_env();
    ///         text(session.user.get()).into()
    ///     })
    ///     .unwrap();
    /// ```
    pub fn provide<T: 'static>(mut self, value: impl FnOnce(&Runtime) -> T + 'static) -> Self {
        self.provide
            .push(Box::new(move |runtime| runtime.with_env(value)));
        self
    }

    /// Move springs that belong to the application's own render nodes.
    ///
    /// Called once per frame after [`advance`]. An application made of existing
    /// widgets never needs it.
    pub fn animate(
        mut self,
        animate: impl FnMut(&mut RenderTree, &Tick) -> Dirty + 'static,
    ) -> Self {
        self.animate = Some(Box::new(animate));
        self
    }

    /// Work done at the start of every frame; see
    /// [`WindowConfig::before_frame`].
    pub fn before_frame(self, hook: impl FnMut(&FrameContext<'_>, &AppRuntime) + 'static) -> Self {
        self.window(|w| w.before_frame(hook))
    }

    /// Use this text engine instead of one with the system's fonts.
    pub fn fonts(mut self, fonts: Fonts) -> Self {
        self.fonts = Some(fonts);
        self
    }

    /// Change anything else about the window: menu bar, tray icon, session
    /// restore, native hooks.
    ///
    /// ```no_run
    /// use silka::platform::FileStore;
    /// use silka::prelude::*;
    ///
    /// app("Editor")
    ///     .window(|w| w.restore_state(FileStore::for_app("Editor")))
    ///     .run(|_cx| text("…").into())
    ///     .unwrap();
    /// ```
    pub fn window(mut self, change: impl FnOnce(WindowConfig) -> WindowConfig) -> Self {
        self.window = change(self.window);
        self
    }

    /// Open the window and run until it is closed.
    ///
    /// `build` returns the whole window as a view. It runs again whenever a
    /// signal it read changes.
    pub fn run(self, build: impl Fn(&BuildCtx) -> View + 'static) -> crate::Result {
        let fonts = self.fonts.clone().unwrap_or_default();
        install_fonts(&fonts);
        let (window, runtime, animate) = self.assemble(build);
        let files: FileChooser = runtime.env().expect("assemble() provides one");
        let window = window
            .before_frame(move |ctx, _| files.serve(ctx.native()))
            .glyphs(fonts.shared())
            .images(active_images().shared());
        run_runtime(window, runtime, animate)
    }

    /// The application without a window, put together exactly as [`App::run`]
    /// does.
    ///
    /// Text is measured with the bundled font only, so a result does not depend
    /// on the fonts installed on the machine. For tests, `App::test` is usually
    /// more convenient.
    pub fn headless(self, build: impl Fn(&BuildCtx) -> View + 'static) -> AppRuntime {
        self.install_test_fonts();
        self.assemble(build).1
    }

    /// Drive the application from a test: click, type, and read what a screen
    /// reader would.
    ///
    /// ```
    /// use silka::prelude::*;
    ///
    /// let mut ui = app("Counter").test(|_cx| {
    ///     let count = use_signal(|| 0);
    ///     div()
    ///         .child(text(format!("Count: {}", count.get())))
    ///         .child(button("Add").on_press(move || count.set(count.get() + 1)))
    ///         .into()
    /// });
    ///
    /// ui.click_label("Add").settle();
    /// assert!(ui.has_label("Count: 1"));
    /// ```
    #[cfg(feature = "testing")]
    pub fn test(self, build: impl Fn(&BuildCtx) -> View + 'static) -> silka_testing::Simulator {
        self.install_test_fonts();
        let (_, runtime, animate) = self.assemble(build);
        let mut ui = silka_testing::Simulator::new(runtime).animator(animate);
        ui.frame();
        ui
    }

    fn install_test_fonts(&self) {
        match &self.fonts {
            Some(fonts) => install_fonts(fonts),
            None if !fonts_installed() => install_fonts(&Fonts::bundled_only()),
            None => {}
        }
    }

    fn assemble(
        self,
        build: impl Fn(&BuildCtx) -> View + 'static,
    ) -> (
        WindowConfig,
        AppRuntime,
        impl FnMut(&mut RenderTree, &Tick) -> Dirty + 'static,
    ) {
        let theme: Theme = self.window.configured_theme();
        let mut runtime = headless_app(theme, move |cx| {
            // Glyphs and icons are rasterised at the screen's real resolution.
            // Read in the root scope, so moving to another monitor rebuilds it.
            let scale: Signal<ScaleFactor> = cx.expect_env();
            active_fonts().set_scale_factor(scale.get().get());
            active_images().set_scale_factor(scale.get().get());
            build(cx)
        });
        runtime = runtime.with_env(|_| FileChooser::default());
        for provide in self.provide {
            runtime = provide(runtime);
        }
        let mut own = self.animate;
        let animate = move |tree: &mut RenderTree, tick: &Tick| {
            let dirty = advance(tree, tick);
            match &mut own {
                Some(own) => dirty | own(tree, tick),
                None => dirty,
            }
        };
        (self.window, runtime, animate)
    }
}

/// The room the window's own buttons take at the start of its top band.
pub(crate) fn window_buttons(cx: &BuildCtx) -> f32 {
    cx.env::<WindowButtonsInset>().unwrap_or_default().0
}
