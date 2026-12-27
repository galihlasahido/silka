//! The window shell: Dart-style constructor + winit event loop + wgpu surface.
//!
//! The API shape follows REKOMENDASI §2.5 — a constructor function followed by
//! method chaining, with no struct literals and no macros:
//!
//! ```no_run
//! use silka_platform::window;
//! use silka_theme::{Appearance, Theme};
//!
//! window("Gallery")
//!     .size(1024.0, 720.0)
//!     .theme(Theme::cupertino(Appearance::Dark))
//!     .run()
//!     .unwrap();
//! ```

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use silka_core::access::{AccessActionRequest, AccessTree};
use silka_core::animation::Tick;
use silka_core::app::{AppRuntime, BuildCtx, ScaleFactor};
use silka_core::input::{Event as InputEvent, ImeRequest, Response as InputResponse};
use silka_core::scheduler::{Dirty, FrameLogger, FrameScheduler, Vsync, Wake};
use silka_core::signals::Signal;
use silka_core::tree::RenderTree;
use silka_core::view::View;
use silka_paint::{Color, GlyphSource, ImageSource, Scene, Size};
use silka_renderer::{FrameOutcome, Gpu, SurfaceGeometry, WindowSurface};
use silka_theme::{Appearance, Density, Preset, Theme};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::access::{AccessAdapter, AccessOutcome};
use crate::appearance::{appearance_from_winit, winit_theme_from_appearance, AppearanceSource};
use crate::error::PlatformError;
use crate::event::{forward_native_events, ShellEvent};
use crate::hotkey::{HotkeyActivation, HotkeyManager, HotkeyRegistration};
use crate::image::RgbaImage;
use crate::input::{cursor_to_winit, ime_area_to_winit, WinitInput};
use crate::lifecycle::{
    restore_placement, AccentSource, MonitorArea, QuitContext, QuitReason, SessionState,
    StateStore, SystemSettings, WindowPlacement,
};
use crate::menu::{InstalledMenu, MenuActivation, MenuBar};
use crate::platform::{NativeEvent, NativeFlow, NativeWindow};
use crate::theme_control::{LiveThemeFile, ThemeChoice};
use crate::titlebar::{
    apply_material, apply_titlebar_style, set_traffic_light_inset, Material, MaterialState,
    TitlebarStyle,
};
use crate::tray::{Tray, TrayActivation, TrayConfig};
use crate::vsync::VsyncSource;

/// Everything about one frame that the scene builder is given.
///
/// All sizes are in **logical points** — DPI is already resolved in the surface
/// layer, so code above here never deals with physical pixels.
///
/// ```no_run
/// use silka_paint::{Color, Scene};
/// use silka_theme::ColorToken;
/// use silka_platform::window;
///
/// window("Demo")
///     .on_frame(|cx| {
///         // Everything a frame needs, and nothing in physical pixels.
///         let mut scene = Scene::new(cx.theme().color_of(ColorToken::Background));
///         let _size = cx.size();
///         let _scale = cx.scale_factor();
///         // Ask for another frame only while something is genuinely moving.
///         if cx.elapsed().as_secs() < 1 {
///             cx.request_animation_frame();
///         }
///         scene
///     })
///     .run()
///     .unwrap();
/// ```
#[derive(Debug, Clone, Copy)]
pub struct FrameContext<'a> {
    theme: &'a Theme,
    size: Size,
    scale_factor: f64,
    frame: u64,
    elapsed: Duration,
    vsync: Vsync,
    animate: &'a Cell<bool>,
    /// Where an IME request produced **by the frame itself** is left for the
    /// shell. `None` headlessly, exactly like `native`.
    ime: Option<&'a Cell<Option<ImeRequest>>>,
    /// The platform window, when there is one — the escape hatch reached from
    /// inside a frame (INTEGRASI-NATIVE §8). `None` headlessly.
    native: Option<&'a NativeWindow>,
    /// The OS settings in effect this frame (INTEGRASI-NATIVE §6).
    settings: SystemSettings,
}

impl<'a> FrameContext<'a> {
    /// The active theme — the single source of colors, radii, and spacing.
    pub fn theme(&self) -> &'a Theme {
        self.theme
    }

    /// Size of the drawing area, in logical points.
    pub fn size(&self) -> Size {
        self.size
    }

    /// The window's scale factor (2.0 on a Retina display).
    pub fn scale_factor(&self) -> f64 {
        self.scale_factor
    }

    /// Frame number since the window opened.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Time since the window opened — the basis for animation until the spring
    /// system exists.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// The display clock currently in effect.
    ///
    /// On macOS this comes from `CADisplayLink` and **follows ProMotion**; on
    /// other systems it is estimated from the frames that actually happened. It
    /// may be [`Vsync::UNKNOWN`] during the first few frames — do not replace
    /// that with a guess.
    pub fn vsync(&self) -> Vsync {
        self.vsync
    }

    /// Ask for one more frame after this one.
    ///
    /// This is the only way animation keeps running: as long as someone calls
    /// it, the renderer keeps ticking; the moment nobody does, the window goes
    /// truly idle again (REKOMENDASI §3.5). An unsettled spring calls it every
    /// frame and stops on its own once it reaches its target.
    pub fn request_animation_frame(&self) {
        self.animate.set(true);
    }

    /// Ask the shell to carry out an IME request that this frame produced.
    ///
    /// Almost every IME request is born from an event and travels back through
    /// `on_input`. The exception is the one the frame cycle itself discovers:
    /// the text field that owned the IME session was removed by this frame's
    /// diff, so the session has to be turned off with no event to hang it on
    /// (REKOMENDASI §3.8). Headlessly this is a no-op — there is no window to
    /// tell.
    pub fn request_ime(&self, request: ImeRequest) {
        if let Some(slot) = self.ime {
            slot.set(Some(request));
        }
    }

    /// The OS lifecycle settings in effect this frame (INTEGRASI-NATIVE §6).
    ///
    /// The accent color and reduce-transparency setting are **already applied
    /// to [`FrameContext::theme`]** — reading them here is for the rare case
    /// that wants to know *why* a token looks the way it does. Reduced motion
    /// is the one setting a scene builder still has to act on itself, and
    /// [`FrameContext::motion`] is the shorter way to ask.
    pub fn settings(&self) -> SystemSettings {
        self.settings
    }

    /// The user's reduced-motion preference (INTEGRASI-NATIVE §6).
    ///
    /// [`run_app`] already hands this to the animation driver, so every
    /// [`silka_core::animation::Tick`] carries it and ordinary widgets never
    /// have to ask. It is exposed for the code that animates outside a spring
    /// — a hand-rolled `on_frame` that moves something per elapsed time.
    pub fn motion(&self) -> silka_core::animation::Motion {
        self.settings.motion
    }

    /// The platform window behind this frame — the escape hatch
    /// (INTEGRASI-NATIVE §8).
    ///
    /// Use it for native work that has to stay in step with the drawing: an
    /// overlay layer, a native video surface, a `NSVisualEffectView` that must
    /// follow a panel's geometry.
    ///
    /// `None` when there is no window at all — in [`headless_app`] and in the
    /// integration tests that run the same page in CI (§9.5). That is exactly
    /// why it is an `Option`: a test must never be able to reach a window that
    /// does not exist.
    pub fn native(&self) -> Option<&'a NativeWindow> {
        self.native
    }
}

type SceneFn = Box<dyn FnMut(&FrameContext<'_>) -> Scene>;

/// Input event handler.
///
/// Its shape is deliberately `Event -> Response`: the application (or the
/// widget layer above it) forwards the event to
/// [`silka_core::input::InputRouter`] and returns the result verbatim. The
/// shell then translates that into winit calls — `request_redraw`,
/// `set_ime_cursor_area`, `set_cursor` — so no winit type is ever visible to
/// the code above.
type InputFn = Box<dyn FnMut(&InputEvent) -> InputResponse>;

/// Builder of one window's accessibility tree.
///
/// Called **only** while some assistive technology is listening — users without
/// a screen reader do not pay for the pass at all.
type AccessFn = Box<dyn FnMut() -> AccessTree>;

/// Handler for action requests coming from assistive technology.
type AccessActionFn = Box<dyn FnMut(AccessActionRequest)>;

/// Called once, after the window exists and before it is ever shown — the
/// moment platform polish belongs in (INTEGRASI-NATIVE §8).
type NativeReadyFn = Box<dyn FnMut(&NativeWindow)>;

/// Called for every window event, **before** the framework handles it (§8).
type NativeEventFn = Box<dyn FnMut(&NativeEvent<'_>) -> NativeFlow>;

/// Called once, when the application is closing — the last moment at which
/// state can still be written (INTEGRASI-NATIVE §6).
type QuitFn = Box<dyn FnMut(&mut QuitContext)>;

/// Handler for a chosen menu item (INTEGRASI-NATIVE §2).
///
/// It returns [`Dirty`] for the same reason [`WindowConfig::on_input`] does:
/// the shell has no way to know whether the handler changed anything, and
/// "render only when dirty" (§3.5) has to survive contact with menus too. A
/// handler that writes signals returns `Dirty::LAYOUT`; one that only opened a
/// file dialog and got a cancel returns `Dirty::NONE` and the window stays
/// asleep.
type MenuFn = Box<dyn FnMut(&MenuActivation) -> Dirty>;

/// Handler for a tray-icon gesture (INTEGRASI-NATIVE §2). Same contract as
/// [`MenuFn`].
type TrayFn = Box<dyn FnMut(&TrayActivation) -> Dirty>;

/// Handler for a global hotkey (INTEGRASI-NATIVE §3). Same contract as
/// [`MenuFn`] — and the one where `Dirty::NONE` is genuinely common, because a
/// hotkey often fires while the window is hidden and there is nothing to draw
/// until it is shown.
type HotkeyFn = Box<dyn FnMut(&HotkeyActivation) -> Dirty>;

/// Handler for a media key (INTEGRASI-NATIVE §3). Same contract as
/// [`MenuFn`]: the key arrives already filtered against the capability set the
/// session was installed with, and the handler owns the resolve —
/// [`MediaKey::resolve`](crate::media::MediaKey::resolve) turns a `PlayPause`
/// into the play or pause the player means.
type MediaFn = Box<dyn FnMut(&crate::media::MediaKey) -> Dirty>;

/// Called at the start of every frame of an application run by [`run_app`],
/// before its springs move and its components rebuild.
type BeforeFrameFn = Box<dyn FnMut(&FrameContext<'_>, &AppRuntime)>;

/// The glyph atlas source shared with the scene builder.
///
/// Shared through `Rc<RefCell<…>>` because two parties use it in turn on the
/// same thread: the `on_frame` closure while assembling the scene (rasterising
/// new glyphs into the atlas), then the backend while drawing (uploading the
/// changed part of the atlas). The two never run at the same time, so there is
/// no synchronisation cost — and `silka-platform` still has no idea what a font
/// is: all it holds is a trait from `silka-paint`.
type GlyphsRef = Rc<RefCell<dyn GlyphSource>>;

/// The image atlas source shared with the scene builder.
///
/// Held exactly like [`GlyphsRef`], and for exactly the same reason: the scene
/// closure may insert a newly decoded bitmap while assembling the frame, and the
/// backend then uploads the part that changed. `silka-platform` still knows
/// nothing about image formats — all it holds is a trait from `silka-paint`.
type ImagesRef = Rc<RefCell<dyn ImageSource>>;

/// Window configuration, built up by method chaining.
///
/// Created through [`window`]. This is the framework's front door: every
/// platform capability — titlebar, material, menubar, tray, session state, the
/// escape hatch — hangs off this one chain rather than off a separate API.
///
/// ```no_run
/// use silka_platform::{window, FileStore, Material, TitlebarStyle};
/// use silka_theme::Preset;
///
/// window("Editor")
///     .size(960.0, 640.0)
///     .min_size(640.0, 480.0)
///     .preset(Preset::Cupertino)
///     .follow_system_appearance()      // live dark mode
///     .titlebar(TitlebarStyle::Transparent)
///     .material(Material::Sidebar)
///     .restore_state(FileStore::for_app("Editor"))
///     .run()
///     .unwrap();
/// ```
///
/// For an application built from views rather than hand-assembled scenes, pass
/// the same config to [`run_app`](crate::run_app).
pub struct WindowConfig {
    title: String,
    icon: Option<RgbaImage>,
    size: Size,
    min_size: Option<Size>,
    resizable: bool,
    theme: Theme,
    appearance_source: AppearanceSource,
    scene_fn: Option<SceneFn>,
    glyphs: Option<GlyphsRef>,
    images: Option<ImagesRef>,
    access_fn: Option<AccessFn>,
    access_action_fn: Option<AccessActionFn>,
    input_fn: Option<InputFn>,
    native_ready_fn: Option<NativeReadyFn>,
    native_event_fn: Option<NativeEventFn>,
    accent: AccentSource,
    settings: Option<SystemSettings>,
    store: Option<Box<dyn StateStore>>,
    quit_fn: Option<QuitFn>,
    restore_geometry: bool,
    menubar: Option<MenuBar>,
    menu_fn: Option<MenuFn>,
    tray: Option<TrayConfig>,
    tray_fn: Option<TrayFn>,
    hotkeys: Option<HotkeyManager>,
    hotkey_fn: Option<HotkeyFn>,
    media_fn: Option<MediaFn>,
    titlebar: TitlebarStyle,
    material: Material,
    material_state: MaterialState,
    traffic_light_inset: Option<silka_paint::Point>,
    title_band: Option<f32>,
    frame_log_every: u64,
    before_frame: Vec<BeforeFrameFn>,
    theme_file: Option<PathBuf>,
}

/// Points the window's own buttons occupy at the start of its top band.
///
/// In `Env`, so the view that draws the top of the window can leave the room.
/// Zero wherever the OS still draws its own titlebar: every platform but macOS,
/// a window without [`WindowConfig::unified_titlebar`], and every headless test,
/// so a layout never depends on where it runs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WindowButtonsInset(pub f32);

/// How much of a unified titlebar the three traffic lights occupy, the gap
/// after them included.
const TRAFFIC_LIGHTS_WIDTH: f32 = 84.0;
/// How far the first traffic light is from the window's edge.
const TRAFFIC_LIGHTS_START: f32 = 14.0;
/// The height of a traffic light.
const TRAFFIC_LIGHT_SIZE: f32 = 14.0;

/// True for a primary press inside a top band of this height.
fn presses_band(event: &InputEvent, height: f32) -> bool {
    matches!(event, InputEvent::Pointer(p)
        if p.phase == silka_core::input::PointerPhase::Down
            && p.button == Some(silka_core::input::PointerButton::Primary)
            && p.position.y < height)
}

/// Create a new window with the given title.
///
/// Defaults: 1024×720 points, resizable, the Cupertino preset, and an
/// appearance that follows the OS.
///
/// ```
/// use silka_paint::{Color, Scene};
/// use silka_theme::{Appearance, Preset, Theme};
/// use silka_platform::window;
///
/// // Everything optional is a method; nothing here opens a window yet.
/// let config = window("Silka")
///     .size(1280.0, 800.0)
///     .min_size(640.0, 480.0)
///     .resizable(true)
///     .preset(Preset::Cupertino)
///     .follow_system_appearance()
///     .on_frame(|cx| Scene::new(cx.theme().color.background));
/// # let _ = (config, Appearance::Dark, Theme::default(), Color::WHITE);
/// ```
pub fn window(title: impl Into<String>) -> WindowConfig {
    WindowConfig {
        title: title.into(),
        icon: None,
        size: Size::new(1024.0, 720.0),
        min_size: Some(Size::new(480.0, 360.0)),
        resizable: true,
        theme: Theme::default(),
        appearance_source: AppearanceSource::System,
        scene_fn: None,
        glyphs: None,
        images: None,
        access_fn: None,
        access_action_fn: None,
        input_fn: None,
        native_ready_fn: None,
        native_event_fn: None,
        accent: AccentSource::System,
        settings: None,
        store: None,
        quit_fn: None,
        restore_geometry: true,
        menubar: None,
        menu_fn: None,
        tray: None,
        tray_fn: None,
        hotkeys: None,
        hotkey_fn: None,
        media_fn: None,
        titlebar: TitlebarStyle::Native,
        material: Material::None,
        material_state: MaterialState::FollowsWindow,
        traffic_light_inset: None,
        title_band: None,
        frame_log_every: DEFAULT_FRAME_LOG_EVERY,
        before_frame: Vec::new(),
        theme_file: None,
    }
}

/// How many frames apart the frame-time summary is printed in debug builds.
const DEFAULT_FRAME_LOG_EVERY: u64 = 120;

impl WindowConfig {
    /// Initial window size, in logical points.
    pub fn size(mut self, width: f32, height: f32) -> Self {
        self.size = Size::new(width, height);
        self
    }

    /// Minimum window size, in logical points.
    pub fn min_size(mut self, width: f32, height: f32) -> Self {
        self.min_size = Some(Size::new(width, height));
        self
    }

    /// Whether the window may be resized.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// The complete theme (preset + appearance).
    ///
    /// Setting a theme with an explicit appearance **pins** the appearance: OS
    /// dark-mode changes are no longer followed. Call
    /// [`WindowConfig::follow_system_appearance`] to undo that.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self.appearance_source = AppearanceSource::Locked;
        self
    }

    /// The theme as configured so far, before any OS setting is folded in. An
    /// accent the application chose itself is part of it.
    pub fn configured_theme(&self) -> Theme {
        match self.accent.color(None) {
            Some(accent) => self.theme.with_accent(accent),
            None => self.theme,
        }
    }

    /// Change only the preset; the appearance keeps following its current
    /// source.
    pub fn preset(mut self, preset: Preset) -> Self {
        self.theme = self.theme.with_preset(preset);
        self
    }

    /// Change only how densely the interface is drawn.
    ///
    /// [`Density::Compact`] is what a desktop window next to native ones wants;
    /// the default is the roomier one that also suits touch.
    pub fn density(mut self, density: Density) -> Self {
        self.theme = self.theme.with_density(density);
        self
    }

    /// Pin the appearance to a specific value.
    pub fn appearance(mut self, appearance: Appearance) -> Self {
        self.theme = self.theme.with_appearance(appearance);
        self.appearance_source = AppearanceSource::Locked;
        self
    }

    /// Follow the OS dark mode live (INTEGRASI-NATIVE §6).
    pub fn follow_system_appearance(mut self) -> Self {
        self.appearance_source = AppearanceSource::System;
        self
    }

    /// The per-frame scene builder.
    ///
    /// Without it, the window is painted with the active theme's `background`
    /// token — enough to prove the window → surface → token path works.
    pub fn on_frame(mut self, scene_fn: impl FnMut(&FrameContext<'_>) -> Scene + 'static) -> Self {
        self.scene_fn = Some(Box::new(scene_fn));
        self
    }

    /// The glyph atlas source for text commands.
    ///
    /// Without it, a `GlyphRun` command inside the scene **produces no pixels**
    /// — the backend has no bitmap to draw. What is normally handed over is the
    /// same `silka_text::TextEngine` that `on_frame` uses:
    ///
    /// ```no_run
    /// # use std::cell::RefCell;
    /// # use std::rc::Rc;
    /// # use silka_platform::window;
    /// # use silka_paint::{Color, Scene};
    /// # struct TextEngine;
    /// # impl silka_paint::GlyphSource for TextEngine {
    /// #   fn atlas_size(&self, _: silka_paint::GlyphFormat) -> u32 { 0 }
    /// #   fn atlas_pixels(&self, _: silka_paint::GlyphFormat) -> &[u8] { &[] }
    /// #   fn take_dirty(&mut self, _: silka_paint::GlyphFormat) -> Option<silka_paint::AtlasRegion> { None }
    /// #   fn placement(&self, _: silka_paint::GlyphImageId) -> Option<silka_paint::GlyphPlacement> { None }
    /// # }
    /// let engine = Rc::new(RefCell::new(TextEngine));
    /// let for_scene = engine.clone();
    /// window("My app")
    ///     .on_frame(move |ctx| {
    ///         let mut engine = for_scene.borrow_mut();
    ///         // … engine.draw(&mut scene, …) …
    ///         Scene::new(ctx.theme().color.background)
    ///     })
    ///     .glyphs(engine);
    /// ```
    ///
    /// The contract still holds: all that crosses over is the
    /// `silka_paint::GlyphSource` trait — the shell has no idea what a font is,
    /// and the backend has no idea what winit is.
    pub fn glyphs<G: GlyphSource + 'static>(mut self, glyphs: Rc<RefCell<G>>) -> Self {
        self.glyphs = Some(glyphs as GlyphsRef);
        self
    }

    /// The image atlas the backend uploads bitmaps from.
    ///
    /// Usually the application's [`silka_paint::ImageAtlas`]. Without it,
    /// `Command::Image` draws nothing at all — the same negative-control
    /// behaviour a missing glyph source has, and for the same reason: drawing
    /// nothing is honest, drawing garbage is not.
    pub fn images<I: ImageSource + 'static>(mut self, images: Rc<RefCell<I>>) -> Self {
        self.images = Some(images as ImagesRef);
        self
    }

    /// The accessibility tree builder (§3.8).
    ///
    /// Usually `move || tree.access_tree(router.focus().focused())`. Without
    /// it, the window is still **visible** to a screen reader — with its title
    /// as the name — only its contents are empty; the application is never
    /// totally blind the way GPUI/Floem/Makepad are (§7.2).
    ///
    /// The closure is called only while assistive technology is active.
    pub fn on_access(mut self, access_fn: impl FnMut() -> AccessTree + 'static) -> Self {
        self.access_fn = Some(Box::new(access_fn));
        self
    }

    /// Handler for action requests from assistive technology (a VoiceOver
    /// click, and so on).
    ///
    /// The request has already been validated against the tree that was
    /// actually sent: dead nodes and actions that were never advertised never
    /// reach this point.
    pub fn on_access_action(
        mut self,
        action_fn: impl FnMut(AccessActionRequest) + 'static,
    ) -> Self {
        self.access_action_fn = Some(Box::new(action_fn));
        self
    }

    /// Handler for input events (pointer, keyboard, scroll, IME).
    ///
    /// Events arrive in the framework's vocabulary — no winit type crosses over
    /// (§3.2 applied to input). The normal path is a single line:
    ///
    /// ```no_run
    /// # use silka_platform::window;
    /// # use silka_core::input::InputRouter;
    /// # use silka_core::tree::RenderTree;
    /// # use std::cell::RefCell;
    /// # use std::rc::Rc;
    /// let tree = Rc::new(RefCell::new(RenderTree::new()));
    /// let router = Rc::new(RefCell::new(InputRouter::new()));
    /// window("My app")
    ///     .on_input(move |event| router.borrow_mut().dispatch(&mut tree.borrow_mut(), event))
    ///     .run()
    ///     .unwrap();
    /// ```
    ///
    /// What comes back decides what the shell does next:
    /// [`silka_core::input::Response::dirty`] wakes the renderer (and it is the
    /// **only** thing that wakes it — §3.5), `ime` is translated into
    /// `set_ime_allowed`/`set_ime_cursor_area`, and `cursor` into
    /// `set_cursor`.
    pub fn on_input(
        mut self,
        input_fn: impl FnMut(&InputEvent) -> InputResponse + 'static,
    ) -> Self {
        self.input_fn = Some(Box::new(input_fn));
        self
    }

    /// The escape hatch's opening move: called once, after the window exists
    /// and **before it is ever shown** (INTEGRASI-NATIVE §8).
    ///
    /// That moment is the point of this hook. A transparent titlebar, an
    /// extended DWM frame, a window level, a vibrancy layer — all of them are
    /// visible mistakes if applied one frame after the window appears, and
    /// invisible if applied here. The surface and the accessibility adapter
    /// already exist, so it is also the earliest safe place to attach a native
    /// layer of one's own.
    ///
    /// ```no_run
    /// # use silka_platform::window;
    /// window("Editor")
    ///     .on_native_ready(|native| {
    ///         #[cfg(target_os = "macos")]
    ///         if let Some(w) = native.ns_window() {
    ///             w.setTitlebarAppearsTransparent(true);
    ///         }
    ///         #[cfg(target_os = "windows")]
    ///         if let Some(hwnd) = native.hwnd() {
    ///             // … DwmExtendFrameIntoClientArea(HWND(hwnd as *mut _), …) …
    ///             let _ = hwnd;
    ///         }
    ///     })
    ///     .run()
    ///     .unwrap();
    /// ```
    ///
    /// The [`NativeWindow`] handed over is cheap to clone and keeps the window
    /// alive, so an application that needs the handle later stores **it**, not
    /// the raw pointer.
    pub fn on_native_ready(mut self, ready: impl FnMut(&NativeWindow) + 'static) -> Self {
        self.native_ready_fn = Some(Box::new(ready));
        self
    }

    /// Raw window events, **before** the framework processes them
    /// (INTEGRASI-NATIVE §8).
    ///
    /// The hook sees every event in winit's own vocabulary — the one place the
    /// framework hands out a winit type on purpose (§3.2 holds everywhere else)
    /// — and decides what happens next with [`NativeFlow`]:
    ///
    /// ```no_run
    /// # use silka_platform::{window, NativeFlow};
    /// # let has_unsaved_changes = || true;
    /// window("Editor")
    ///     .on_native_event(move |e| {
    ///         if e.is_close_requested() && has_unsaved_changes() {
    ///             // The window stays open; the application shows its own
    ///             // "save changes?" dialog.
    ///             return NativeFlow::Consume;
    ///         }
    ///         NativeFlow::Continue
    ///     })
    ///     .run()
    ///     .unwrap();
    /// ```
    ///
    /// [`NativeFlow::Consume`] skips the shell's **own** handling of that event
    /// — input routing, resize, redraw scheduling, closing the window. The
    /// accessibility adapter still sees it: it only observes window focus and
    /// geometry, and letting a hook silently corrupt the a11y tree would break
    /// §3.8 in a way nobody would trace back to their own code. Consuming
    /// [`NativeEvent::is_redraw_requested`] stops the frame from being drawn at
    /// all — almost never what is meant.
    ///
    /// What this hook does *not* see: OS messages below winit's own level (an
    /// `NSEvent` before AppKit dispatch, a `WM_` message before
    /// `DefWindowProc`). Those are reached the way any native application
    /// reaches them, starting from
    /// [`NativeWindow::raw_handle`](crate::NativeWindow::raw_handle).
    pub fn on_native_event(
        mut self,
        hook: impl FnMut(&NativeEvent<'_>) -> NativeFlow + 'static,
    ) -> Self {
        self.native_event_fn = Some(Box::new(hook));
        self
    }

    /// Follow the **OS accent color** (INTEGRASI-NATIVE §6) — the default.
    ///
    /// What the OS reports replaces the whole accent family, not just one
    /// token: hover, pressed, the soft badge fill, the focus ring, and the
    /// content color that has to stay readable on top of it
    /// ([`silka_theme::Theme::with_accent`]). When the OS has no accent — macOS
    /// left on "Multicolor", a desktop with no such concept — the preset's own
    /// accent applies, so there is never a hole.
    pub fn follow_system_accent(mut self) -> Self {
        self.accent = AccentSource::System;
        self
    }

    /// Pin the accent to the preset's own color; the OS setting is ignored.
    ///
    /// This is what a **branded** application wants: a purple product does not
    /// turn green because the user likes green.
    pub fn preset_accent(mut self) -> Self {
        self.accent = AccentSource::Preset;
        self
    }

    /// Pin the accent to a specific color.
    pub fn accent(mut self, accent: Color) -> Self {
        self.accent = AccentSource::Custom(accent);
        self
    }

    /// Pin the OS lifecycle settings by hand — nothing is read from the OS
    /// afterwards.
    ///
    /// Two uses, both real: a screenshot/CI run that must produce the same
    /// pixels on every machine (§9.5), and an application that reads a setting
    /// the framework does not yet know how to read — Windows' colorization
    /// color, `NSWorkspace`'s accessibility flags from inside a sandbox — and
    /// hands the answer over through the escape hatch (§8).
    ///
    /// ```no_run
    /// # use silka_platform::{window, SystemSettings};
    /// # use silka_core::animation::Motion;
    /// window("Snapshot")
    ///     .system_settings(SystemSettings {
    ///         motion: Motion::Reduced,
    ///         ..SystemSettings::DEFAULT
    ///     })
    ///     .run()
    ///     .unwrap();
    /// ```
    pub fn system_settings(mut self, settings: SystemSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Remember this window's geometry and the application's own state between
    /// runs (INTEGRASI-NATIVE §6, "session restore").
    ///
    /// The store is read once, before the window is created, and written once,
    /// when the application quits. The window geometry is put in by the shell;
    /// everything else comes from [`WindowConfig::on_quit`].
    ///
    /// ```no_run
    /// # use silka_platform::{window, FileStore};
    /// window("Gallery")
    ///     .restore_state(FileStore::for_app("Gallery"))
    ///     .run()
    ///     .unwrap();
    /// ```
    ///
    /// A saved position is only reused if it is still **reachable**: a window
    /// last seen on a monitor that has since been unplugged comes back where
    /// the OS puts it, not at `x = 3000` where nobody would ever find it
    /// ([`restore_placement`]).
    pub fn restore_state<S: StateStore + 'static>(mut self, store: S) -> Self {
        self.store = Some(Box::new(store));
        self
    }

    /// Whether a stored geometry is applied to the window at startup.
    ///
    /// `false` keeps the store for the application's own values while letting
    /// the OS place the window — what a document window that always opens
    /// cascaded wants.
    pub fn restore_geometry(mut self, restore: bool) -> Self {
        self.restore_geometry = restore;
        self
    }

    /// The last moment before the application closes (INTEGRASI-NATIVE §6).
    ///
    /// The handler is given the [`SessionState`] that is about to be written —
    /// with the window geometry already filled in — and may add to it. It runs
    /// exactly once, whether the user closed the window, quit through the menu,
    /// or the OS is logging them out.
    ///
    /// ```no_run
    /// # use silka_platform::window;
    /// # let open_document = || "/tmp/a.txt".to_string();
    /// window("Editor")
    ///     .on_quit(move |quit| quit.remember("document", open_document()))
    ///     .run()
    ///     .unwrap();
    /// ```
    ///
    /// A handler may also refuse the close with
    /// [`QuitContext::cancel`] — but only when the quit is still cancellable
    /// ([`QuitReason::can_cancel`]): vetoing an OS logout is not a right an
    /// application has.
    ///
    /// Without a [`WindowConfig::restore_state`] store the handler still runs;
    /// what it writes is simply thrown away, which keeps "does my quit path
    /// work?" answerable without a file on disk.
    pub fn on_quit(mut self, quit: impl FnMut(&mut QuitContext) + 'static) -> Self {
        self.quit_fn = Some(Box::new(quit));
        self
    }

    // -- native integration (INTEGRASI-NATIVE §1–§2) ------------------------

    /// The application menubar.
    ///
    /// On macOS it belongs to the whole application, not to this window; the
    /// window is simply the moment at which there is something to install it
    /// from. Use [`crate::menu::menubar`] to get one that already carries the
    /// standard Edit menu — without it ⌘C and ⌘V never reach a focused text
    /// field, whatever the widget layer does.
    ///
    /// ```no_run
    /// use silka_platform::menu::{item, menu, menubar};
    /// use silka_platform::window;
    ///
    /// window("Editor")
    ///     .menubar(menubar("Editor").menu(menu("File").item(item("file.new", "New"))))
    ///     .on_menu(|a| {
    ///         if a.is("file.new") { /* … */ }
    ///         silka_platform::Dirty::LAYOUT
    ///     })
    ///     .run()
    ///     .unwrap();
    /// ```
    pub fn menubar(mut self, menubar: MenuBar) -> Self {
        self.menubar = Some(menubar);
        self
    }

    /// Handler for menu items chosen by the user.
    ///
    /// What it returns decides whether a frame happens: [`Dirty::NONE`] leaves
    /// the window asleep, anything else schedules a frame.
    pub fn on_menu(mut self, handler: impl FnMut(&MenuActivation) -> Dirty + 'static) -> Self {
        self.menu_fn = Some(Box::new(handler));
        self
    }

    /// The application's icon: the Dock on macOS, the title bar and taskbar on
    /// Windows and X11.
    ///
    /// One square picture of at least 512 pixels does for all of them. On
    /// macOS an application started from its own bundle keeps the bundle's
    /// icon. Wayland takes the icon from the installed `.desktop` file instead.
    ///
    /// ```
    /// use silka_platform::{window, RgbaImage};
    ///
    /// let icon = RgbaImage::solid(512, 512, [0x0A, 0x84, 0xFF, 0xFF]).unwrap();
    /// let config = window("Editor").icon(icon);
    /// # let _ = config;
    /// ```
    pub fn icon(mut self, icon: RgbaImage) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A tray / status-bar icon, created alongside the window.
    pub fn tray(mut self, tray: TrayConfig) -> Self {
        self.tray = Some(tray);
        self
    }

    /// Handler for tray-icon gestures.
    pub fn on_tray(mut self, handler: impl FnMut(&TrayActivation) -> Dirty + 'static) -> Self {
        self.tray_fn = Some(Box::new(handler));
        self
    }

    /// Global hotkeys, registered once the event loop is running
    /// (INTEGRASI-NATIVE §3).
    ///
    /// Registration is deliberately not done by the caller: both back-ends
    /// want the thread that pumps the event loop — macOS installs a Carbon
    /// handler on the application event target, Windows creates a message-only
    /// window — and this is the one place in the framework that knows when
    /// that thread has a loop on it.
    ///
    /// The registration lives exactly as long as the window does, so quitting
    /// gives every combination back to the desktop.
    ///
    /// A refusal is reported and stepped over rather than propagated, for the
    /// same reason a menubar's is: an application whose window will not open
    /// because another program owns ⌘⇧Space is worse than one whose global
    /// shortcut does not work.
    ///
    /// ```no_run
    /// use silka_core::input::{KeyCode, Modifiers};
    /// use silka_platform::hotkey::hotkeys;
    /// use silka_platform::menu::shortcut;
    /// use silka_platform::{window, Dirty};
    ///
    /// let mut keys = hotkeys();
    /// keys.add(
    ///     "app.quick_open",
    ///     shortcut(Modifiers::COMMAND | Modifiers::SHIFT, KeyCode::Character('k')),
    /// );
    ///
    /// window("Editor")
    ///     .hotkeys(keys)
    ///     .on_hotkey(|a| {
    ///         if a.is("app.quick_open") && a.is_pressed() { /* … */ }
    ///         Dirty::PAINT
    ///     })
    ///     .run()
    ///     .unwrap();
    /// ```
    pub fn hotkeys(mut self, hotkeys: HotkeyManager) -> Self {
        self.hotkeys = Some(hotkeys);
        self
    }

    /// Handler for global hotkeys.
    ///
    /// Fires for both the press and the release edge; `a.is_pressed()` picks
    /// the common one.
    pub fn on_hotkey(mut self, handler: impl FnMut(&HotkeyActivation) -> Dirty + 'static) -> Self {
        self.hotkey_fn = Some(Box::new(handler));
        self
    }

    /// Handler for media keys (INTEGRASI-NATIVE §3).
    ///
    /// Only fires while a [`MediaSession`](crate::media::MediaSession) is
    /// alive: installing the session is what claims the keys, and every press
    /// that arrives here has already been filtered against the capability set
    /// it was installed with. Resolve
    /// [`MediaKey::PlayPause`](crate::media::MediaKey::PlayPause) with
    /// [`MediaKey::resolve`](crate::media::MediaKey::resolve) — the OS sends
    /// one key for both directions.
    ///
    /// ```
    /// use silka_platform::{window, Dirty};
    /// use silka_platform::media::{MediaKey, PlaybackState};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # if !cfg!(debug_assertions) { return Ok(()); } // doctest: no window here
    /// window("Player")
    ///     .on_media_key(|key| {
    ///         let _ = key.resolve(PlaybackState::Playing);
    ///         Dirty::PAINT
    ///     });
    /// # Ok(())
    /// # }
    /// ```
    pub fn on_media_key(
        mut self,
        handler: impl FnMut(&crate::media::MediaKey) -> Dirty + 'static,
    ) -> Self {
        self.media_fn = Some(Box::new(handler));
        self
    }

    /// How much of the OS titlebar to keep (INTEGRASI-NATIVE §1).
    ///
    /// Titlebar shape is decided when the window is created, so this is a
    /// window-configuration call and not something that can be changed later.
    pub fn titlebar(mut self, style: TitlebarStyle) -> Self {
        self.titlebar = style;
        self
    }

    /// Translucency behind the window (REKOMENDASI §3.6).
    ///
    /// Honoured only while the OS is not asking for reduced transparency; see
    /// [`crate::titlebar::apply_material`]. The window keeps its opaque token
    /// background in that case, so there is always something correct to fall
    /// back to.
    pub fn material(mut self, material: Material) -> Self {
        self.material = material;
        self
    }

    /// Whether the material dims when the window loses focus.
    pub fn material_state(mut self, state: MaterialState) -> Self {
        self.material_state = state;
        self
    }

    /// Move the macOS traffic lights, in logical points from the window's
    /// top-left corner.
    ///
    /// Only meaningful together with a custom [`titlebar`](Self::titlebar). The
    /// shell re-applies the inset after every resize, because AppKit puts the
    /// buttons back where it wants them.
    pub fn traffic_light_inset(mut self, x: f32, y: f32) -> Self {
        self.traffic_light_inset = Some(silka_paint::Point::new(x, y));
        self
    }

    /// Let the application's own top bar, `height` points tall, be the titlebar.
    ///
    /// On macOS the content runs to the top of the window and the traffic lights
    /// sit centred in that band. A press there that nothing in the application
    /// claims moves the window, and a double click does what the user chose for
    /// titlebars. Elsewhere this changes nothing: the OS keeps its own frame.
    ///
    /// Leave room for the buttons with [`WindowButtonsInset`], which
    /// [`run_app`](crate::run_app) puts in `Env`; an application that drives its
    /// own runtime passes [`WindowConfig::window_buttons_inset`] along.
    ///
    /// ```
    /// use silka_platform::window;
    ///
    /// let plain = window("Notes");
    /// assert_eq!(plain.window_buttons_inset().0, 0.0);
    /// let unified = plain.unified_titlebar(44.0);
    /// assert_eq!(unified.window_buttons_inset().0 > 0.0, cfg!(target_os = "macos"));
    /// ```
    pub fn unified_titlebar(mut self, height: f32) -> Self {
        if !cfg!(target_os = "macos") {
            return self;
        }
        self.title_band = Some(height);
        self.titlebar(TitlebarStyle::Transparent)
            .traffic_light_inset(TRAFFIC_LIGHTS_START, (height - TRAFFIC_LIGHT_SIZE) * 0.5)
    }

    /// The room the window's buttons need in this window's top band.
    pub fn window_buttons_inset(&self) -> WindowButtonsInset {
        WindowButtonsInset(match self.title_band {
            Some(_) => TRAFFIC_LIGHTS_WIDTH,
            None => 0.0,
        })
    }

    /// Interval between frame-time summaries in debug builds.
    ///
    /// `0` disables the periodic summary; frames that blow the vsync budget are
    /// still reported. In release builds the measurement still runs (it is
    /// cheap) but nothing is printed.
    pub fn frame_log_every(mut self, frames: u64) -> Self {
        self.frame_log_every = frames;
        self
    }

    /// Work an application does at the start of each of its frames.
    ///
    /// For what has no signal to arrive through: draining a channel a thread
    /// writes to, or opening a native dialog that needs the window. It is not a
    /// timer. Frames happen only when something is dirty, so a thread with news
    /// calls [`wake_notifier`](crate::wake_notifier) to get one.
    ///
    /// Read signals with `peek` here; there is no component to subscribe. Given
    /// more than once, the hooks run in that order.
    /// Honoured by [`run_app`], [`run_app_with`] and [`run_runtime`].
    pub fn before_frame(
        mut self,
        hook: impl FnMut(&FrameContext<'_>, &AppRuntime) + 'static,
    ) -> Self {
        self.before_frame.push(Box::new(hook));
        self
    }

    /// Take theme overrides from a token file, and take them again every time
    /// the file is saved while the window is open.
    ///
    /// Colours, radii, spacing and type sizes change without a compile; the
    /// format is in [`silka_theme::dev`]. A development tool: an application
    /// normally sets it only under `cfg!(debug_assertions)`. While the file does
    /// not parse, the last version that did stays on screen and the reason is
    /// printed. Honoured by [`run_app`], [`run_app_with`] and [`run_runtime`].
    pub fn theme_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.theme_file = Some(path.into());
        self
    }

    /// Open the window and run the event loop until the window is closed.
    ///
    /// The event loop uses [`ControlFlow::Wait`]: **nothing** spins while idle.
    /// A frame is drawn only when the OS asks for a redraw or something marks
    /// the window dirty (REKOMENDASI §3.5).
    pub fn run(self) -> Result<(), PlatformError> {
        // The event loop carries a *user event*: that is the accessibility
        // return path from any OS thread back to the UI thread (§3.8).
        let event_loop = EventLoop::<ShellEvent>::with_user_event()
            .build()
            .map_err(|e| PlatformError::EventLoop(e.to_string()))?;
        // Only a real window: a headless application must not change what the
        // user has copied.
        silka_core::clipboard::install(std::rc::Rc::new(crate::clipboard::SystemText::default()));
        let proxy = event_loop.create_proxy();
        let mut shell = Shell::new(self, proxy);
        event_loop
            .run_app(&mut shell)
            .map_err(|e| PlatformError::EventLoop(e.to_string()))?;
        match shell.error.take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Open a window and run a reactive application inside it — **the
/// run-an-application API** (REKOMENDASI §2.5).
///
/// This is the shape application authors see: a window, a closure that returns
/// a view tree, and not one seam in between that has to be assembled by hand.
///
/// ```no_run
/// use silka_platform::{run_app, window};
/// use silka_core::app::component;
/// use silka_core::signals::use_signal;
/// use silka_core::view::{column, fixed};
///
/// run_app(window("Counter").size(480.0, 320.0), |_cx| {
///     let count = use_signal(|| 0i32);
///     column([component("number", move |_| {
///         fixed(120.0, 20.0 + count.get() as f32).into()
///     })])
///     .into()
/// })
/// .unwrap();
/// ```
///
/// What this function wires up, and why:
///
/// - **`on_frame` produces the scene from the lifecycle**, not from a
///   hand-assembled scene: `AppRuntime::frame()` runs rebuild → diff → layout →
///   paint, and all that crosses over to the backend is still a
///   [`silka_paint::Scene`] (§3.2).
/// - **`on_input` routes events into that same tree** and returns the reason it
///   is dirty — including dirtiness born from signal writes inside the handler.
/// - **`on_access` builds the a11y tree from that same frame's geometry**, with
///   focus taken from the router (§3.8).
/// - **The theme is provided as a `Signal<Theme>`** in
///   [`silka_core::app::Env`]: an OS dark-mode change writes that signal, and
///   **only** the components that actually read the theme are rebuilt (§2.7).
///
/// The "render only when dirty" promise stays intact: once a frame is done, the
/// shell asks for another one only if
/// [`silka_core::app::AppRuntime::is_idle`] is false.
///
/// Any [`WindowConfig::on_frame`], [`WindowConfig::on_input`], and
/// [`WindowConfig::on_access`] already set on `config` are **replaced** by this
/// function.
pub fn run_app(
    config: WindowConfig,
    build: impl Fn(&BuildCtx) -> View + 'static,
) -> Result<(), PlatformError> {
    connect_app(config, build).run()
}

/// [`run_app`] **with an animation driver** — the shape used by applications
/// that use animated widgets.
///
/// `animate` is called once per frame **before** the rebuild → layout → paint
/// cycle, with that frame's render tree and [`Tick`]; what it returns is the
/// dirty reason, and as long as it keeps naming
/// [`Dirty::ANIMATION`](silka_core::scheduler::Dirty::ANIMATION) the shell
/// keeps asking for another frame. Once every spring settles, the event loop
/// goes back to waiting — the presence of animation does not break the "render
/// only when dirty" promise (§3.5).
///
/// The signature of `animate` deliberately matches `silka_widgets::advance`, so
/// an ordinary application only has to write:
///
/// ```no_run
/// # use silka_platform::{run_app_with, window};
/// # use silka_core::view::fixed;
/// # fn advance(_: &mut silka_core::tree::RenderTree, _: &silka_core::animation::Tick)
/// #     -> silka_core::scheduler::Dirty { silka_core::scheduler::Dirty::NONE }
/// run_app_with(window("Demo"), |_cx| fixed(80.0, 24.0).into(), advance).unwrap();
/// ```
pub fn run_app_with(
    config: WindowConfig,
    build: impl Fn(&BuildCtx) -> View + 'static,
    animate: impl FnMut(&mut RenderTree, &Tick) -> Dirty + 'static,
) -> Result<(), PlatformError> {
    connect_app_with(config, build, animate).run()
}

/// [`run_app_with`] for a runtime that already exists.
///
/// For an application that puts its own state in
/// [`Env`](silka_core::app::Env): build the runtime once with [`headless_app`]
/// and [`AppRuntime::with_env`], open a window on it here, and let the tests
/// drive the very same function.
///
/// The theme the runtime was built with is the window's theme. Whether its
/// appearance follows the OS is still up to `config`.
///
/// ```no_run
/// use silka_core::app::AppRuntime;
/// use silka_core::scheduler::Dirty;
/// use silka_core::view::fixed;
/// use silka_platform::{headless_app, run_runtime, window};
/// use silka_theme::Theme;
///
/// struct Library(Vec<String>);
///
/// fn app() -> AppRuntime {
///     headless_app(Theme::default(), |_cx| fixed(80.0, 24.0).into())
///         .with_env(|_| Library(Vec::new()))
/// }
///
/// run_runtime(window("Library"), app(), |_, _| Dirty::NONE).unwrap();
/// ```
pub fn run_runtime(
    config: WindowConfig,
    app: AppRuntime,
    animate: impl FnMut(&mut RenderTree, &Tick) -> Dirty + 'static,
) -> Result<(), PlatformError> {
    connect_runtime(config, app, animate).run()
}

/// An [`AppRuntime`] **assembled exactly like [`run_app`] does**, without a
/// window and without a GPU (REKOMENDASI §9.5).
///
/// This is the entry point for headless integration tests: the same page that
/// shows up in a window runs here, is fed input events through
/// [`AppRuntime::dispatch`], and its [`AppRuntime::scene`] can then be rendered
/// into an offscreen texture and have its pixels counted. Because `run_app`
/// itself uses this function, the [`Env`](silka_core::app::Env) values the
/// application sees cannot
/// differ between "on screen" and "in CI".
///
/// What is provided is identical to `run_app`:
///
/// - `Signal<Theme>` — a dark-mode/preset change rebuilds only the components
///   that actually read it (§2.7).
/// - `Signal<ThemeChoice>` — what the application chose over that theme; change
///   it through [`ThemeControl`](crate::ThemeControl).
/// - `Signal<ScaleFactor>` — the screen resolution used for text rasterisation
///   (§3.3).
///
/// ```
/// use silka_platform::headless_app;
/// use silka_core::view::fixed;
/// use silka_theme::{Appearance, Theme};
///
/// let theme = Theme::cupertino(Appearance::Dark);
/// let mut ui = headless_app(theme, |_cx| fixed(120.0, 24.0).into()).sized(320.0, 200.0);
/// ui.frame();
/// assert_eq!(ui.scene().clear_color(), theme.color.background);
/// ```
pub fn headless_app(theme: Theme, build: impl Fn(&BuildCtx) -> View + 'static) -> AppRuntime {
    AppRuntime::new(build)
        .clear_color(theme.color.background)
        .with_env(move |rt| rt.signal(theme))
        .with_env(|rt| rt.signal(ThemeChoice::default()))
        // An honest starting value: before a window exists, the scale factor
        // genuinely is unknown. The shell overwrites it on the first frame.
        .with_env(|rt| rt.signal(ScaleFactor::ONE))
        .with_env(|_| WindowButtonsInset::default())
}

/// The part of [`run_app`] that never touches the event loop.
///
/// Split out so the seams can be tested headlessly: tests call the `scene_fn`,
/// `input_fn`, and `access_fn` installed here with a hand-made
/// [`FrameContext`], without a window and without a GPU.
fn connect_app(config: WindowConfig, build: impl Fn(&BuildCtx) -> View + 'static) -> WindowConfig {
    connect_app_with(config, build, |_, _| Dirty::NONE)
}

/// [`connect_app`] with an animation driver (see [`run_app_with`]).
fn connect_app_with(
    config: WindowConfig,
    build: impl Fn(&BuildCtx) -> View + 'static,
    animate: impl FnMut(&mut RenderTree, &Tick) -> Dirty + 'static,
) -> WindowConfig {
    let app = headless_app(config.theme, build);
    connect_runtime(config, app, animate)
}

/// Wire a runtime to a window's callbacks (see [`run_runtime`]).
fn connect_runtime(
    mut config: WindowConfig,
    app: AppRuntime,
    mut animate: impl FnMut(&mut RenderTree, &Tick) -> Dirty + 'static,
) -> WindowConfig {
    // The runtime was built with a theme; without this the first frame would
    // replace it with whatever the window happened to be configured with.
    if let Some(theme) = app.env::<Signal<Theme>>() {
        config.theme = theme.peek();
    }
    let inset = config.window_buttons_inset();
    let app = Rc::new(RefCell::new(app.with_env(move |_| inset)));
    // The async bridge's return path (§9.6): a task that finishes while the
    // window is idle wakes the loop, and the next frame applies its result. The
    // proxy does not exist yet — `wake_notifier` looks it up per call, so this
    // is installed once, here, and starts working when the loop does.
    app.borrow()
        .tasks()
        .notify_with(crate::event::wake_notifier());

    let accent = config.accent;
    let mut before_frame = std::mem::take(&mut config.before_frame);
    let mut theme_file = config.theme_file.take().map(LiveThemeFile::new);

    let for_frame = app.clone();
    let for_input = app.clone();
    let for_access = app;

    config
        .on_frame(move |ctx| {
            let mut ui = for_frame.borrow_mut();
            // Changes from the shell land first so this frame's rebuild
            // already sees them — not one frame later.
            ui.resize(ctx.size());
            for hook in &mut before_frame {
                hook(ctx, &ui);
            }
            let choice = ui
                .env::<Signal<ThemeChoice>>()
                .map(|choice| choice.peek())
                .unwrap_or_default();
            let mut theme = choice.over(*ctx.theme(), ctx.settings(), accent);
            if let Some(file) = &mut theme_file {
                theme = file.apply(theme);
            }
            ui.set_clear_color(theme.color.background);
            if let Some(signal) = ui.env::<Signal<Theme>>() {
                signal.set_if_changed(theme);
            }
            // Text must be rasterised at the real screen resolution (§3.3); a
            // window moved to another monitor writes this signal, and only the
            // components that read it are rebuilt.
            if let Some(scale) = ui.env::<Signal<ScaleFactor>>() {
                scale.set_if_changed(ScaleFactor(ctx.scale_factor() as f32));
            }
            ui.set_vsync(ctx.vsync());
            // Reduced motion is part of the animation contract, not a widget's
            // own business (§6): from here every `Tick` carries it, and a
            // change asks for the one frame that lets decorative motion already
            // in flight finish itself off.
            ui.set_motion(ctx.motion());

            // Springs are advanced **before** the frame: the value that moves
            // becomes this frame's value, not the next frame's (§3.5). Its `dt`
            // is computed from a real clock by `AnimationDriver`, never from a
            // 16.6 ms constant.
            ui.animate(&mut animate);

            let report = ui.frame();
            // The frame reconciled the router with the tree it just produced
            // (`InputRouter::sync`). Everything that reconciliation asks for is
            // already in the scheduler except the IME session of a text field
            // that has just been removed — that one has no event to travel back
            // on and must be handed to the shell here.
            if let Some(request) = report.ime {
                ctx.request_ime(request);
            }

            // The only way a next frame happens: something is still dirty (an
            // unsettled spring, a signal written during build).
            if !ui.is_idle() {
                ctx.request_animation_frame();
            }
            ui.scene().clone()
        })
        .on_input(move |event| for_input.borrow_mut().dispatch(event))
        .on_access(move || for_access.borrow().access_tree())
}

/// The theme the user actually sees: the configured theme with the OS
/// settings folded in (INTEGRASI-NATIVE §6).
///
/// A free function rather than a method so the rule can be tested without a
/// window — the shell is unreachable from a unit test, and "which theme does a
/// frame get?" is exactly the kind of question that must not go untested.
fn effective_theme(theme: Theme, settings: SystemSettings, accent: AccentSource) -> Theme {
    settings.apply(theme, accent)
}

/// Carry out one IME request on the window, keeping `active` in step with what
/// the OS has actually been told.
///
/// Shared by the two paths that can produce one: an event routed through
/// [`Shell::input`], and a frame that pruned the focus of a text field which
/// has just been removed from the tree. Without the second one, the candidate
/// window keeps hovering over a panel that no longer exists.
fn apply_ime(window: &Window, active: &mut bool, request: Option<ImeRequest>) {
    match request {
        Some(ImeRequest::Enable { area }) => {
            if !*active {
                window.set_ime_allowed(true);
                *active = true;
            }
            let (position, size) = ime_area_to_winit(area);
            window.set_ime_cursor_area(position, size);
        }
        Some(ImeRequest::Update { area }) => {
            let (position, size) = ime_area_to_winit(area);
            window.set_ime_cursor_area(position, size);
        }
        Some(ImeRequest::Disable) if *active => {
            window.set_ime_allowed(false);
            *active = false;
        }
        // An IME that is already off does not need turning off again.
        Some(ImeRequest::Disable) | None => {}
    }
}

fn background_from_token(ctx: &FrameContext<'_>) -> Scene {
    Scene::new(ctx.theme().color.background)
}

/// The default a11y tree: a single window node named after the application.
///
/// An application that has not yet wired up its render tree is still
/// **visible** to a screen reader — its window has a name and can be focused.
/// Total blindness (GPUI, Floem, Makepad — §7.2) is not a default state that
/// can happen here.
fn window_only_tree(title: String) -> AccessFn {
    let mut tree = RenderTree::new();
    tree.set_root_label(title);
    Box::new(move || tree.access_tree(None))
}

struct ShellState {
    window: Arc<Window>,
    /// The installed menubar. Kept here because dropping it takes the menu
    /// down with it (see [`InstalledMenu`]).
    _menu: Option<InstalledMenu>,
    gpu: Gpu,
    surface: WindowSurface,
    vsync: VsyncSource,
    access: AccessAdapter,
}

struct Shell {
    title: String,
    icon: Option<RgbaImage>,
    size: Size,
    min_size: Option<Size>,
    resizable: bool,
    theme: Theme,
    appearance_source: AppearanceSource,
    scene_fn: SceneFn,
    glyphs: Option<GlyphsRef>,
    images: Option<ImagesRef>,
    access_fn: AccessFn,
    access_action_fn: Option<AccessActionFn>,
    input_fn: Option<InputFn>,
    native_ready_fn: Option<NativeReadyFn>,
    native_event_fn: Option<NativeEventFn>,
    /// Where the accent color comes from (§6).
    accent: AccentSource,
    /// The OS settings in effect, re-read on the events the OS already sends.
    settings: SystemSettings,
    /// `Some` when the application pinned the settings by hand; then nothing
    /// is ever read from the OS.
    settings_pinned: bool,
    store: Option<Box<dyn StateStore>>,
    quit_fn: Option<QuitFn>,
    restore_geometry: bool,
    /// Whether the stored geometry has already been consumed. A window that is
    /// rebuilt mid-session (`suspended` → `resumed`) must come back where the
    /// user last dragged it, not where the *previous run* left it.
    geometry_restored: bool,
    /// The geometry the window would return to if it were unmaximized right
    /// now — tracked live, because at quit time the window may be minimized
    /// and reporting nonsense.
    placement: WindowPlacement,
    /// State is written exactly once, whichever path the quit takes.
    state_saved: bool,
    /// The menubar description, installed once the window exists.
    menubar: Option<MenuBar>,
    menu_fn: Option<MenuFn>,
    /// The tray description, created once the event loop is running.
    tray_config: Option<TrayConfig>,
    tray_fn: Option<TrayFn>,
    /// The hotkey set, registered once the event loop is running.
    hotkey_config: Option<HotkeyManager>,
    hotkey_fn: Option<HotkeyFn>,
    media_fn: Option<MediaFn>,
    titlebar: TitlebarStyle,
    material: Material,
    material_state: MaterialState,
    traffic_light_inset: Option<silka_paint::Point>,
    title_band: Option<f32>,
    /// Live tray icon. Dropping it removes the icon, so it is owned here for
    /// the shell's whole life rather than by the window state, which is torn
    /// down and rebuilt on suspend/resume.
    tray: Option<Tray>,
    /// Live hotkey registration. Dropping it gives the combinations back to
    /// the rest of the desktop, so it is owned for the shell's whole life.
    hotkeys: Option<HotkeyRegistration>,
    input: WinitInput,
    ime_active: bool,
    proxy: EventLoopProxy<ShellEvent>,
    state: Option<ShellState>,
    started: Instant,
    scheduler: FrameScheduler,
    logger: FrameLogger,
    error: Option<PlatformError>,
}

impl Shell {
    fn new(config: WindowConfig, proxy: EventLoopProxy<ShellEvent>) -> Self {
        let access_fn = config
            .access_fn
            .unwrap_or_else(|| window_only_tree(config.title.clone()));
        Self {
            title: config.title,
            icon: config.icon,
            size: config.size,
            min_size: config.min_size,
            resizable: config.resizable,
            theme: config.theme,
            appearance_source: config.appearance_source,
            scene_fn: config
                .scene_fn
                .unwrap_or_else(|| Box::new(background_from_token)),
            glyphs: config.glyphs,
            images: config.images,
            access_fn,
            access_action_fn: config.access_action_fn,
            input_fn: config.input_fn,
            native_ready_fn: config.native_ready_fn,
            native_event_fn: config.native_event_fn,
            accent: config.accent,
            settings: config.settings.unwrap_or(SystemSettings::DEFAULT),
            settings_pinned: config.settings.is_some(),
            store: config.store,
            quit_fn: config.quit_fn,
            restore_geometry: config.restore_geometry,
            geometry_restored: false,
            placement: WindowPlacement::sized(config.size),
            state_saved: false,
            menubar: config.menubar,
            menu_fn: config.menu_fn,
            tray_config: config.tray,
            tray_fn: config.tray_fn,
            hotkey_config: config.hotkeys,
            hotkey_fn: config.hotkey_fn,
            media_fn: config.media_fn,
            titlebar: config.titlebar,
            material: config.material,
            material_state: config.material_state,
            traffic_light_inset: config.traffic_light_inset,
            title_band: config.title_band,
            tray: None,
            hotkeys: None,
            input: WinitInput::new(),
            ime_active: false,
            proxy,
            state: None,
            started: Instant::now(),
            scheduler: FrameScheduler::new(),
            logger: FrameLogger::every(frame_log_every(config.frame_log_every)),
            error: None,
        }
    }

    /// The theme as the user actually sees it: preset + appearance, with the
    /// OS accent and the transparency preference applied on top (§6).
    ///
    /// Derived rather than stored, so there is exactly one copy of the truth —
    /// a cached effective theme is how "the accent changed but the focus ring
    /// did not" happens.
    fn effective_theme(&self) -> Theme {
        effective_theme(self.theme, self.settings, self.accent)
    }

    /// Read the OS settings and adopt them, without asking for a frame.
    ///
    /// Used at startup, where the first frame is coming anyway.
    fn read_settings(&mut self) {
        if self.settings_pinned {
            return;
        }
        self.settings = SystemSettings::read(self.theme.appearance);
        #[cfg(debug_assertions)]
        eprintln!("silka: OS settings — {}", self.settings.label());
    }

    /// Re-read the OS settings and, if anything moved, schedule the frame that
    /// shows it.
    ///
    /// Called on events the OS already sends — a theme change, the window
    /// regaining focus after a trip to System Settings. **Never on a timer**:
    /// polling would keep the process awake for a setting that changes twice a
    /// year (§3.5).
    fn refresh_settings(&mut self) {
        if self.settings_pinned {
            return;
        }
        let new = SystemSettings::read(self.theme.appearance);
        let dirty = self.settings.diff(&new);
        if dirty.is_empty() {
            return;
        }
        self.settings = new;
        self.ask(dirty);
    }

    /// Load the saved geometry and turn it into something safe to open now.
    fn restore_geometry(&mut self, event_loop: &ActiveEventLoop) {
        if !self.restore_geometry || self.geometry_restored {
            return;
        }
        self.geometry_restored = true;
        let Some(stored) = self.store.as_ref().and_then(|s| s.load().placement()) else {
            return;
        };
        let monitors: Vec<MonitorArea> = event_loop
            .available_monitors()
            .map(|m| {
                let pos = m.position();
                let size = m.size();
                MonitorArea::new(pos.x, pos.y, size.width, size.height, m.scale_factor())
            })
            .collect();
        let restored = restore_placement(stored, &monitors);
        self.size = restored.size;
        self.placement = restored;
    }

    /// Write down where the window is *right now*.
    ///
    /// Two states are deliberately skipped: a minimized window (whose reported
    /// geometry is meaningless) and a maximized one (whose geometry is the
    /// screen, not the size the user chose). What gets remembered for a
    /// maximized window is therefore the size it will return to — which is what
    /// every well-behaved application does.
    fn record_geometry(&mut self) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        if state.window.is_minimized().unwrap_or(false) {
            return;
        }
        self.placement.maximized = state.window.is_maximized();
        self.placement.scale = state.window.scale_factor();
        if self.placement.maximized {
            return;
        }
        let size = state.surface.logical_size();
        if size.width > 0.0 && size.height > 0.0 {
            self.placement.size = size;
        }
        if let Ok(pos) = state.window.outer_position() {
            self.placement.position = Some((pos.x, pos.y));
        }
    }

    /// The quit path: collect the state, offer it to the application, save it.
    ///
    /// Returns whether the application may actually close. Runs its handler and
    /// its save **exactly once**, however many ways the same quit arrives — the
    /// user closing the window is immediately followed by the event loop
    /// exiting, and saving twice would mean the second, emptier save wins.
    fn close(&mut self, reason: QuitReason) -> bool {
        if self.state_saved {
            return true;
        }
        // Loaded rather than built from scratch: values the application wrote
        // in an earlier run, and has not touched this time, must survive.
        let mut state: SessionState = self.store.as_ref().map(|s| s.load()).unwrap_or_default();
        self.record_geometry();
        state.set_placement(self.placement);

        let mut ctx = QuitContext::new(reason, state);
        if let Some(f) = self.quit_fn.as_mut() {
            f(&mut ctx);
        }
        let (state, cancelled) = ctx.finish();
        if cancelled {
            // Nothing has been written and nothing has been marked done: a
            // later, real quit still gets its turn.
            return false;
        }
        self.state_saved = true;
        if let Some(store) = self.store.as_ref() {
            if let Err(_e) = store.save(&state) {
                // A state file that cannot be written must never take the
                // application down with it: what is lost is a window position,
                // not the user's work.
                #[cfg(debug_assertions)]
                eprintln!("silka: {_e}");
            }
        }
        true
    }

    /// Send the a11y tree to the adapter.
    ///
    /// Split out from [`Shell::draw`] so it can also be called when assistive
    /// technology asks for the initial tree — a moment that does not always
    /// coincide with a frame.
    fn send_a11y(&mut self, full: bool) {
        let Shell {
            state, access_fn, ..
        } = self;
        let Some(state) = state.as_mut() else { return };
        let scale = state.surface.scale_factor();
        if full {
            let tree = (access_fn)();
            state.access.update_full(scale, tree);
        } else {
            state.access.update_with(scale, access_fn);
        }
    }

    fn failed(&mut self, event_loop: &ActiveEventLoop, error: PlatformError) {
        if self.error.is_none() {
            self.error = Some(error);
        }
        event_loop.exit();
    }

    fn create_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), PlatformError> {
        // Session restore happens **before** the window is created: geometry is
        // a window attribute, and applying it afterwards would show the window
        // jumping into place (INTEGRASI-NATIVE §6).
        self.restore_geometry(event_loop);

        // Deliberately hidden at first: the accessibility adapter **must** be
        // attached before the window is ever visible (§3.8). The window is
        // shown once the adapter and the surface are ready.
        let mut attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_resizable(self.resizable)
            .with_visible(false)
            .with_inner_size(LogicalSize::new(
                self.size.width as f64,
                self.size.height as f64,
            ));
        if let Some(min) = self.min_size {
            attrs =
                attrs.with_min_inner_size(LogicalSize::new(min.width as f64, min.height as f64));
        }
        if self.appearance_source == AppearanceSource::Locked {
            attrs = attrs.with_theme(Some(winit_theme_from_appearance(self.theme.appearance)));
        }
        // The titlebar shape is fixed at creation on macOS — after this point
        // `fullSizeContentView` can no longer be turned on (§1).
        attrs = apply_titlebar_style(attrs, self.titlebar);
        if let Some((x, y)) = self.placement.position {
            attrs = attrs.with_position(PhysicalPosition::new(x, y));
        }
        if self.placement.maximized {
            attrs = attrs.with_maximized(true);
        }

        #[cfg(all(unix, not(target_vendor = "apple"), not(target_os = "android")))]
        {
            attrs = crate::icon::identify(attrs);
        }

        let window = event_loop
            .create_window(attrs)
            .map_err(|e| PlatformError::WindowCreation(e.to_string()))?;
        let window = Arc::new(window);

        // Accessibility from day one, not a retrofit (§3.8, §5 point 2).
        let access = AccessAdapter::new(event_loop, &window, self.proxy.clone());

        // Initial appearance from the OS, before the first frame is drawn.
        if self.appearance_source == AppearanceSource::System {
            if let Some(t) = window.theme() {
                self.theme = self.theme.with_appearance(appearance_from_winit(t));
            }
        }

        // …and only now the rest of the §6 settings: the OS accent is a
        // light/dark **pair**, so reading it before the appearance is known
        // would pick the wrong half of it.
        self.read_settings();

        let PhysicalSize { width, height } = window.inner_size();
        // Input speaks logical points; its DPI divisor is learned here.
        self.input.set_scale_factor(window.scale_factor());
        let geometry = SurfaceGeometry::new(width, height, window.scale_factor());
        let (gpu, surface) = Gpu::with_surface(window.clone(), geometry)?;

        // Frame clock source: CADisplayLink on macOS, `request_redraw`
        // elsewhere. Attached idle — nothing is dirty yet.
        let vsync = VsyncSource::attach(window.clone());
        self.scheduler.set_vsync(vsync.vsync());

        #[cfg(debug_assertions)]
        eprintln!(
            "silka: window \"{}\" — backend {} on {} ({}×{} px @ {}x) · vsync {} ({})",
            self.title,
            gpu.backend_name(),
            gpu.adapter_name(),
            width,
            height,
            geometry.scale_factor(),
            self.scheduler.vsync(),
            vsync.kind().label(),
        );

        // The escape hatch, at the only moment that is right for it: the window
        // exists, its surface and a11y adapter exist, and nothing has been shown
        // yet — so a transparent titlebar or an extended frame is applied
        // *before* the first pixel instead of one frame late (§8).
        if let Some(ready) = self.native_ready_fn.as_mut() {
            ready(&NativeWindow::new(window.clone()));
        }

        // Native integration, still before the first pixel (INTEGRASI-NATIVE
        // §1–§2). All three are cosmetic-or-nothing: a menubar the OS refuses
        // or a material the OS has no support for must not stop an application
        // from opening its window, so each failure is reported and stepped
        // over rather than propagated.
        forward_native_events(self.proxy.clone());

        let menu = match self.menubar.as_ref().map(|bar| bar.install(&window)) {
            Some(Ok(m)) => Some(m),
            Some(Err(e)) => {
                eprintln!("silka: the menubar was not installed — {e}");
                None
            }
            None => None,
        };

        if let Some(icon) = &self.icon {
            if let Err(e) = crate::icon::apply(icon, &window) {
                eprintln!("silka: the icon was not applied — {e}");
            }
        }

        if self.material != Material::None {
            if let Err(e) = apply_material(&window, self.material, self.material_state) {
                eprintln!("silka: the material was not applied — {e}");
            }
        }
        self.place_traffic_lights(&window);

        if self.tray.is_none() {
            if let Some(cfg) = self.tray_config.take() {
                match cfg.install() {
                    Ok(t) => self.tray = Some(t),
                    Err(e) => eprintln!("silka: the tray was not installed — {e}"),
                }
            }
        }

        // Global hotkeys, at the first moment the OS will accept them: the
        // loop exists and this is its thread (§3). Registered once and kept —
        // suspend/resume rebuilds the window, not the desktop-wide shortcuts.
        if self.hotkeys.is_none() {
            if let Some(set) = self.hotkey_config.take() {
                match set.register() {
                    Ok(r) => self.hotkeys = Some(r),
                    Err(e) => eprintln!("silka: the global hotkeys were not registered — {e}"),
                }
            }
        }

        // Everything is ready — only now may the window become visible.
        window.set_visible(true);

        self.state = Some(ShellState {
            window,
            _menu: menu,
            gpu,
            surface,
            vsync,
            access,
        });

        // The first frame: the only frame not triggered by a change.
        self.ask(Dirty::LAYOUT | Dirty::PAINT);
        Ok(())
    }

    /// Route one input event into the application, then carry out what it asks
    /// for.
    ///
    /// This is where routing results meet winit: dirty wakes the renderer, an
    /// IME request becomes `set_ime_allowed`/`set_ime_cursor_area` (the CJK
    /// candidate window anchors to the caret, §3.8), and a cursor becomes
    /// `set_cursor`. The frame path has one IME request of its own — the
    /// session of a text field the diff removed — and it goes through the same
    /// [`apply_ime`].
    fn input(&mut self, event: InputEvent) {
        let Shell {
            input_fn,
            state,
            ime_active,
            title_band,
            ..
        } = self;
        let Some(input_fn) = input_fn.as_mut() else {
            return;
        };
        let result = input_fn(&event);

        if let Some(state) = state.as_ref() {
            apply_ime(&state.window, ime_active, result.ime);
            if let Some(cursor) = result.cursor {
                state.window.set_cursor(cursor_to_winit(cursor));
            }
            // The top band is the titlebar here, so a press nobody claimed in it
            // moves the window, exactly as an AppKit toolbar does.
            if title_band.is_some_and(|h| !result.handled && presses_band(&event, h)) {
                if result.click_count == 2 {
                    NativeWindow::new(state.window.clone()).titlebar_double_click();
                } else {
                    // A refused drag leaves the window where it is, which is all
                    // there is to do about it.
                    let _ = state.window.drag_window();
                }
            }
        }

        if !result.dirty.is_empty() {
            self.ask(result.dirty);
        }
    }

    /// Offer one raw window event to the native hook (INTEGRASI-NATIVE §8).
    ///
    /// An application without a hook pays nothing at all: no `NativeWindow` is
    /// built, not even the reference-count bump.
    fn hook_native(&mut self, event: &WindowEvent) -> NativeFlow {
        let Shell {
            native_event_fn,
            state,
            ..
        } = self;
        let (Some(hook), Some(state)) = (native_event_fn.as_mut(), state.as_ref()) else {
            return NativeFlow::Continue;
        };
        let native = NativeWindow::new(state.window.clone());
        hook(&NativeEvent::new(&native, event))
    }

    /// Re-apply the traffic-light inset.
    ///
    /// Called at creation **and after every resize**: AppKit re-lays out the
    /// titlebar container whenever the window changes size or enters
    /// fullscreen, which puts the buttons back where it wants them. Doing this
    /// only once at startup is the classic way to get a custom titlebar that
    /// looks right until the user drags a corner.
    fn place_traffic_lights(&self, window: &Window) {
        if let Some(inset) = self.traffic_light_inset {
            set_traffic_light_inset(window, inset);
        }
    }

    /// Route a menu activation into the application.
    fn menu(&mut self, activation: MenuActivation) {
        let Some(f) = self.menu_fn.as_mut() else {
            return;
        };
        let dirty = f(&activation);
        if !dirty.is_empty() {
            self.ask(dirty);
        }
    }

    /// Route a global hotkey into the application.
    fn hotkey_event(&mut self, activation: HotkeyActivation) {
        let Some(f) = self.hotkey_fn.as_mut() else {
            return;
        };
        let dirty = f(&activation);
        if !dirty.is_empty() {
            self.ask(dirty);
        }
    }

    /// Route a media key into the application.
    ///
    /// Like a hotkey, this arrives outside the window's event stream — from
    /// the keyboard's media row, a headset, or the OS's Now Playing surface —
    /// so it takes the same application-wide route rather than the per-window
    /// one.
    fn media_event(&mut self, key: crate::media::MediaKey) {
        let Some(f) = self.media_fn.as_mut() else {
            return;
        };
        let dirty = f(&key);
        if !dirty.is_empty() {
            self.ask(dirty);
        }
    }

    /// Route a tray gesture into the application.
    fn tray_event(&mut self, activation: TrayActivation) {
        let Some(f) = self.tray_fn.as_mut() else {
            return;
        };
        let dirty = f(&activation);
        if !dirty.is_empty() {
            self.ask(dirty);
        }
    }

    /// Mark dirty and — only when genuinely needed — wake the vsync source.
    fn ask(&mut self, dirty: Dirty) {
        if self.scheduler.request(dirty) == Wake::Schedule {
            if let Some(state) = self.state.as_ref() {
                state.vsync.schedule();
            }
        }
    }

    fn draw(&mut self) -> Result<(), PlatformError> {
        // The theme the frame is drawn with is the *effective* one — preset and
        // appearance with the OS accent and transparency preference already
        // folded in (§6). Computed here, once, so no caller can accidentally
        // paint with the raw configured theme.
        let effective = self.effective_theme();
        let settings = self.settings;
        let Shell {
            state,
            scheduler,
            scene_fn,
            glyphs,
            images,
            started,
            logger,
            ime_active,
            ..
        } = self;
        let Some(state) = state.as_mut() else {
            return Ok(());
        };

        // The interval the OS reports can change at any moment (ProMotion
        // stepping up and down, the window moving monitor) — reread each frame.
        scheduler.set_vsync(state.vsync.vsync());

        let mut start = scheduler.begin_frame(Instant::now());
        let animate = Cell::new(false);
        let ime = Cell::new(None);
        // One reference-count bump per frame buys the frame closure the escape
        // hatch (§8) — and, because it is an owned handle, the guarantee that
        // the window outlives every pointer read from it.
        let native = NativeWindow::new(state.window.clone());
        let ctx = FrameContext {
            theme: &effective,
            size: state.surface.logical_size(),
            scale_factor: state.surface.scale_factor(),
            frame: start.index(),
            elapsed: started.elapsed(),
            vsync: scheduler.vsync(),
            animate: &animate,
            ime: Some(&ime),
            native: Some(&native),
            settings,
        };
        let scene = (scene_fn)(&ctx);

        // A frame can prune the focus of a node its own diff removed; when that
        // node owned the IME session, this is the only chance to turn it off.
        apply_ime(&state.window, ime_active, ime.get());

        // The boundary between our work and the swapchain queue. Without this
        // marker, time spent waiting for vsync would be recorded as a "slow
        // frame" when it is in fact a sign of a healthy system.
        start.mark_built(Instant::now());

        // Wayland wants to know before the buffer is attached; a no-op
        // elsewhere.
        state.window.pre_present_notify();
        // Both atlases are borrowed ONLY while drawing — the scene closure is
        // already done with them, so there are never two borrowers at once.
        let result = match (glyphs.as_ref(), images.as_ref()) {
            (Some(g), Some(i)) => {
                let mut text = g.borrow_mut();
                let mut draw = i.borrow_mut();
                state
                    .surface
                    .render_with_sources(&state.gpu, &scene, &mut *text, &mut *draw)
            }
            (Some(g), None) => {
                let mut text = g.borrow_mut();
                state
                    .surface
                    .render_with_glyphs(&state.gpu, &scene, &mut *text)
            }
            (None, Some(i)) => {
                let mut draw = i.borrow_mut();
                state.surface.render_with_sources(
                    &state.gpu,
                    &scene,
                    &mut silka_paint::NoGlyphs,
                    &mut *draw,
                )
            }
            (None, None) => state.surface.render(&state.gpu, &scene),
        };

        // The frame is closed first whatever the outcome: the statistics of a
        // failed frame are exactly the interesting ones when hunting jank.
        let timing = scheduler.end_frame(
            start,
            Instant::now(),
            matches!(result, Ok(FrameOutcome::Presented)),
        );

        // Measurement always runs. Printing is on by default in debug builds,
        // and available in release through `SILKA_FRAME_LOG` — because the only
        // frame times worth optimising are the ones a release build produces,
        // and a figure nobody can read is a figure nobody acts on.
        //
        //   SILKA_FRAME_LOG=1  turn printing on  (any of 1/true/on/yes)
        //   SILKA_FRAME_LOG=0  turn printing off (any of 0/false/off/no)
        //
        // The variable is read once and cached: this sits in the frame path,
        // and an environment lookup per frame would be measuring the measurer.
        if frame_log_enabled() {
            if let Some(line) = logger.line(scheduler.stats(), scheduler.vsync(), &timing) {
                eprintln!("{line}");
            }
        }

        // A frame nobody saw is still owed, and is tried again at the next
        // vsync. macOS promises `WindowEvent::Occluded(false)` once a covered
        // window is visible, so there an occluded one sleeps until then. No
        // other platform makes that promise, and sleeping would freeze it.
        let parked = cfg!(target_os = "macos") && matches!(result, Ok(FrameOutcome::Occluded));
        if !timing.presented {
            if parked {
                scheduler.set_visible(false);
            }
            if scheduler.retry(&timing) == Wake::Schedule {
                state.vsync.schedule();
            }
        }

        result?;

        // The a11y tree is rebuilt after the frame, from that same frame's
        // geometry — and **only** if assistive technology is listening.
        self.send_a11y(false);

        if animate.get() {
            self.ask(Dirty::ANIMATION);
        }

        // No work left → stop the clock. This is what makes idle truly idle,
        // rather than merely "drawing an empty frame".
        if self.scheduler.is_idle() || parked {
            if let Some(state) = self.state.as_ref() {
                state.vsync.idle();
            }
        }
        Ok(())
    }

    /// Change window visibility (occlusion/minimize) without wasted drawing.
    fn set_shown(&mut self, visible: bool) {
        if self.scheduler.set_visible(visible) == Wake::Schedule {
            if let Some(state) = self.state.as_ref() {
                state.vsync.schedule();
            }
        } else if !visible {
            if let Some(state) = self.state.as_ref() {
                state.vsync.idle();
            }
        }
    }
}

impl ApplicationHandler<ShellEvent> for Shell {
    /// The return path from assistive technology.
    ///
    /// `accesskit_winit` calls its handler on any thread; the winit event loop
    /// is the official channel back to the UI thread.
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: ShellEvent) {
        // Menus, the tray and global hotkeys are application-wide, not
        // window-owned: they are answered before the window-id check that
        // accessibility needs.
        let event = match event {
            ShellEvent::Access(e) => e,
            ShellEvent::Menu(a) => return self.menu(a),
            ShellEvent::Tray(a) => return self.tray_event(a),
            ShellEvent::Hotkey(a) => return self.hotkey_event(a),
            // A media key from wherever the OS's remote-command machinery
            // lives (§3). Application-wide, like the other three above.
            ShellEvent::Media(k) => return self.media_event(k),
            // A background task delivered something (§9.6). The payload is
            // already in the channel; one frame is all that is needed, and
            // `AppRuntime::frame` applies it before it drains the dirty scopes.
            ShellEvent::Wake => return self.ask(Dirty::LAYOUT | Dirty::PAINT),
        };
        let matches = self
            .state
            .as_ref()
            .is_some_and(|s| s.window.id() == event.window_id());
        if !matches {
            return;
        }
        let result = match self.state.as_mut() {
            Some(state) => state.access.handle(&event),
            None => return,
        };
        match result {
            // A screen reader was just switched on: it has no history at all,
            // so what we send must be the complete tree.
            AccessOutcome::NeedsFullTree => self.send_a11y(true),
            AccessOutcome::Action(request) => {
                if let Some(f) = self.access_action_fn.as_mut() {
                    f(request);
                    // An action from assistive technology is input just like a
                    // mouse click: whatever it changes must be drawn.
                    self.ask(Dirty::PAINT);
                }
            }
            AccessOutcome::Idle => {}
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
        // Idle must really be idle: no polling, no timers.
        event_loop.set_control_flow(ControlFlow::Wait);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        if let Err(e) = self.create_window(event_loop) {
            self.failed(event_loop, e);
        }
    }

    /// The event loop is ending: Cmd+Q, a quit from the menu, or the OS
    /// logging the user out (INTEGRASI-NATIVE §6).
    ///
    /// This is the last line of defence for session state — and the only one
    /// on the paths that never produce a `CloseRequested`. Saving is idempotent
    /// ([`Shell::close`]), so arriving here after a normal window close costs
    /// nothing.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        let _ = self.close(QuitReason::Exiting);
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // The surface is invalid while suspended (an Android rule; harmless on
        // desktop). It is rebuilt on the next `resumed`.
        self.state = None;
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let matches = self
            .state
            .as_ref()
            .is_some_and(|s| s.window.id() == window_id);
        if !matches {
            return;
        }

        // The escape hatch gets first refusal (INTEGRASI-NATIVE §8): the
        // application sees the raw event before the framework acts on it, and
        // may keep it.
        let flow = self.hook_native(&event);

        // The a11y adapter sees the event next — even when the hook consumed
        // it. It only *observes* window focus and geometry; dropping it there
        // would leave a screen reader with a tree that quietly drifts out of
        // step with the window, a bug nobody would trace back to their own hook
        // (§3.8).
        if let Some(state) = self.state.as_mut() {
            let window = state.window.clone();
            state.access.process_event(&window, &event);
        }

        if flow.is_consumed() {
            return;
        }

        match event {
            // The one moment state can still be saved (§6). A handler may
            // refuse — an unsaved document — and then the window simply stays.
            WindowEvent::CloseRequested => {
                if self.close(QuitReason::CloseRequested) {
                    event_loop.exit();
                }
            }

            // Where the window is now, remembered while it is still true: at
            // quit time the window may be minimized and reporting nonsense.
            WindowEvent::Moved(_) => self.record_geometry(),

            WindowEvent::Resized(PhysicalSize { width, height }) => {
                if let Some(state) = self.state.as_mut() {
                    state.surface.resize(&state.gpu, width, height);
                }
                // A minimized window arrives as a 0×0 size. Without this, an
                // animation that keeps asking for the next frame would spin
                // forever drawing into an undrawable surface.
                let drawable = self
                    .state
                    .as_ref()
                    .is_some_and(|s| s.surface.geometry().is_renderable());
                self.set_shown(drawable);
                if drawable {
                    self.record_geometry();
                    // AppKit moved the traffic lights back during its own
                    // titlebar relayout; put them where the application asked.
                    if let Some(window) = self.state.as_ref().map(|s| s.window.clone()) {
                        self.place_traffic_lights(&window);
                    }
                    self.ask(Dirty::SURFACE | Dirty::LAYOUT);
                }
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // winit follows up with a `Resized` carrying the new physical
                // size; here it is enough to update the logical-point divisor.
                if let Some(state) = self.state.as_mut() {
                    state.surface.set_scale_factor(scale_factor);
                }
                self.input.set_scale_factor(scale_factor);
                // A new monitor may refresh at a different rate — the old
                // estimate is void.
                self.scheduler.reset_vsync_estimate();
                self.ask(Dirty::SURFACE | Dirty::LAYOUT);
            }

            WindowEvent::ThemeChanged(theme) => {
                if let Some(new) = crate::appearance::apply_system_appearance(
                    self.theme,
                    self.appearance_source,
                    appearance_from_winit(theme),
                ) {
                    self.theme = new;
                    self.ask(Dirty::THEME);
                }
                // The accent is a light/dark pair, so it moves *with* the
                // appearance even when the user changed nothing else (§6).
                self.refresh_settings();
            }

            // The window is fully covered: do not burn GPU on pixels nobody
            // will ever see.
            WindowEvent::Occluded(occluded) => self.set_shown(!occluded),

            // -- input (INTEGRASI-NATIVE §3) ---------------------------------
            WindowEvent::ModifiersChanged(modifiers) => self.input.modifiers_changed(modifiers),

            WindowEvent::CursorMoved { position, .. } => {
                let e = self.input.cursor_moved(position);
                self.input(e);
            }

            // `CursorEntered` carries no coordinates; the useful `Enter` is
            // synthesised from the first `CursorMoved`.
            WindowEvent::CursorEntered { .. } => {}

            WindowEvent::CursorLeft { .. } => {
                if let Some(e) = self.input.cursor_left() {
                    self.input(e);
                }
            }

            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(e) = self.input.mouse_input(state, button) {
                    self.input(e);
                }
            }

            WindowEvent::MouseWheel { delta, phase, .. } => {
                if let Some(e) = self.input.mouse_wheel(delta, phase) {
                    self.input(e);
                }
            }

            WindowEvent::PinchGesture { delta, .. } => {
                if let Some(e) = self.input.pinch(delta) {
                    self.input(e);
                }
            }

            WindowEvent::KeyboardInput { event, .. } => {
                let e = self.input.keyboard_input(&event);
                self.input(e);
            }

            WindowEvent::Ime(ime) => {
                let e = self.input.ime(ime);
                self.input(e);
            }

            // The window lost focus: an in-flight interaction is **cancelled**,
            // not completed — a button that is pressed and then abandoned must
            // not produce a click.
            WindowEvent::Focused(false) => {
                if let Some(e) = self.input.cancel() {
                    self.input(e);
                }
            }

            // Coming back from a trip to System Settings is exactly when the
            // accent or the reduce-motion switch has just changed. Re-reading
            // here is what makes those settings live without a single timer
            // (§6, §3.5).
            WindowEvent::Focused(true) => self.refresh_settings(),

            WindowEvent::RedrawRequested => {
                if let Err(e) = self.draw() {
                    self.failed(event_loop, e);
                }
            }

            _ => {}
        }
    }
}

/// The default background color for a theme — the very path the shell uses
/// when an application supplies no [`WindowConfig::on_frame`].
///
/// Exposed so tests and headless tooling can verify that the clear color really
/// does come from a token rather than from a literal.
///
/// ```
/// use silka_platform::default_clear_color;
/// use silka_theme::{Appearance, Theme};
///
/// // It really is a token, not a literal — which is why light and dark
/// // differ and why a preset swap changes it.
/// let light = Theme::cupertino(Appearance::Light);
/// let dark = Theme::cupertino(Appearance::Dark);
/// assert_eq!(default_clear_color(&light), light.color.background);
/// assert_ne!(default_clear_color(&light), default_clear_color(&dark));
/// ```
pub fn default_clear_color(theme: &Theme) -> Color {
    theme.color.background
}

/// How often frame timings are printed, honouring `SILKA_FRAME_LOG`.
///
/// The variable doubles as a switch and a dial: `1`/`true`/`on`/`yes` keep the
/// application's own interval, a number turns into that interval, and `all`
/// prints every frame — which is what a report like "one keystroke takes
/// seconds" needs, since sampling every hundredth frame cannot show a gap.
///
/// Resolved once; this feeds a value read on the frame path.
fn frame_log_every(default: u64) -> u64 {
    use std::sync::OnceLock;
    static EVERY: OnceLock<Option<u64>> = OnceLock::new();
    let from_env = *EVERY.get_or_init(|| {
        let v = std::env::var("SILKA_FRAME_LOG").ok()?;
        let v = v.trim().to_ascii_lowercase();
        match v.as_str() {
            "all" | "every" => Some(1),
            _ => v.parse::<u64>().ok().filter(|n| *n > 0),
        }
    });
    from_env.unwrap_or(default)
}

/// Whether frame timings are printed to stderr this run.
///
/// Debug builds print by default, release builds stay silent by default, and
/// `SILKA_FRAME_LOG` overrides either way. The value is resolved once — this is
/// consulted from the frame path, where an environment lookup per frame would
/// cost more than the line it decides to print.
fn frame_log_enabled() -> bool {
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| match std::env::var("SILKA_FRAME_LOG") {
        // Anything that is not an explicit "off" turns printing on. The
        // variable is also the interval dial (see `frame_log_every`), so a
        // value like `all` or `5` has to switch printing on as well —
        // listing only the words for "yes" here once made `all` mean "off",
        // which is the opposite of what anyone typing it wants.
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no" | ""
        ),
        Err(_) => cfg!(debug_assertions),
    })
}

#[cfg(test)]
mod tests {
    /// `SILKA_FRAME_LOG` decides printing; the build profile is only the
    /// default. The parser is what this pins down — the cache in
    /// `frame_log_enabled` reads the variable once per process, so the parsing
    /// rule is the part a test can hold still.
    #[test]
    fn frame_log_variable_beats_the_build_profile() {
        fn parse(v: &str) -> bool {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no" | ""
            )
        }
        for on in ["1", "true", "TRUE", "on", "Yes", "  1  ", "all", "5"] {
            assert!(parse(on), "{on:?} should turn printing on");
        }
        for off in ["0", "false", "off", "no", "", "  OFF  "] {
            assert!(!parse(off), "{off:?} should leave printing off");
        }
    }

    use super::*;
    use silka_core::access::AccessRole;

    /// A fake atlas source — enough to prove the path is wired up, without
    /// dragging the text stack into the shell tests.
    #[derive(Default)]
    struct FakeAtlas {
        requested: std::cell::Cell<u32>,
    }

    impl GlyphSource for FakeAtlas {
        fn atlas_size(&self, _format: silka_paint::GlyphFormat) -> u32 {
            self.requested.set(self.requested.get() + 1);
            0
        }

        fn atlas_pixels(&self, _format: silka_paint::GlyphFormat) -> &[u8] {
            &[]
        }

        fn take_dirty(
            &mut self,
            _format: silka_paint::GlyphFormat,
        ) -> Option<silka_paint::AtlasRegion> {
            None
        }

        fn placement(
            &self,
            _image: silka_paint::GlyphImageId,
        ) -> Option<silka_paint::GlyphPlacement> {
            None
        }
    }

    /// Only a primary press in the top band moves the window.
    #[test]
    fn only_a_primary_press_in_the_band_is_a_titlebar_press() {
        use silka_core::input::{PointerButton, PointerEvent, PointerPhase};
        let event = |phase, button, y| {
            InputEvent::Pointer(
                PointerEvent::new(phase, silka_paint::Point::new(400.0, y), Duration::ZERO)
                    .button(button),
            )
        };
        let (down, primary) = (PointerPhase::Down, PointerButton::Primary);
        assert!(presses_band(&event(down, primary, 10.0), 44.0));
        assert!(!presses_band(&event(down, primary, 44.0), 44.0));
        assert!(!presses_band(&event(PointerPhase::Up, primary, 10.0), 44.0));
        assert!(!presses_band(
            &event(down, PointerButton::Secondary, 10.0),
            44.0
        ));
    }

    #[test]
    fn density_survives_the_other_theme_settings() {
        let c = window("Notes")
            .density(Density::Compact)
            .preset(Preset::Tailwind)
            .appearance(Appearance::Dark);
        assert_eq!(c.theme.density, Density::Compact);
    }

    #[test]
    fn without_glyphs_a_window_can_still_be_built() {
        // An application without text pays nothing: no atlas source, and the
        // plain `render` path is used.
        assert!(window("Without text").glyphs.is_none());
        // Nor does one without images.
        assert!(window("Without images").images.is_none());
    }

    #[test]
    fn the_image_source_is_attached_through_method_chaining() {
        // The image atlas travels the same way the glyph atlas does: shared, not
        // copied, so the bitmap a scene closure inserts is the one the backend
        // uploads on the very same frame.
        let atlas = Rc::new(RefCell::new(silka_paint::ImageAtlas::new()));
        let config = window("With images").images(atlas.clone());
        let installed = config.images.expect("the image source is stored");
        assert!(Rc::ptr_eq(
            &(atlas as Rc<RefCell<dyn ImageSource>>),
            &installed
        ));
    }

    #[test]
    fn the_atlas_source_is_attached_through_method_chaining() {
        let atlas = Rc::new(RefCell::new(FakeAtlas::default()));
        let config = window("With text").glyphs(atlas.clone());
        let installed = config.glyphs.expect("the atlas source is stored");
        // The same object, not a copy: the atlas the scene closure fills is
        // exactly the one the backend reads.
        assert!(Rc::ptr_eq(
            &(atlas as Rc<RefCell<dyn GlyphSource>>),
            &installed
        ));
    }

    #[test]
    fn the_default_a11y_tree_names_the_window_title() {
        let mut build = window_only_tree("Report".into());
        let a11y = build();
        assert_eq!(a11y.len(), 1, "only the window node");
        let root = a11y.get(a11y.root()).expect("the root always exists");
        assert_eq!(root.node.role, AccessRole::Window);
        assert_eq!(
            root.node.label.as_deref(),
            Some("Report"),
            "a screen reader must be able to say the application's name"
        );
        assert_eq!(a11y.focus(), a11y.root());
    }

    #[test]
    fn on_access_replaces_the_default_tree() {
        let c = window("Test").on_access(|| RenderTree::new().access_tree(None));
        assert!(c.access_fn.is_some());
        assert!(window("Test").access_fn.is_none());
    }

    #[test]
    fn the_window_defaults_make_sense() {
        let c = window("Test");
        assert_eq!(c.title, "Test");
        assert_eq!(c.size, Size::new(1024.0, 720.0));
        assert!(c.resizable);
        assert_eq!(c.appearance_source, AppearanceSource::System);
        assert_eq!(c.theme.preset, Preset::Cupertino);
        assert!(c.scene_fn.is_none());
    }

    #[test]
    fn chaining_changes_only_what_is_named() {
        let c = window("Test").size(800.0, 600.0).min_size(320.0, 240.0);
        assert_eq!(c.size, Size::new(800.0, 600.0));
        assert_eq!(c.min_size, Some(Size::new(320.0, 240.0)));
        assert!(c.resizable);
    }

    #[test]
    fn setting_the_theme_locks_the_appearance() {
        let c = window("Test").theme(Theme::tailwind(Appearance::Dark));
        assert_eq!(c.appearance_source, AppearanceSource::Locked);
        assert_eq!(c.theme.appearance, Appearance::Dark);
    }

    #[test]
    fn follow_system_unlocks_it_again() {
        let c = window("Test")
            .appearance(Appearance::Dark)
            .follow_system_appearance();
        assert_eq!(c.appearance_source, AppearanceSource::System);
    }

    #[test]
    fn switching_presets_does_not_lock_the_appearance() {
        let c = window("Test").preset(Preset::Tailwind);
        assert_eq!(c.theme.preset, Preset::Tailwind);
        assert_eq!(c.appearance_source, AppearanceSource::System);
    }

    #[test]
    fn the_default_clear_color_is_the_background_token() {
        for theme in [
            Theme::cupertino(Appearance::Light),
            Theme::cupertino(Appearance::Dark),
            Theme::tailwind(Appearance::Light),
            Theme::tailwind(Appearance::Dark),
        ] {
            assert_eq!(default_clear_color(&theme), theme.color.background);
        }
    }

    #[test]
    fn the_default_scene_uses_the_background_token() {
        let theme = Theme::cupertino(Appearance::Dark);
        let animate = Cell::new(false);
        let ctx = FrameContext {
            theme: &theme,
            size: Size::new(1024.0, 720.0),
            scale_factor: 2.0,
            frame: 0,
            elapsed: Duration::ZERO,
            vsync: Vsync::UNKNOWN,
            animate: &animate,
            // Headless too: a frame-born IME request has nowhere to go.
            ime: None,
            // Headless: there is no window, and a test must not be able to
            // pretend there is one.
            native: None,
            settings: SystemSettings::DEFAULT,
        };
        let scene = background_from_token(&ctx);
        assert_eq!(scene.clear_color(), theme.color.background);
        assert!(scene.is_empty());
    }

    #[test]
    fn on_frame_replaces_the_default_scene() {
        let mut c = window("Test").on_frame(|ctx| Scene::new(ctx.theme().color.accent));
        let f = c.scene_fn.as_mut().expect("scene_fn is attached");
        let theme = Theme::tailwind(Appearance::Light);
        let animate = Cell::new(false);
        let ctx = FrameContext {
            theme: &theme,
            size: Size::new(10.0, 10.0),
            scale_factor: 1.0,
            frame: 7,
            elapsed: Duration::from_millis(120),
            vsync: Vsync::UNKNOWN,
            animate: &animate,
            // Headless too: a frame-born IME request has nowhere to go.
            ime: None,
            // Headless: there is no window, and a test must not be able to
            // pretend there is one.
            native: None,
            settings: SystemSettings::DEFAULT,
        };
        assert_eq!(f(&ctx).clear_color(), theme.color.accent);
        assert_eq!(ctx.frame(), 7);
        assert_eq!(ctx.elapsed(), Duration::from_millis(120));
        assert_eq!(ctx.size(), Size::new(10.0, 10.0));
        assert_eq!(ctx.scale_factor(), 1.0);
    }

    #[test]
    fn without_on_input_events_go_nowhere() {
        // A window with no input handler is still valid — it simply never gets
        // woken by input.
        assert!(window("Test").input_fn.is_none());
    }

    #[test]
    fn on_input_receives_events_and_its_result_is_used() {
        use silka_core::input::{Event, PointerEvent, PointerPhase};
        use silka_paint::Point;

        let mut c = window("Test").on_input(|event| {
            let mut result = InputResponse::default();
            if matches!(event, Event::Pointer(_)) {
                result.dirty |= Dirty::PAINT;
                result.handled = true;
            }
            result
        });
        let f = c.input_fn.as_mut().expect("input_fn is attached");
        let result = f(&Event::Pointer(PointerEvent::new(
            PointerPhase::Move,
            Point::new(4.0, 8.0),
            Duration::ZERO,
        )));
        assert!(result.handled);
        assert!(result.dirty.contains(Dirty::PAINT));
    }

    /// A skeleton [`FrameContext`] for tests — the only part of a frame that
    /// cannot be built without a window.
    fn frame_ctx<'a>(theme: &'a Theme, animate: &'a Cell<bool>) -> FrameContext<'a> {
        FrameContext {
            theme,
            size: Size::new(320.0, 240.0),
            scale_factor: 2.0,
            frame: 0,
            elapsed: Duration::ZERO,
            vsync: Vsync::UNKNOWN,
            animate,
            ime: None,
            native: None,
            settings: SystemSettings::DEFAULT,
        }
    }

    /// [`frame_ctx`] with the OS settings of the day (INTEGRASI-NATIVE §6).
    fn frame_ctx_with<'a>(
        theme: &'a Theme,
        animate: &'a Cell<bool>,
        settings: SystemSettings,
    ) -> FrameContext<'a> {
        FrameContext {
            settings,
            ..frame_ctx(theme, animate)
        }
    }

    #[test]
    fn run_app_builds_the_scene_from_the_lifecycle_not_by_hand() {
        use silka_core::app::component;
        use silka_core::signals::{use_signal, Signal};
        use silka_core::view::{column, fixed};
        use silka_paint::Command;
        use std::rc::Rc;

        let handle: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
        let save = handle.clone();

        let mut c = connect_app(window("Test"), move |_cx| {
            let count = use_signal(|| 0i32);
            save.set(Some(count));
            column([component("number", move |_| {
                fixed(40.0, 20.0 + count.get() as f32 * 10.0)
                    .background(silka_paint::Color::WHITE)
                    .into()
            })])
            .into()
        });

        let theme = Theme::cupertino(Appearance::Dark);
        let animate = Cell::new(false);
        let ctx = frame_ctx(&theme, &animate);
        let f = c.scene_fn.as_mut().expect("run_app attaches scene_fn");

        // First frame: the scene comes from the render tree's paint pass.
        let scene = f(&ctx);
        assert_eq!(scene.clear_color(), theme.color.background);
        let height: Vec<f32> = scene
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::Quad(q) => Some(q.rect.size.height),
                _ => None,
            })
            .collect();
        assert_eq!(height, vec![20.0]);
        assert!(
            !animate.get(),
            "with no signal change, the window goes back to idle"
        );

        // A signal change → the next frame carries a different scene.
        handle.get().unwrap().set(2);
        let scene = f(&ctx);
        let height: Vec<f32> = scene
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::Quad(q) => Some(q.rect.size.height),
                _ => None,
            })
            .collect();
        assert_eq!(height, vec![40.0]);
        assert!(!animate.get());
    }

    #[test]
    fn run_app_wires_input_and_a11y_to_the_same_tree() {
        use silka_core::app::component;
        use silka_core::input::{Event, PointerButton, PointerEvent, PointerPhase};
        use silka_core::view::{fixed, interactive};
        use silka_paint::Point;

        let mut c = connect_app(window("Test"), |_cx| {
            component("button", |_| {
                interactive(fixed(120.0, 44.0)).label("Save").into()
            })
        });

        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let ctx = frame_ctx(&theme, &animate);
        let _ = c.scene_fn.as_mut().expect("scene_fn is attached")(&ctx);

        // a11y reads the tree that was just laid out, not an empty one.
        let tree = c.access_fn.as_mut().expect("access_fn is attached")();
        assert!(tree.find_label("Save").is_some(), "{}", tree.dump());

        // Input flows into the same tree and schedules a frame.
        let press = PointerEvent::new(PointerPhase::Down, Point::new(20.0, 20.0), Duration::ZERO)
            .button(PointerButton::Primary);
        let result = c.input_fn.as_mut().expect("input_fn is attached")(&Event::Pointer(press));
        assert!(result.handled);
        assert!(!result.dirty.is_empty());
    }

    /// Runs one frame of a connected window under the window theme `theme`.
    fn run_frame(c: &mut WindowConfig, theme: Theme) -> Scene {
        let animate = Cell::new(false);
        let ctx = frame_ctx(&theme, &animate);
        c.scene_fn.as_mut().expect("scene_fn is installed")(&ctx)
    }

    /// A one-box application, and the control it was built with.
    fn themed_window(config: WindowConfig) -> (WindowConfig, crate::ThemeControl) {
        let app = headless_app(config.configured_theme(), |_cx| {
            silka_core::view::fixed(40.0, 20.0).into()
        });
        let control = crate::ThemeControl::in_app(&app);
        (connect_runtime(config, app, |_, _| Dirty::NONE), control)
    }

    #[test]
    fn a_theme_chosen_by_the_application_survives_the_next_frames() {
        let light = Theme::cupertino(Appearance::Light);
        let (mut c, control) = themed_window(window("Test"));
        assert_eq!(
            run_frame(&mut c, light).clear_color(),
            light.color.background
        );

        control.toggle_appearance();
        control.set_preset(Preset::Tailwind);
        let expected = Theme::tailwind(Appearance::Dark);
        for _ in 0..3 {
            let scene = run_frame(&mut c, light);
            assert_eq!(scene.clear_color(), expected.color.background);
            assert_eq!(control.theme(), expected);
        }
    }

    #[test]
    fn letting_go_of_the_appearance_follows_the_window_again() {
        let light = Theme::cupertino(Appearance::Light);
        let dark = Theme::cupertino(Appearance::Dark);
        let (mut c, control) = themed_window(window("Test"));

        control.set_appearance(Some(Appearance::Light));
        run_frame(&mut c, dark);
        assert_eq!(control.theme(), light);

        control.set_appearance(None);
        run_frame(&mut c, dark);
        assert_eq!(control.theme(), dark);
    }

    #[test]
    fn switching_the_appearance_keeps_a_custom_accent() {
        let accent = Color::hex(0x7C3AED);
        let light = effective_theme(
            Theme::cupertino(Appearance::Light),
            SystemSettings::DEFAULT,
            AccentSource::Custom(accent),
        );
        let (mut c, control) = themed_window(window("Test").accent(accent));

        control.set_appearance(Some(Appearance::Dark));
        run_frame(&mut c, light);
        assert_eq!(control.theme().appearance, Appearance::Dark);
        assert_eq!(control.theme().color.accent, accent);
    }

    #[test]
    fn a_runtime_brings_its_own_theme_to_the_window() {
        let theme = Theme::tailwind(Appearance::Dark).with_density(Density::Compact);
        let app = headless_app(theme, |_cx| silka_core::view::fixed(1.0, 1.0).into());
        let c = connect_runtime(window("Test"), app, |_, _| Dirty::NONE);
        assert_eq!(c.configured_theme(), theme);
        let accent = Color::hex(0x7C3AED);
        let branded = window("Test").accent(accent).configured_theme();
        assert_eq!(branded.color.accent, accent);
        assert_eq!(
            c.appearance_source,
            AppearanceSource::System,
            "whether the OS is followed stays the window's decision"
        );
    }

    #[test]
    fn an_unchanged_theme_rebuilds_nothing() {
        let builds = Rc::new(Cell::new(0));
        let count = builds.clone();
        // Resolves a token, so it is rebuilt whenever the theme signal fires.
        let app = headless_app(Theme::default(), move |_cx| {
            count.set(count.get() + 1);
            silka_core::view::div()
                .bg(silka_theme::ColorToken::Surface)
                .into()
        });
        let mut c = connect_runtime(window("Test"), app, |_, _| Dirty::NONE);
        let light = Theme::cupertino(Appearance::Light);
        run_frame(&mut c, light);
        let built = builds.get();
        run_frame(&mut c, light);
        run_frame(&mut c, light);
        assert_eq!(builds.get(), built, "an idle window must stay idle");

        run_frame(&mut c, Theme::cupertino(Appearance::Dark));
        assert_eq!(builds.get(), built + 1);
    }

    #[test]
    fn before_frame_runs_ahead_of_the_rebuild() {
        let (before, after) = (Color::hex(0x336699), Color::hex(0x993366));
        let app = headless_app(Theme::default(), |cx| {
            silka_core::view::fixed(20.0, 20.0)
                .background(cx.expect_env::<Signal<Color>>().get())
                .into()
        })
        .with_env(|rt| rt.signal(before));
        let config = window("Test").before_frame(move |ctx, app| {
            assert_eq!(ctx.size().width, 320.0);
            app.env::<Signal<Color>>()
                .expect("provided above")
                .set(after);
        });
        let mut c = connect_runtime(config, app, |_, _| Dirty::NONE);
        let drawn: Vec<Color> = run_frame(&mut c, Theme::default())
            .commands()
            .iter()
            .filter_map(|c| match c {
                silka_paint::Command::Quad(q) => Some(q.background),
                _ => None,
            })
            .collect();
        assert_eq!(
            drawn,
            [after],
            "the first frame already draws the new value"
        );
    }

    #[test]
    fn a_theme_file_is_applied_again_after_it_is_saved() {
        let folder = std::env::temp_dir().join(format!("silka-theme-file-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("theme.silka");
        // The time stamp is set by hand: two writes this close together can
        // share one on a file system with coarse stamps.
        let save = |text: &str, seconds: u64| {
            std::fs::write(&path, text).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))
                .unwrap();
        };

        save("color.accent = #7C3AED", 1_000);
        let (mut c, control) = themed_window(window("Test").theme_file(&path));
        run_frame(&mut c, Theme::default());
        assert_eq!(control.theme().color.accent, Color::hex(0x7C3AED));

        save("color.accent = #10B981", 2_000);
        run_frame(&mut c, Theme::default());
        assert_eq!(control.theme().color.accent, Color::hex(0x10B981));

        save("color.accent = not a colour", 3_000);
        run_frame(&mut c, Theme::default());
        assert_eq!(
            control.theme().color.accent,
            Color::hex(0x10B981),
            "a file that does not parse keeps the last good theme"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn run_app_provides_the_theme_as_a_signal() {
        use silka_core::signals::Signal;
        use silka_core::view::fixed;
        use std::cell::RefCell;
        use std::rc::Rc;

        let readable: Rc<RefCell<Vec<Appearance>>> = Rc::default();
        let note_down = readable.clone();

        let mut c = connect_app(window("Test").appearance(Appearance::Light), move |cx| {
            let theme: Signal<Theme> = cx.expect_env();
            note_down.borrow_mut().push(theme.get().appearance);
            fixed(10.0, 10.0).into()
        });

        let animate = Cell::new(false);
        let light = Theme::cupertino(Appearance::Light);
        let f = c.scene_fn.as_mut().expect("scene_fn is attached");
        let _ = f(&frame_ctx(&light, &animate));
        assert_eq!(*readable.borrow(), vec![Appearance::Light]);

        // OS dark mode changes → the theme signal is written → the components
        // that read it are rebuilt, all within the same frame.
        let dark = Theme::cupertino(Appearance::Dark);
        let scene = f(&frame_ctx(&dark, &animate));
        assert_eq!(
            *readable.borrow(),
            vec![Appearance::Light, Appearance::Dark]
        );
        assert_eq!(scene.clear_color(), dark.color.background);
        assert!(
            !animate.get(),
            "a theme that is already applied leaves no work behind"
        );
    }

    #[test]
    fn without_a_native_hook_an_application_pays_nothing() {
        // The escape hatch is opt-in: an application that never asks for it
        // does not even get a `NativeWindow` built (INTEGRASI-NATIVE §8).
        let c = window("Test");
        assert!(c.native_ready_fn.is_none());
        assert!(c.native_event_fn.is_none());
    }

    #[test]
    fn the_native_hook_is_attached_through_method_chaining() {
        let c = window("Test")
            .on_native_ready(|_| {})
            .on_native_event(|_| NativeFlow::Continue);
        assert!(c.native_ready_fn.is_some());
        assert!(c.native_event_fn.is_some());
    }

    #[test]
    fn a_headless_frame_has_no_native_window() {
        // A test must never be able to reach a window that does not exist —
        // hence `Option`, not a stub (§9.5).
        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let ctx = frame_ctx(&theme, &animate);
        assert!(ctx.native().is_none());
    }

    #[test]
    fn the_lifecycle_defaults_make_sense() {
        let c = window("Test");
        // The OS accent is followed by default — an app that wants its own
        // brand has to say so, which is the way round that makes the *silent*
        // choice the native-looking one (§6).
        assert_eq!(c.accent, AccentSource::System);
        // Nothing is pinned, nothing is persisted, but a store that is added
        // later restores geometry without further ceremony.
        assert!(c.settings.is_none());
        assert!(c.store.is_none());
        assert!(c.quit_fn.is_none());
        assert!(c.restore_geometry);
    }

    #[test]
    fn the_accent_source_is_set_through_method_chaining() {
        assert_eq!(window("Test").preset_accent().accent, AccentSource::Preset);
        assert_eq!(
            window("Test").accent(Color::hex(0x7C3AED)).accent,
            AccentSource::Custom(Color::hex(0x7C3AED))
        );
        assert_eq!(
            window("Test").preset_accent().follow_system_accent().accent,
            AccentSource::System
        );
    }

    #[test]
    fn pinned_settings_replace_reading_the_os() {
        let pinned = SystemSettings {
            motion: silka_core::animation::Motion::Reduced,
            ..SystemSettings::DEFAULT
        };
        let c = window("Snapshot").system_settings(pinned);
        assert_eq!(c.settings, Some(pinned));
    }

    #[test]
    fn the_frame_theme_uses_the_os_accent() {
        // The whole §6 accent path in one line: what the OS reported must be
        // what the frame is painted with.
        let settings = SystemSettings {
            accent: Some(Color::hex(0xFF375F)),
            ..SystemSettings::DEFAULT
        };
        let t = effective_theme(
            Theme::cupertino(Appearance::Dark),
            settings,
            AccentSource::System,
        );
        assert_eq!(t.color.accent, Color::hex(0xFF375F));
        assert_eq!(t.color.focus_ring.with_alpha(1.0), Color::hex(0xFF375F));
    }

    #[test]
    fn a_branded_application_does_not_follow_the_os_accent() {
        let settings = SystemSettings {
            accent: Some(Color::hex(0xFF375F)),
            ..SystemSettings::DEFAULT
        };
        let origin = Theme::tailwind(Appearance::Light);
        assert_eq!(
            effective_theme(origin, settings, AccentSource::Preset),
            origin
        );
        assert_eq!(
            effective_theme(origin, settings, AccentSource::Custom(Color::hex(0x7C3AED)))
                .color
                .accent,
            Color::hex(0x7C3AED)
        );
    }

    #[test]
    fn reduce_transparency_reaches_the_frame_theme() {
        let settings = SystemSettings {
            transparency: silka_theme::Transparency::Reduced,
            ..SystemSettings::DEFAULT
        };
        let t = effective_theme(
            Theme::cupertino(Appearance::Dark),
            settings,
            AccentSource::System,
        );
        assert_eq!(
            t.color.surface_hover.a, 1.0,
            "nothing translucent may remain"
        );
    }

    #[test]
    fn default_settings_do_not_touch_the_theme_at_all() {
        for preset in [Preset::Cupertino, Preset::Tailwind] {
            for appearance in [Appearance::Light, Appearance::Dark] {
                let t = Theme::new(preset, appearance);
                assert_eq!(
                    effective_theme(t, SystemSettings::DEFAULT, AccentSource::System),
                    t
                );
            }
        }
    }

    #[test]
    fn os_reduced_motion_reaches_the_tick_widgets_see() {
        use silka_core::animation::Motion;
        use silka_core::view::fixed;
        use std::rc::Rc;

        // The whole chain: the OS setting → `FrameContext::motion` →
        // `AppRuntime::set_motion` → the `Tick` every animated widget reads.
        let visible: Rc<Cell<Option<Motion>>> = Rc::default();
        let note_down = visible.clone();
        let mut c = connect_app_with(
            window("Test"),
            |_cx| fixed(40.0, 20.0).into(),
            move |_tree, tick| {
                note_down.set(Some(tick.motion()));
                Dirty::NONE
            },
        );

        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let f = c.scene_fn.as_mut().expect("scene_fn is attached");

        let _ = f(&frame_ctx_with(&theme, &animate, SystemSettings::DEFAULT));
        assert_eq!(visible.get(), Some(Motion::Full));

        let reduced = SystemSettings {
            motion: Motion::Reduced,
            ..SystemSettings::DEFAULT
        };
        let _ = f(&frame_ctx_with(&theme, &animate, reduced));
        assert_eq!(
            visible.get(),
            Some(Motion::Reduced),
            "widgets must see the OS preference without asking for it themselves"
        );
    }

    #[test]
    fn a_reduced_motion_change_is_applied_in_the_same_frame() {
        use silka_core::animation::Motion;
        use silka_core::view::fixed;

        // The motion preference is handed over *before* rebuild → layout →
        // paint, so the frame that carries the change is already the frame that
        // shows it. The window must therefore go straight back to idle: a
        // setting the user changes twice a year may not leave the renderer
        // ticking (§3.5).
        //
        // The other half — waking an idle window when the setting changes — is
        // the shell's `refresh_settings`, and rests on
        // `SystemSettings::diff` naming `Dirty::ANIMATION`
        // (`lifecycle::tests::diff_flags_only_what_really_changed`).
        let mut c = connect_app(window("Test"), |_cx| fixed(40.0, 20.0).into());
        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let f = c.scene_fn.as_mut().expect("scene_fn is attached");

        let _ = f(&frame_ctx_with(&theme, &animate, SystemSettings::DEFAULT));
        assert!(
            !animate.get(),
            "with no change, the window goes back to idle"
        );

        let reduced = SystemSettings {
            motion: Motion::Reduced,
            ..SystemSettings::DEFAULT
        };
        let _ = f(&frame_ctx_with(&theme, &animate, reduced));
        assert!(
            !animate.get(),
            "a settings change must not leave frames spinning"
        );
    }

    #[test]
    fn a_frame_carries_the_os_settings_as_they_are() {
        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let settings = SystemSettings {
            accent: Some(Color::hex(0x30D158)),
            motion: silka_core::animation::Motion::Reduced,
            ..SystemSettings::DEFAULT
        };
        let ctx = frame_ctx_with(&theme, &animate, settings);
        assert_eq!(ctx.settings(), settings);
        assert_eq!(ctx.motion(), silka_core::animation::Motion::Reduced);
    }

    #[test]
    fn store_and_quit_handler_are_attached_through_chaining() {
        let c = window("Test")
            .restore_state(crate::lifecycle::MemoryStore::new())
            .on_quit(|q| q.remember("page", "chart"))
            .restore_geometry(false);
        assert!(c.store.is_some());
        assert!(c.quit_fn.is_some());
        assert!(!c.restore_geometry);
    }

    #[test]
    fn the_quit_handler_writes_to_the_state_about_to_be_saved() {
        // The handler's shape, exercised without a window: what it writes is
        // what the store would receive.
        let mut c = window("Test").on_quit(|q| {
            q.remember("document", "/tmp/a.txt");
            if q.reason() == QuitReason::CloseRequested {
                q.remember("via", "close button");
            }
        });
        let f = c.quit_fn.as_mut().expect("on_quit is attached");

        let mut ctx = QuitContext::new(QuitReason::CloseRequested, SessionState::new());
        f(&mut ctx);
        let (state, cancelled) = ctx.finish();
        assert!(!cancelled);
        assert_eq!(state.get("document"), Some("/tmp/a.txt"));
        assert_eq!(state.get("via"), Some("close button"));
    }

    #[test]
    fn the_native_defaults_change_nothing() {
        // A window that asks for nothing native must look exactly like a plain
        // window: no menubar installed, no tray icon, OS titlebar, no material.
        let c = window("Test");
        assert!(c.icon.is_none());
        assert!(c.menubar.is_none());
        assert!(c.menu_fn.is_none());
        assert!(c.tray.is_none());
        assert!(c.tray_fn.is_none());
        assert_eq!(c.titlebar, TitlebarStyle::Native);
        assert_eq!(c.material, Material::None);
        assert!(c.traffic_light_inset.is_none());
    }

    #[test]
    fn menubar_with_edit_menu_is_attached_through_chaining() {
        use crate::menu::{item, menu, menubar};
        let c = window("Test")
            .menubar(menubar("Test").menu(menu("File").item(item("file.new", "New"))));
        let bar = c.menubar.as_ref().expect("the menubar is stored");
        assert!(
            bar.has_standard_edit_menu(),
            "⌘C/⌘V need the standard Edit menu"
        );
        assert!(bar.ids().iter().any(|i| i.as_str() == "file.new"));
    }

    #[test]
    fn the_menu_handler_decides_whether_there_is_a_frame() {
        use crate::menu::MenuActivation;
        // The shell has no way to know whether a handler changed anything, so
        // the handler says — and "nothing changed" must leave the window
        // asleep (§3.5).
        let mut c = window("Test").on_menu(|a| {
            if a.is("change") {
                Dirty::LAYOUT
            } else {
                Dirty::NONE
            }
        });
        let f = c.menu_fn.as_mut().expect("menu_fn is attached");
        assert_eq!(f(&MenuActivation::new("change")), Dirty::LAYOUT);
        assert!(f(&MenuActivation::new("other")).is_empty());
    }

    #[test]
    fn the_tray_handler_uses_the_same_contract() {
        let mut c = window("Test").on_tray(|_| Dirty::PAINT);
        let f = c.tray_fn.as_mut().expect("tray_fn is attached");
        assert_eq!(
            f(&TrayActivation::Leave { id: "main".into() }),
            Dirty::PAINT
        );
    }

    #[test]
    fn titlebar_and_material_are_stored_as_is() {
        let c = window("Test")
            .titlebar(TitlebarStyle::Transparent)
            .material(Material::Sidebar)
            .material_state(MaterialState::Active)
            .traffic_light_inset(20.0, 24.0);
        assert!(c.titlebar.is_custom());
        assert!(c.titlebar.has_window_buttons());
        assert_eq!(c.material, Material::Sidebar);
        assert_eq!(c.material_state, MaterialState::Active);
        assert_eq!(
            c.traffic_light_inset,
            Some(silka_paint::Point::new(20.0, 24.0))
        );
    }

    #[test]
    fn the_frame_log_interval_is_configurable() {
        let c = window("Test");
        assert_eq!(c.frame_log_every, DEFAULT_FRAME_LOG_EVERY);
        assert_eq!(window("Test").frame_log_every(0).frame_log_every, 0);
    }

    #[test]
    fn an_unknown_vsync_is_not_replaced_by_a_guess() {
        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let ctx = FrameContext {
            theme: &theme,
            size: Size::new(10.0, 10.0),
            scale_factor: 1.0,
            frame: 0,
            elapsed: Duration::ZERO,
            vsync: Vsync::UNKNOWN,
            animate: &animate,
            // Headless too: a frame-born IME request has nowhere to go.
            ime: None,
            // Headless: there is no window, and a test must not be able to
            // pretend there is one.
            native: None,
            settings: SystemSettings::DEFAULT,
        };
        assert!(!ctx.vsync().is_known());
        assert_eq!(ctx.vsync().budget(), None);
    }

    #[test]
    fn scene_fn_can_request_the_next_frame() {
        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let ctx = FrameContext {
            theme: &theme,
            size: Size::new(10.0, 10.0),
            scale_factor: 1.0,
            frame: 0,
            elapsed: Duration::ZERO,
            vsync: Vsync::UNKNOWN,
            animate: &animate,
            // Headless too: a frame-born IME request has nowhere to go.
            ime: None,
            // Headless: there is no window, and a test must not be able to
            // pretend there is one.
            native: None,
            settings: SystemSettings::DEFAULT,
        };
        assert!(
            !animate.get(),
            "a frame without animation must go back to idle"
        );
        ctx.request_animation_frame();
        assert!(animate.get());
    }

    #[test]
    fn an_ime_request_from_a_frame_reaches_the_shell() {
        let theme = Theme::cupertino(Appearance::Light);
        let animate = Cell::new(false);
        let ime = Cell::new(None);
        let ctx = FrameContext {
            ime: Some(&ime),
            ..frame_ctx(&theme, &animate)
        };

        // A frame that changed nothing about the IME leaves the slot empty —
        // the shell must not be told to turn anything off for no reason.
        assert_eq!(ime.get(), None);

        // The case this exists for: the frame's diff removed the text field
        // that owned the IME session, so the session has to be closed with no
        // event to hang the request on.
        ctx.request_ime(ImeRequest::Disable);
        assert_eq!(ime.get(), Some(ImeRequest::Disable));

        // Headlessly there is no window to tell, and a test must not be able to
        // pretend there is one.
        let blind = frame_ctx(&theme, &animate);
        blind.request_ime(ImeRequest::Disable);
    }
}
