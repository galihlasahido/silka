//! `text_field` tests — every one of them through the **input layer**, never by
//! calling internal methods.
//!
//! The reasoning is the same as for the `button` tests clicking via coordinates
//! taken from the accessibility tree: what has to be proven is not "this
//! function returns that value" but "a user who types, clicks, or builds up an
//! IME composition gets the right result". Everything purely Unicode
//! (graphemes, words, undo, preedit) is already tested in `silka_text::edit`;
//! what is tested here is the wiring into the tree, the geometry, the tokens,
//! a11y, and the springs.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use silka_core::access::{AccessActions, AccessRole};
use silka_core::animation::{Motion, Tick};
use silka_core::input::{
    Event, ImeEvent, ImeRequest, InputRouter, KeyCode, KeyEvent, Modifiers, NamedKey,
    PointerButton, PointerEvent, PointerPhase, Response,
};
use silka_core::scheduler::Dirty;
use silka_core::tree::{BoxConstraints, NodeId, RenderTree};
use silka_core::view::{reconcile, View};
use silka_paint::{Command, Point, Rect, Scene, Size};
use silka_theme::{Appearance, Preset, Theme};

use super::*;
use crate::fonts::Fonts;

const SPACE: Size = Size::new(320.0, 200.0);

/// ZWJ family emoji: one grapheme, 25 bytes.
const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";

/// A single text field inside a tree, wired up to an input router.
struct Test {
    tree: RenderTree,
    router: InputRouter,
    id: NodeId,
    clock: Duration,
}

impl Test {
    fn new(view: impl Into<View>) -> Self {
        let mut tree = RenderTree::new();
        reconcile(&mut tree, view);
        tree.layout(BoxConstraints::loose(SPACE));
        let id = first(&tree).expect("the text field must be in the tree");
        Self {
            tree,
            router: InputRouter::new(),
            id,
            clock: Duration::ZERO,
        }
    }

    fn column(&self) -> &TextFieldBox {
        self.tree.node_ref::<TextFieldBox>(self.id).expect("column")
    }

    fn text(&self) -> String {
        self.column().text().to_string()
    }

    fn size(&self) -> Size {
        self.tree.size(self.id)
    }

    fn forward(&mut self, ms: u64) -> Duration {
        self.clock += Duration::from_millis(ms);
        self.clock
    }

    fn focus(&mut self) -> Response {
        let id = self.id;
        self.router.focus_node(&mut self.tree, Some(id))
    }

    fn button(&mut self, code: KeyCode, modifiers: Modifiers) -> Response {
        let t = self.forward(20);
        let e = KeyEvent::pressed(code, t).modifiers(modifiers);
        self.router.dispatch(&mut self.tree, &Event::Key(e))
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.button(KeyCode::Character(c), Modifiers::NONE);
        }
    }

    fn ime(&mut self, e: ImeEvent) -> Response {
        self.router.dispatch(&mut self.tree, &Event::Ime(e))
    }

    /// Press at `x` (local == global coordinates: the field sits at the tree's
    /// corner).
    fn press(&mut self, x: f32) {
        let y = self.size().height / 2.0;
        let t = self.forward(300);
        self.router.dispatch(
            &mut self.tree,
            &Event::Pointer(
                PointerEvent::new(PointerPhase::Down, Point::new(x, y), t)
                    .button(PointerButton::Primary),
            ),
        );
    }

    fn drag_by(&mut self, x: f32) {
        let y = self.size().height / 2.0;
        let t = self.forward(16);
        let mut e = PointerEvent::new(PointerPhase::Move, Point::new(x, y), t);
        e.buttons.insert(PointerButton::Primary);
        self.router.dispatch(&mut self.tree, &Event::Pointer(e));
    }

    fn release(&mut self, x: f32) {
        let y = self.size().height / 2.0;
        let t = self.forward(16);
        self.router.dispatch(
            &mut self.tree,
            &Event::Pointer(
                PointerEvent::new(PointerPhase::Up, Point::new(x, y), t)
                    .button(PointerButton::Primary),
            ),
        );
    }

    fn click(&mut self, x: f32) {
        self.press(x);
        self.release(x);
    }

    /// Rapid-fire clicks **with no pause**: the router is what counts them as
    /// double/triple, using the framework's own thresholds — not a number
    /// written down here.
    fn click_streak(&mut self, x: f32, times: u32) {
        let y = self.size().height / 2.0;
        for _ in 0..times {
            let t = self.forward(60);
            for phase in [PointerPhase::Down, PointerPhase::Up] {
                self.router.dispatch(
                    &mut self.tree,
                    &Event::Pointer(
                        PointerEvent::new(phase, Point::new(x, y), t)
                            .button(PointerButton::Primary),
                    ),
                );
            }
        }
    }

    fn scene(&mut self) -> Scene {
        let mut s = Scene::new(silka_paint::Color::BLACK);
        self.tree.paint_into(&mut s);
        s
    }

    fn glyph_count(&mut self) -> usize {
        self.scene()
            .commands()
            .iter()
            .filter_map(|c| match c {
                Command::GlyphRun(r) => Some(r.len()),
                _ => None,
            })
            .sum()
    }

    /// Re-layout the way the frame cycle does once something is marked dirty.
    fn lay_out(&mut self) {
        self.tree.layout(BoxConstraints::loose(SPACE));
    }
}

fn fonts() -> Fonts {
    Fonts::bundled_only()
}

fn theme() -> Theme {
    Theme::cupertino(Appearance::Dark)
}

/// An `on_change` recorder: how many times it fired, and with what.
#[derive(Default, Clone)]
struct Notes(Rc<RefCell<Vec<String>>>);

impl Notes {
    fn record(&self) -> impl Fn(&str) + 'static {
        let side = self.0.clone();
        move |s: &str| side.borrow_mut().push(s.to_string())
    }

    fn last(&self) -> Option<String> {
        self.0.borrow().last().cloned()
    }

    fn count(&self) -> usize {
        self.0.borrow().len()
    }
}

// ---------------------------------------------------------------------------
// Shape & accessibility
// ---------------------------------------------------------------------------

#[test]
fn the_hit_target_is_at_least_44pt_even_when_the_line_is_short() {
    let f = fonts();
    let t = theme();
    let u = Test::new(text_field_in(&f, &t, ""));
    let size = u.size();
    assert!(
        size.height >= MIN_HIT_TARGET,
        "the hit target is only {size:?} (HIG asks for {MIN_HIT_TARGET}pt)"
    );
    assert_eq!(
        size.width, SPACE.width,
        "the field fills the available width"
    );
}

/// `frameless()` drops the box **and** the border but keeps the focus ring —
/// the ring is how a keyboard user finds the field, and a field that is
/// invisible both at rest and while focused is a bug, not a style.
#[test]
fn frameless_removes_the_frame_but_keeps_the_focus_ring() {
    let f = fonts();
    let t = theme();

    // Framed: the surface quad and the hairline border are both drawn.
    let mut framed = Test::new(text_field_in(&f, &t, "x"));
    framed.focus();
    crate::settle(&mut framed.tree);
    let s = framed.scene();
    let background = s
        .commands()
        .iter()
        .any(|c| matches!(c, Command::Quad(q) if q.background == t.color.surface));
    let frame_box = s.commands().iter().any(|c| {
        matches!(c, Command::Quad(q) if q.border_width == t.space_of(silka_theme::SpaceToken::Px))
    });
    assert!(background, "a framed field must draw a background");
    assert!(frame_box, "a framed field must draw a frame");

    // Frameless: neither is drawn, at rest **or** focused.
    let mut plain = Test::new(text_field_in(&f, &t, "x").frameless());
    plain.focus();
    crate::settle(&mut plain.tree);
    let s = plain.scene();
    assert!(
        !s.commands().iter().any(|c| matches!(c,
            Command::Quad(q) if q.background == t.color.surface)),
        "a frameless field must not draw a background"
    );
    // The only stroked quad left is the **focus ring** — wider than the 1pt
    // hairline border and coloured with the accent, not `border`. That is the
    // one stroke a frameless field keeps: focused, it is what makes the field
    // findable.
    let strokes: Vec<_> = s
        .commands()
        .iter()
        .filter_map(|c| match c {
            Command::Quad(q) if q.border_width > 0.0 => Some(q),
            _ => None,
        })
        .collect();
    let hairline = t.space_of(silka_theme::SpaceToken::Px);
    let accent = t.color.accent;
    assert!(
        strokes.iter().all(|q| {
            // The ring's alpha is scaled by focus progress (`0.65` mid-settle
            // here), so compare the colour channels — which identify *which*
            // stroke this is — and let alpha move.
            let b = q.border_color;
            q.border_width > hairline
                && (b.r - accent.r).abs() < 1e-4
                && (b.g - accent.g).abs() < 1e-4
                && (b.b - accent.b).abs() < 1e-4
                && b.a > 0.0
        }),
        "a frameless field may only draw the ring, not a frame: {strokes:?}"
    );
    assert!(
        !strokes.is_empty(),
        "a focused frameless field must still draw the ring"
    );
}

#[test]
fn a_screen_reader_announces_a_text_field_with_its_value() {
    let f = fonts();
    let t = theme();
    let u = Test::new(text_field_in(&f, &t, "Ubud").label("City"));
    let tree = u.tree.access_tree(None);
    let e = tree
        .find_label("City")
        .unwrap_or_else(|| panic!("{}", tree.dump()));

    assert_eq!(e.node.role, AccessRole::TextInput);
    assert_eq!(e.node.value.as_deref(), Some("Ubud"));
    assert!(e.node.actions.contains(AccessActions::FOCUS));
    assert!(e.node.actions.contains(AccessActions::CLICK));
    assert!(
        e.node.actions.contains(AccessActions::SET_VALUE),
        "voice dictation must be able to fill the field"
    );
    // The bounds come from the layout result, not from the widget.
    assert_eq!(e.bounds.size, u.size());
}

#[test]
fn a_disabled_field_is_announced_but_cannot_be_used() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "frozen").label("Key").disabled(true));
    let tree = u.tree.access_tree(None);
    let e = tree.find_label("Key").expect("is still announced");
    assert!(e.node.disabled);
    assert!(!e.node.actions.contains(AccessActions::FOCUS));
    assert!(!e.node.actions.contains(AccessActions::SET_VALUE));

    // Clicking grants no focus, and keystrokes go nowhere.
    u.click(20.0);
    u.type_text("x");
    assert_eq!(u.text(), "frozen");
    assert!(u.router.focus().focused().is_none());
}

#[test]
fn the_placeholder_shows_when_empty_and_disappears_on_typing() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "").placeholder("Search…"));
    assert!(u.column().shows_placeholder());
    let empty = u.glyph_count();
    assert!(empty > 0, "the placeholder must really be drawn");

    u.focus();
    u.type_text("a");
    u.lay_out();
    assert!(!u.column().shows_placeholder());
    assert_eq!(u.text(), "a");
}

// ---------------------------------------------------------------------------
// Typing
// ---------------------------------------------------------------------------

#[test]
fn typing_through_the_input_layer_fills_the_field_one_report_per_letter() {
    let f = fonts();
    let t = theme();
    let notes = Notes::default();
    let mut u = Test::new(text_field_in(&f, &t, "").on_change(notes.record()));
    u.focus();
    u.type_text("good");
    assert_eq!(u.text(), "good");
    assert_eq!(notes.count(), 4);
    assert_eq!(notes.last().as_deref(), Some("good"));

    // Space is a named key, not a character — and it still produces text.
    u.button(KeyCode::Named(NamedKey::Space), Modifiers::NONE);
    assert_eq!(u.text(), "good ");
}

#[test]
fn without_focus_typing_goes_nowhere() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, ""));
    u.type_text("ghost");
    assert_eq!(u.text(), "");
}

#[test]
fn backspace_deletes_a_whole_grapheme_not_one_byte() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, format!("a{FAMILY}")));
    u.focus();
    u.button(KeyCode::Named(NamedKey::Backspace), Modifiers::NONE);
    assert_eq!(u.text(), "a", "a ZWJ emoji must not be split");
}

#[test]
fn the_select_all_shortcut_then_typing_replaces_everything() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "old"));
    u.focus();
    u.button(KeyCode::Character('a'), Modifiers::COMMAND);
    assert_eq!(u.column().selection().range(), 0..3);
    u.type_text("new");
    assert_eq!(u.text(), "new");
}

#[test]
fn undo_and_redo_through_shortcuts() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, ""));
    u.focus();
    u.type_text("draft");
    u.button(KeyCode::Character('z'), Modifiers::COMMAND);
    assert_eq!(u.text(), "", "one typed word = one undo step");
    u.button(
        KeyCode::Character('z'),
        Modifiers::COMMAND | Modifiers::SHIFT,
    );
    assert_eq!(u.text(), "draft");
}

#[test]
fn enter_calls_on_submit_with_the_field_content() {
    let f = fonts();
    let t = theme();
    let notes = Notes::default();
    let mut u = Test::new(text_field_in(&f, &t, "send").on_submit(notes.record()));
    u.focus();
    u.button(KeyCode::Named(NamedKey::Enter), Modifiers::NONE);
    assert_eq!(notes.last().as_deref(), Some("send"));
}

#[test]
fn a_read_only_field_can_be_selected_but_not_changed() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "unchanged").read_only(true));
    u.focus();
    u.type_text("x");
    u.button(KeyCode::Named(NamedKey::Backspace), Modifiers::NONE);
    assert_eq!(u.text(), "unchanged");
    u.button(KeyCode::Character('a'), Modifiers::COMMAND);
    assert_eq!(u.column().selection().range(), 0..9);

    let tree = u.tree.access_tree(None);
    let e = &tree.entries()[tree.entries().len() - 1];
    assert!(!e.node.actions.contains(AccessActions::SET_VALUE));
}

#[test]
fn tab_is_not_swallowed_by_the_text_field() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, ""));
    u.focus();
    let r = u.button(KeyCode::Named(NamedKey::Tab), Modifiers::NONE);
    assert_eq!(u.text(), "", "Tab is not a character");
    // The router is what uses it for focus navigation — and rightly so.
    assert!(r.handled);
}

#[test]
fn escape_is_left_to_bubble_to_the_overlay() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "content"));
    u.focus();
    let r = u.button(KeyCode::Named(NamedKey::Escape), Modifiers::NONE);
    assert!(
        !r.handled,
        "Esc belongs to the dialog/popover, not the text field"
    );
}

// ---------------------------------------------------------------------------
// Caret, selection, and pointer
// ---------------------------------------------------------------------------

#[test]
fn a_click_places_the_caret_where_it_was_clicked() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "four two five"));
    u.focus();

    // Clicking far to the right of the text = caret at the end.
    u.click(SPACE.width - 4.0);
    assert_eq!(u.column().selection().range(), 13..13);

    // Clicking at the start of the text = caret at the beginning.
    u.click(1.0);
    assert_eq!(u.column().selection().range(), 0..0);
    assert!(u.column().selection().is_collapsed());
}

#[test]
fn a_double_click_selects_a_word_and_a_triple_click_everything() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "four two five"));
    u.focus();

    // A point in the **middle** of the word "two" (indices 5..8): derived from
    // two real caret positions, not from a guessed number.
    u.click(1.0);
    let caret_x = |u: &mut Test, n: usize| {
        u.button(KeyCode::Named(NamedKey::Home), Modifiers::NONE);
        for _ in 0..n {
            u.button(KeyCode::Named(NamedKey::ArrowRight), Modifiers::NONE);
        }
        u.column().caret_rect().origin.x
    };
    let x = (caret_x(&mut u, 5) + caret_x(&mut u, 8)) / 2.0;

    u.click_streak(x, 2);
    assert_eq!(
        u.column().selection().range(),
        5..8,
        "double click = one word"
    );

    u.click_streak(x, 3);
    assert_eq!(
        u.column().selection().range(),
        0..13,
        "triple click = everything"
    );
}

#[test]
fn a_drag_selects_a_range_and_its_highlight_box_is_drawn() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "four two five"));
    u.focus();

    u.press(1.0);
    u.drag_by(60.0);
    let selection = u.column().selection();
    assert!(!selection.is_collapsed(), "dragging must select");
    assert_eq!(selection.anchor, 0);
    assert!(!u.column().selection_rects().is_empty());
    u.release(60.0);
    // The highlight fades along with the focus transition; the transition is
    // settled first so what gets compared is the token color, not a color
    // caught mid-animation.
    crate::settle(&mut u.tree);

    // The highlight really does reach the draw commands, underneath the text.
    let scene = u.scene();
    let brush: Vec<_> = scene
        .commands()
        .iter()
        .filter_map(|c| match c {
            Command::Quad(q) if q.background == t.color.selection => Some(q.rect),
            _ => None,
        })
        .collect();
    assert!(!brush.is_empty(), "the selection box is not drawn");
    assert!(brush[0].size.width > 0.0);
}

#[test]
fn shift_click_extends_the_selection_from_the_existing_caret() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "four two"));
    u.focus();
    u.click(1.0);

    let y = u.size().height / 2.0;
    let t_click = u.forward(300);
    u.router.dispatch(
        &mut u.tree,
        &Event::Pointer(
            PointerEvent::new(
                PointerPhase::Down,
                Point::new(SPACE.width - 4.0, y),
                t_click,
            )
            .button(PointerButton::Primary)
            .modifiers(Modifiers::SHIFT),
        ),
    );
    assert_eq!(u.column().selection().range(), 0..8);
}

#[test]
fn the_caret_is_drawn_only_while_the_field_is_focused() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "content"));
    let caret = |u: &mut Test| -> usize {
        let bounds = u.column().caret_rect();
        u.scene()
            .commands()
            .iter()
            .filter(|c| matches!(c, Command::Quad(q) if q.rect == bounds))
            .count()
    };
    assert_eq!(caret(&mut u), 0, "an idle field has no caret");
    u.focus();
    assert_eq!(caret(&mut u), 1);
}

#[test]
fn the_caret_stays_visible_when_content_is_longer_than_the_field() {
    let f = fonts();
    let t = theme();
    let length = "a sentence that is very much longer than the width of its own field, truly";
    let mut u = Test::new(text_field_in(&f, &t, length));
    u.focus();
    // Caret to the far right: the contents must scroll, not the caret vanish.
    u.button(KeyCode::Named(NamedKey::End), Modifiers::NONE);
    let bounds = u.column().caret_rect();
    assert!(u.column().scroll() > 0.0, "the content must be scrolled");
    assert!(
        bounds.min_x() >= 0.0 && bounds.max_x() <= u.size().width,
        "the caret is outside the field: {bounds:?}"
    );

    // Back to the start: the scroll comes home, the caret sits at the front.
    u.button(KeyCode::Named(NamedKey::Home), Modifiers::NONE);
    assert_eq!(u.column().scroll(), 0.0);
}

#[test]
fn glyphs_are_clipped_at_the_field_edge_instead_of_hitting_the_border() {
    let f = fonts();
    let t = theme();
    let length = "a sentence that is very much longer than the width of its own field, truly";
    let mut u = Test::new(text_field_in(&f, &t, length));
    let scene = u.scene();
    let run = scene
        .commands()
        .iter()
        .find_map(|c| match c {
            Command::GlyphRun(r) => Some(r.clone()),
            _ => None,
        })
        .expect("the text is drawn");
    let clip = run.clip.expect("a text field run is always clipped");
    assert!(
        clip.size.width < SPACE.width,
        "clip = the content box, not the node box"
    );
    assert!(clip.min_x() > 0.0);
}

// ---------------------------------------------------------------------------
// IME
// ---------------------------------------------------------------------------

#[test]
fn the_preedit_is_rendered_inline_but_never_reported_to_the_app() {
    let f = fonts();
    let t = theme();
    let notes = Notes::default();
    let mut u = Test::new(text_field_in(&f, &t, "ha").on_change(notes.record()));
    u.focus();
    u.button(KeyCode::Named(NamedKey::End), Modifiers::NONE);
    let before = u.glyph_count();

    u.ime(ImeEvent::Enabled);
    u.ime(ImeEvent::Preedit {
        text: "ni".into(),
        cursor: Some((2, 2)),
    });
    u.lay_out();

    assert!(u.column().is_composing());
    assert_eq!(u.text(), "ha", "the preedit is not field content yet");
    assert_eq!(
        notes.count(),
        0,
        "the app must not see half-finished letters"
    );
    assert!(
        u.glyph_count() > before,
        "the preedit must be visible inline"
    );
    assert!(
        !u.column().preedit_rects().is_empty(),
        "the preedit must be underlined (§3.8)"
    );

    // Commit turns it into real contents, reported exactly once.
    u.ime(ImeEvent::Commit("に".into()));
    u.lay_out();
    assert!(!u.column().is_composing());
    assert_eq!(
        u.text(),
        "haに",
        "a commit discards the preedit, it does not append to it"
    );
    assert_eq!(notes.last().as_deref(), Some("haに"));
    assert!(u.column().preedit_rects().is_empty());
}

#[test]
fn the_normal_key_path_is_held_back_during_composition() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, ""));
    u.focus();
    u.ime(ImeEvent::Preedit {
        text: "ni".into(),
        cursor: None,
    });

    // Letters and arrows arriving mid-composition belong to the IME, not us.
    u.type_text("x");
    u.button(KeyCode::Named(NamedKey::Backspace), Modifiers::NONE);
    assert_eq!(u.text(), "");
    assert!(u.column().is_composing());
}

#[test]
fn composition_is_cancelled_when_the_ime_is_disabled_or_focus_leaves() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "x"));
    u.focus();
    u.ime(ImeEvent::Preedit {
        text: "ni".into(),
        cursor: None,
    });
    u.ime(ImeEvent::Disabled);
    assert!(!u.column().is_composing());

    u.ime(ImeEvent::Preedit {
        text: "ni".into(),
        cursor: None,
    });
    u.router.focus_node(&mut u.tree, None);
    assert!(
        !u.column().is_composing(),
        "a dangling composition is discarded"
    );
    assert_eq!(u.text(), "x");
}

#[test]
fn the_ime_candidate_area_follows_the_caret() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "good earth"));
    let r = u.focus();
    let area = match r.ime {
        Some(ImeRequest::Enable { area }) => area,
        other => panic!("focus must turn on the IME, not {other:?}"),
    };
    assert_eq!(
        area,
        u.column().caret_rect(),
        "a field in the corner = local == global"
    );

    // Caret moves → its area moves with it. An area that does **not** change
    // produces no request at all, so the caret is moved to the front first: the
    // shell is never woken for news it already has.
    u.click(1.0);
    let area = u.column().caret_rect();
    let r = u.button(KeyCode::Named(NamedKey::End), Modifiers::NONE);
    let new = match r.ime {
        Some(ImeRequest::Enable { area }) | Some(ImeRequest::Update { area }) => area,
        other => panic!("a moved caret must update the IME area, not {other:?}"),
    };
    assert!(new.min_x() > area.min_x());

    // Losing focus switches the IME off.
    let r = u.router.focus_node(&mut u.tree, None);
    assert_eq!(r.ime, Some(ImeRequest::Disable));
}

// ---------------------------------------------------------------------------
// Tokens, presets, dark mode
// ---------------------------------------------------------------------------

#[test]
fn colors_and_corner_shape_always_come_from_tokens_in_both_presets() {
    let f = fonts();
    for preset in [Preset::Cupertino, Preset::Tailwind] {
        for appearance in [Appearance::Light, Appearance::Dark] {
            let t = Theme::new(preset, appearance);
            let mut u = Test::new(text_field_in(&f, &t, "Value").placeholder("empty"));
            let scene = u.scene();

            let background = scene
                .commands()
                .iter()
                .find_map(|c| match c {
                    Command::Quad(q) => Some(q.clone()),
                    _ => None,
                })
                .expect("field background");
            assert_eq!(background.background, t.color.surface);
            assert_eq!(background.border_color, t.color.border);
            assert!(background.border_width > 0.0);
            assert_eq!(
                background.corners.style, t.radius.style,
                "squircle in Cupertino, arc in Tailwind — a parameter, not a constant"
            );

            let color: Vec<_> = scene
                .commands()
                .iter()
                .filter_map(|c| match c {
                    Command::GlyphRun(r) => Some(r.color),
                    _ => None,
                })
                .collect();
            assert_eq!(color, vec![t.color.label]);
        }
    }
}

#[test]
fn the_placeholder_uses_the_tertiary_label_color_not_the_text_color() {
    let f = fonts();
    let t = Theme::tailwind(Appearance::Light);
    let mut u = Test::new(text_field_in(&f, &t, "").placeholder("Search…"));
    let scene = u.scene();
    let color: Vec<_> = scene
        .commands()
        .iter()
        .filter_map(|c| match c {
            Command::GlyphRun(r) => Some(r.color),
            _ => None,
        })
        .collect();
    assert_eq!(color, vec![t.color.tertiary_label]);
    assert_ne!(t.color.tertiary_label, t.color.label);
}

#[test]
fn new_colours_reach_the_text_of_a_field_that_stays() {
    let f = fonts();
    let light = Theme::cupertino(Appearance::Light);
    let dark = Theme::cupertino(Appearance::Dark);
    let hint = silka_paint::Color::hex(0x336699);
    let ink = |u: &mut Test| {
        u.tree.layout(BoxConstraints::loose(SPACE));
        let scene = u.scene();
        let run = scene.commands().iter().find_map(|c| match c {
            Command::GlyphRun(r) => Some(r.color),
            _ => None,
        });
        run.expect("text")
    };

    let mut u = Test::new(text_field_in(&f, &light, "Value"));
    assert_eq!(ink(&mut u), light.color.label);
    reconcile(&mut u.tree, text_field_in(&f, &dark, "Value"));
    assert_eq!(ink(&mut u), dark.color.label);
    reconcile(
        &mut u.tree,
        text_field_in(&f, &dark, "Value").disabled(true),
    );
    assert_eq!(ink(&mut u), dark.color.disabled_label);

    let empty = || text_field_in(&f, &dark, "").placeholder("Search");
    reconcile(&mut u.tree, empty());
    assert_eq!(ink(&mut u), dark.color.tertiary_label);
    reconcile(&mut u.tree, empty().placeholder_color_raw(hint));
    assert_eq!(ink(&mut u), hint);
}

#[test]
fn dark_mode_replaces_every_color_without_touching_geometry() {
    let f = fonts();
    let light = Theme::cupertino(Appearance::Light);
    let dark = Theme::cupertino(Appearance::Dark);

    let take = |t: &Theme| {
        let mut u = Test::new(text_field_in(&f, t, "Value"));
        let size = u.size();
        let q = u
            .scene()
            .commands()
            .iter()
            .find_map(|c| match c {
                Command::Quad(q) => Some(q.clone()),
                _ => None,
            })
            .expect("background");
        (size, q.background, q.corners)
    };
    let (uk_t, bg_t, t_corner) = take(&light);
    let (uk_g, bg_g, g_corner) = take(&dark);
    assert_ne!(bg_t, bg_g);
    assert_eq!(uk_t, uk_g);
    assert_eq!(t_corner, g_corner);
}

// ---------------------------------------------------------------------------
// Springs & reduced-motion
// ---------------------------------------------------------------------------

#[test]
fn the_focus_ring_grows_on_a_spring_instead_of_jumping() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "content"));
    let tick = Tick::manual(Duration::from_millis(16), Motion::Full);

    // A field at rest asks for not a single frame.
    assert_eq!(crate::advance(&mut u.tree, &tick), Dirty::NONE);

    u.focus();
    assert!(
        crate::is_animating(&u.tree),
        "focus must start a transition"
    );

    let mut frame = 0;
    let mut previous = 0.0f32;
    while crate::advance(&mut u.tree, &tick).contains(Dirty::ANIMATION) {
        let ring = ring_thickness(&mut u, t.color.focus_ring);
        assert!(ring >= previous - 1e-3, "the ring went backwards: {ring}");
        previous = ring;
        frame += 1;
        assert!(frame < 600, "the spring never stops");
    }
    assert!(
        frame > 1,
        "the transition finished in one frame = that is a jump"
    );
    // Once settled, the GPU is allowed back to sleep.
    assert_eq!(crate::advance(&mut u.tree, &tick), Dirty::NONE);
    assert!(ring_thickness(&mut u, t.color.focus_ring) > 0.0);
}

/// The focus-ring thickness actually drawn this frame.
fn ring_thickness(u: &mut Test, color: silka_paint::Color) -> f32 {
    u.scene()
        .commands()
        .iter()
        .filter_map(|c| match c {
            Command::Quad(q) if q.border_color.r == color.r && q.border_color.a > 0.0 => {
                Some(q.border_width)
            }
            _ => None,
        })
        .fold(0.0f32, f32::max)
}

#[test]
fn reduced_motion_still_explains_but_without_bounce() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "content"));
    u.focus();

    let tick = Tick::manual(Duration::from_millis(16), Motion::Reduced);
    let mut frame = 0;
    while crate::advance(&mut u.tree, &tick).contains(Dirty::ANIMATION) {
        frame += 1;
        assert!(frame < 600);
    }
    // The motion still happens (focus is information, not decoration), and it
    // ends up in the same place full motion would.
    assert!(frame > 0);
    assert!(ring_thickness(&mut u, t.color.focus_ring) > 0.0);
}

#[test]
fn settle_finishes_everything_immediately() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "content"));
    u.focus();
    assert!(crate::is_animating(&u.tree));
    crate::settle(&mut u.tree);
    assert!(!crate::is_animating(&u.tree));
}

// ---------------------------------------------------------------------------
// Diffing: a controlled value without throwing the caret around
// ---------------------------------------------------------------------------

#[test]
fn a_rebuild_with_the_same_props_value_does_not_throw_the_caret() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "good"));
    u.focus();
    u.click(1.0);
    assert_eq!(u.column().selection().range(), 0..0);

    // A rebuild caused by some other signal: the props are identical, so the
    // field's contents and caret must not be touched at all (the "controlled
    // component" bug).
    let stat = reconcile(
        &mut u.tree,
        text_field_in(&f, &t, "good").placeholder("different"),
    );
    assert_eq!(stat.created, 0, "the same node, only its props change");
    assert_eq!(u.column().selection().range(), 0..0);
    assert_eq!(u.text(), "good");
}

#[test]
fn a_new_value_from_the_app_really_replaces_the_content() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, "old"));
    reconcile(&mut u.tree, text_field_in(&f, &t, "new"));
    u.lay_out();
    assert_eq!(u.text(), "new");
    assert_eq!(u.column().selection().range(), 3..3);
}

#[test]
fn a_rebuild_with_the_old_props_value_does_not_undo_typing() {
    let f = fonts();
    let t = theme();
    let mut u = Test::new(text_field_in(&f, &t, ""));
    u.focus();
    u.type_text("typed");
    // An app that does **not** wire up `on_change` still gets a typable field:
    // props that never change never overwrite the contents.
    reconcile(&mut u.tree, text_field_in(&f, &t, ""));
    assert_eq!(u.text(), "typed");
}

#[test]
fn a_value_sent_back_through_on_change_does_not_move_the_caret() {
    let f = fonts();
    let t = theme();
    let value = Rc::new(RefCell::new(String::new()));
    let write = {
        let n = value.clone();
        move |s: &str| *n.borrow_mut() = s.to_string()
    };
    let mut u = Test::new(text_field_in(&f, &t, "").on_change(write));
    u.focus();
    u.type_text("ab");
    // The full round trip: the signal changes → rebuild with the new value.
    let content = value.borrow().clone();
    reconcile(&mut u.tree, text_field_in(&f, &t, content.clone()));
    u.lay_out();
    assert_eq!(content, "ab");
    assert_eq!(u.text(), "ab");
    assert_eq!(
        u.column().selection().range(),
        2..2,
        "the caret must stay at the end of the typed text"
    );

    // And typing again continues from there instead of starting over.
    u.type_text("c");
    assert_eq!(u.text(), "abc");
}

#[test]
fn selection_boxes_and_caret_shift_along_with_scrolled_content() {
    let f = fonts();
    let t = theme();
    let length = "a sentence that is very much longer than the width of its own field, truly";
    let mut u = Test::new(text_field_in(&f, &t, length));
    u.focus();
    u.button(KeyCode::Named(NamedKey::End), Modifiers::NONE);
    u.button(KeyCode::Character('a'), Modifiers::COMMAND);

    let content = Rect::new(0.0, 0.0, u.size().width, u.size().height);
    for r in u.column().selection_rects() {
        assert!(
            r.min_x() >= content.min_x() - 0.5 && r.max_x() <= content.max_x() + 0.5,
            "the highlight leaks out of the field: {r:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Assistive technology
// ---------------------------------------------------------------------------

#[test]
fn voice_dictation_fills_the_field_through_the_set_value_action() {
    use silka_core::access::{AccessAction, AccessActionRequest};

    let f = fonts();
    let t = theme();
    let notes = Notes::default();
    let mut u = Test::new(
        text_field_in(&f, &t, "")
            .label("City")
            .on_change(notes.record()),
    );
    let request = AccessActionRequest {
        target: u.id,
        action: AccessAction::SetValue,
        value: Some("Ubud".into()),
    };
    assert!(apply_access_action(&mut u.tree, &request));
    u.lay_out();
    assert_eq!(u.text(), "Ubud");
    assert_eq!(
        notes.last().as_deref(),
        Some("Ubud"),
        "voice dictation is the user typing: the app must be told"
    );
    // The same value produces no second notification.
    assert!(!apply_access_action(&mut u.tree, &request));
    assert_eq!(notes.count(), 1);
}

#[test]
fn disabled_and_read_only_fields_reject_set_value() {
    use silka_core::access::{AccessAction, AccessActionRequest};

    let f = fonts();
    let t = theme();
    for view in [
        text_field_in(&f, &t, "unchanged").disabled(true),
        text_field_in(&f, &t, "unchanged").read_only(true),
    ] {
        let mut u = Test::new(view);
        let request = AccessActionRequest {
            target: u.id,
            action: AccessAction::SetValue,
            value: Some("replace".into()),
        };
        assert!(!apply_access_action(&mut u.tree, &request));
        assert_eq!(u.text(), "unchanged");
    }
}

// ---------------------------------------------------------------------------
// RTL (§9.8, AUDIT P-6)
// ---------------------------------------------------------------------------

/// One field, laid out in the given reading direction.
fn directed_column(direction: silka_core::tree::TextDirection, content: &str) -> Test {
    let f = fonts();
    let t = theme();
    let mut tree = RenderTree::new();
    reconcile(&mut tree, text_field_in(&f, &t, content).label("City"));
    tree.set_direction(direction);
    tree.layout(BoxConstraints::loose(SPACE));
    let id = first(&tree).expect("the text field must be in the tree");
    Test {
        tree,
        router: InputRouter::new(),
        id,
        clock: Duration::ZERO,
    }
}

/// The leftmost glyph edge of the run — the run has no origin of its own, so
/// the geometry is read where it actually ends up.
fn run_start(u: &Test) -> f32 {
    u.column()
        .run
        .glyphs
        .iter()
        .map(|g| g.bounds.origin.x)
        .fold(f32::INFINITY, f32::min)
}

#[test]
fn short_text_sticks_to_the_leading_edge() {
    use silka_core::tree::TextDirection;

    let ltr = directed_column(TextDirection::Ltr, "Ubud");
    let rtl = directed_column(TextDirection::Rtl, "Ubud");

    let x_ltr = run_start(&ltr);
    let x_rtl = run_start(&rtl);
    assert!(
        x_ltr.is_finite() && x_rtl.is_finite(),
        "the bundled engine must produce glyphs for \"Ubud\""
    );
    assert!(
        x_rtl > x_ltr,
        "text narrower than its field must stick to the right in RTL: ltr={x_ltr} rtl={x_rtl}"
    );
}

#[test]
fn the_caret_moves_with_its_text_in_rtl() {
    use silka_core::tree::TextDirection;

    let ltr = directed_column(TextDirection::Ltr, "Ubud");
    let rtl = directed_column(TextDirection::Rtl, "Ubud");
    assert!(
        rtl.column().caret.origin.x > ltr.column().caret.origin.x,
        "the caret is computed from the same text origin, so it must move along"
    );
}

#[test]
fn overflowing_text_is_unaffected_by_direction() {
    use silka_core::tree::TextDirection;

    // No slack left in the box: the caret-following scroll decides, so the
    // origin must be identical in both directions rather than shifted twice.
    let length = "Ubud Gianyar Bali Indonesia Southeast Asia and so on for a very long way";
    let ltr = directed_column(TextDirection::Ltr, length);
    let rtl = directed_column(TextDirection::Rtl, length);
    assert_eq!(run_start(&ltr), run_start(&rtl));
}

/// A prefix takes room from the text, on whichever side the reader starts.
#[test]
fn sections_make_room_and_mirror_in_rtl() {
    use silka_core::tree::TextDirection;
    let fonts = Fonts::bundled_only();
    let theme = Theme::cupertino(Appearance::Light);
    let caret_x = |direction: TextDirection, prefix: bool| {
        let mut tree = RenderTree::new();
        tree.set_direction(direction);
        let mut field = text_field_in(&fonts, &theme, "");
        if prefix {
            field = field.prefix("https://");
        }
        reconcile(&mut tree, field);
        tree.layout(BoxConstraints::tight(Size::new(300.0, 44.0)));
        let id = tree.children(tree.root())[0];
        let caret = tree
            .node_ref::<TextFieldBox>(id)
            .expect("a text field")
            .caret_rect();
        let section = tree.children(id).first().map(|c| tree.bounds(*c));
        (caret.min_x(), section)
    };
    let (plain, _) = caret_x(TextDirection::Ltr, false);
    let (ltr, section) = caret_x(TextDirection::Ltr, true);
    let section = section.expect("the prefix is a child");
    assert!((section.min_x() - plain).abs() < 0.5);
    assert!(ltr > section.max_x());

    let (_, mirrored) = caret_x(TextDirection::Rtl, true);
    assert!(mirrored.expect("the prefix is a child").min_x() > 150.0);
}
