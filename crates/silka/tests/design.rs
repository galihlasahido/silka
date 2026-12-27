//! The design surface and drag and drop, driven like a user would: through the
//! whole assembly, with a pointer and a keyboard.

use std::cell::RefCell;
use std::rc::Rc;

use silka::core::access::{
    AccessAction, AccessActionRequest, AccessActions, AccessNode, AccessRole,
};
use silka::core::input::{DragPhase, Event, EventCtx, KeyCode, Modifiers, NamedKey, PointerButton};
use silka::core::scheduler::Dirty;
use silka::core::tree::{Axis, LayoutCtx, RenderNode, ViewTag};
use silka::core::view::{active_theme, fixed, with_theme, Builder, ViewNode};
use silka::paint::{Point, Rect, Size};
use silka::prelude::*;
use silka::testing::Simulator;
use silka::widgets::{
    selected, use_surface_handle, DragState, DropPhase, Insertion, ResizeHandle, ScrollHandle,
    SurfaceHandle, SurfaceMarks, SurfacePhase, SurfacePointer, SurfaceResize, TextBox,
};

type Log<T> = Rc<RefCell<Vec<T>>>;

#[derive(Clone, Default)]
struct Seen {
    pointer: Log<SurfacePointer>,
    resize: Log<SurfaceResize>,
    keys: Log<String>,
    presses: Rc<RefCell<usize>>,
    typed: Rc<RefCell<String>>,
    handle: SurfaceHandle,
}

impl Seen {
    fn phases(&self) -> Vec<SurfacePhase> {
        self.pointer.borrow().iter().map(|e| e.phase).collect()
    }

    fn last_tags(&self) -> Vec<String> {
        let log = self.pointer.borrow();
        let hits = &log.last().expect("a report").hits;
        hits.iter().map(|h| h.tag.to_string()).collect()
    }
}

/// A page with a button, a field and an empty box, tagged, on a surface that
/// the label "Edit" switches on and off.
fn editor(seen: &Seen, zoom: f32, start_active: bool) -> Simulator {
    let seen = seen.clone();
    app("Editor").test(move |_| {
        let active = use_signal(|| start_active);
        let (s1, s2, s3, s4, s5) = (
            seen.clone(),
            seen.clone(),
            seen.clone(),
            seen.clone(),
            seen.clone(),
        );
        let page = design_node(
            "page",
            column([
                design_node(
                    "save",
                    button("Save").on_press(move || *s1.presses.borrow_mut() += 1),
                ),
                design_node(
                    "name",
                    text_field("")
                        .label("Name")
                        .on_change(move |t| *s2.typed.borrow_mut() = t.to_string()),
                ),
                design_node("empty", fixed(120.0, 60.0)),
            ])
            .cross(CrossAlign::Start),
        );
        column([
            View::from(
                checkbox("Edit")
                    .checked(active.get())
                    .on_change(move |on| active.set(on.is_on())),
            ),
            design_surface(page)
                .active(active.get())
                .zoom(zoom)
                .handle(&seen.handle)
                .content_constraints(BoxConstraints::tight(Size::new(300.0, 240.0)))
                .selection([selected("empty").name("Box").resizable(true)])
                .on_pointer(move |e| s3.pointer.borrow_mut().push(e.clone()))
                .on_resize(move |r| s4.resize.borrow_mut().push(r.clone()))
                .on_key(move |k| {
                    s5.keys.borrow_mut().push(format!("{:?}", k.code));
                    k.code.is(NamedKey::Delete)
                })
                .into(),
        ])
        .cross(CrossAlign::Start)
        .into()
    })
}

fn middle(seen: &Seen, tag: &str) -> Point {
    seen.handle.window_rect(tag).expect(tag).center()
}

#[test]
fn an_active_surface_takes_the_pointer_before_the_content() {
    let seen = Seen::default();
    let mut ui = editor(&seen, 1.0, true);
    ui.click(middle(&seen, "save")).settle();
    assert_eq!(*seen.presses.borrow(), 0, "the button must not be pressed");
    let phases = seen.phases();
    assert!(phases.contains(&SurfacePhase::Down) && phases.contains(&SurfacePhase::Up));
    assert_eq!(seen.last_tags(), ["save", "page"]);

    // A field gets no focus and no text.
    ui.click(middle(&seen, "name")).type_text("x").settle();
    assert_eq!(*seen.typed.borrow(), "");
    assert!(!seen.keys.borrow().is_empty(), "the surface got the key");

    // Something that does not react to anything is found all the same.
    ui.move_to(middle(&seen, "empty"));
    assert_eq!(seen.last_tags(), ["empty", "page"]);
    let log = seen.pointer.borrow();
    assert_eq!(log.last().unwrap().hits[0].local, Point::new(60.0, 30.0));
}

#[test]
fn double_and_right_clicks_are_reported() {
    let seen = Seen::default();
    let mut ui = editor(&seen, 1.0, true);
    ui.double_click(middle(&seen, "save"));
    ui.press_button(PointerButton::Secondary)
        .release_button(PointerButton::Secondary);
    let count = |phase| seen.phases().iter().filter(|p| **p == phase).count();
    assert_eq!(count(SurfacePhase::Down), 2);
    assert_eq!(count(SurfacePhase::DoubleClick), 1);
    assert_eq!(count(SurfacePhase::ContextMenu), 1);
    ui.move_to(Point::new(790.0, 590.0));
    assert_eq!(count(SurfacePhase::Leave), 1);
}

#[test]
fn switched_off_the_content_works_and_switching_on_takes_the_focus_away() {
    let seen = Seen::default();
    let mut ui = editor(&seen, 1.5, false);
    ui.click(middle(&seen, "save")).settle();
    assert_eq!(*seen.presses.borrow(), 1, "hit where it is drawn, zoomed");
    ui.click(middle(&seen, "name")).type_text("ab").settle();
    assert_eq!(*seen.typed.borrow(), "ab");
    assert!(seen.pointer.borrow().is_empty());

    let edit = ui.require_center("Edit");
    ui.click(edit).settle();
    ui.click(middle(&seen, "name")).type_text("c").settle();
    assert_eq!(*seen.typed.borrow(), "ab");
    assert!(ui.has_label("Design surface"));
}

#[test]
fn a_screen_reader_hears_the_content_and_can_only_select_in_it() {
    let seen = Seen::default();
    let ui = editor(&seen, 1.0, true);
    let access = ui.access_tree();
    let save = access.find_label("Save").expect("the button is read out");
    assert_eq!(save.node.role, AccessRole::Button);
    assert_eq!(save.node.actions, AccessActions::CLICK);
    let name = access.find_label("Name").expect("the field is read out");
    assert_eq!(name.node.actions, AccessActions::CLICK, "no typing into it");
    let empty = access.entries().iter().find(|e| e.node.selected.is_some());
    let rect = seen.handle.window_rect("empty").unwrap();
    assert_eq!(empty.expect("the selected one says so").bounds, rect);

    // Activating it is a click, and the button does nothing of its own.
    let request = AccessActionRequest {
        target: save.id,
        action: AccessAction::Click,
        value: None,
    };
    assert!(silka::widgets::design_surface::apply_access_action(
        ui.tree(),
        &request
    ));
    assert_eq!(seen.phases(), [SurfacePhase::Down, SurfacePhase::Up]);
    assert_eq!(seen.last_tags(), ["save", "page"]);
    assert_eq!(*seen.presses.borrow(), 0);
}

#[test]
fn a_press_tells_which_part_was_hit() {
    let seen = Seen::default();
    let s = seen.clone();
    let mut ui = app("Parts").test(move |_| {
        let log = s.pointer.clone();
        let two = row([button("One"), button("Two")]).spacing(20.0);
        design_surface(design_node("both", two))
            .zoom(1.5)
            .handle(&s.handle)
            .on_pointer(move |e| log.borrow_mut().push(e.clone()))
            .into()
    });
    let two = ui.require_center("Two");
    ui.click(two);
    let log = seen.pointer.borrow();
    let down = log.iter().find(|e| e.phase == SurfacePhase::Down).unwrap();
    let part = down.part.as_ref().expect("a button was pressed");
    assert_eq!(
        (part.role, part.label.as_str()),
        (AccessRole::Button, "Two")
    );
}

#[test]
fn new_marks_leave_the_content_alone() {
    let builds = Rc::new(RefCell::new(0));
    let count = builds.clone();
    let handle = SurfaceHandle::new();
    let h = handle.clone();
    let mut ui = app("Marks").test(move |_| {
        let selection = use_signal(|| None::<ViewTag>);
        let count = count.clone();
        let content = component("content", move |_| {
            *count.borrow_mut() += 1;
            design_node("box", fixed(80.0, 40.0))
        });
        design_surface(content)
            .handle(&h)
            .marks(move || {
                SurfaceMarks::new()
                    .selection(selection.get().map(|t| selected(t).resizable(true)))
                    .band(Some(Rect::new(0.0, 0.0, 10.0, 10.0)))
            })
            .on_pointer(move |e| {
                if e.phase == SurfacePhase::Down {
                    selection.set(e.innermost().cloned());
                }
            })
            .into()
    });
    let before = ui.scene().len();
    ui.click(handle.window_rect("box").unwrap().center())
        .settle();
    assert!(ui.scene().len() >= before + 8, "handles are drawn");
    assert_eq!(*builds.borrow(), 1, "the content was built once");
}

#[test]
fn a_double_click_on_a_handle_asks_for_a_fitting_size() {
    let fits: Log<(String, ResizeHandle)> = Log::default();
    let (log, handle) = (fits.clone(), SurfaceHandle::new());
    let h = handle.clone();
    let mut ui = app("Fit").test(move |_| {
        let log = log.clone();
        design_surface(row([design_node("box", fixed(80.0, 40.0))]))
            .handle(&h)
            .selection([selected("box").resizable(true)])
            .on_resize(|_| {})
            .on_fit(move |tag, handle| log.borrow_mut().push((tag.to_string(), handle)))
            .into()
    });
    let r = handle.window_rect("box").unwrap();
    ui.double_click(Point::new(r.max_x(), r.center().y));
    assert_eq!(*fits.borrow(), [("box".to_string(), ResizeHandle::Right)]);
}

/// Takes a pinch, and a scroll with Command held.
#[derive(Clone)]
struct Zoomer(Log<&'static str>);

impl RenderNode for Zoomer {
    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let child = ctx.child(0);
        ctx.layout_child(child, constraints)
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }

    fn event(&mut self, _: &mut EventCtx<'_>, event: &Event) {
        match event {
            Event::Magnify(_) => self.0.borrow_mut().push("pinch"),
            Event::Scroll(e) if e.modifiers.contains(Modifiers::COMMAND) => {
                self.0.borrow_mut().push("command");
            }
            Event::Scroll(_) => self.0.borrow_mut().push("scroll"),
            _ => {}
        }
    }
}

impl ViewNode for Zoomer {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(self.clone())
    }

    fn update(&self, _: &mut dyn RenderNode) -> Dirty {
        Dirty::NONE
    }
}

#[test]
fn a_zoom_goes_past_content_that_scrolls() {
    let heard: Log<&'static str> = Log::default();
    let log = heard.clone();
    let mut ui = app("Zoom").test(move |_| {
        let page = design_surface(scroll_view(fixed(300.0, 4000.0)));
        Builder::new(Zoomer(log.clone())).child(page).into()
    });
    ui.move_to(Point::new(100.0, 100.0)).scroll_by(0.0, -40.0);
    assert!(heard.borrow().is_empty(), "the content scrolled");
    ui.pinch(0.1);
    ui.set_modifiers(Modifiers::COMMAND).scroll_by(0.0, 40.0);
    assert_eq!(*heard.borrow(), ["pinch", "command"]);
}

#[test]
fn a_scroll_view_moves_together_with_growing_content() {
    let handle = ScrollHandle::new();
    let (h, grow) = (handle.clone(), Rc::new(RefCell::new(None)));
    let give = grow.clone();
    let mut ui = app("Scroll").test(move |_| {
        let height = use_signal(|| 100.0);
        *give.borrow_mut() = Some(height);
        scroll_view(fixed(300.0, height.get())).handle(&h).into()
    });
    assert_eq!(handle.offset(), 0.0);
    handle.jump_to(700.0);
    grow.borrow().unwrap().set(4000.0);
    ui.frame();
    assert_eq!((handle.offset(), handle.content()), (700.0, 4000.0));
}

#[test]
fn a_part_with_its_own_theme_keeps_it_when_only_it_is_rebuilt() {
    let seen: Log<bool> = Log::default();
    let (log, poke) = (seen.clone(), Rc::new(RefCell::new(None)));
    let give = poke.clone();
    let mut ui = app("Themes").test(move |_| {
        let (log, give) = (log.clone(), give.clone());
        with_theme(Theme::cupertino(Appearance::Dark), || {
            let inner = component("inner", move |_| {
                let count = use_signal(|| 0);
                *give.borrow_mut() = Some(count);
                let _ = count.get();
                log.borrow_mut().push(active_theme().appearance.is_dark());
                fixed(10.0, 10.0).into()
            });
            column([inner]).into()
        })
    });
    poke.borrow().unwrap().set(1);
    ui.frame();
    assert_eq!(*seen.borrow(), [true, true]);
}

#[test]
fn a_line_that_does_not_fit_ends_with_an_ellipsis() {
    let words = "Quarterly report for the board of directors";
    let mut ui = app("Text").test(move |_| {
        let width = use_signal(|| 100.0);
        column([
            View::from(text(words).single_line().max_width(width.get())),
            button("Wide").on_press(move || width.set(700.0)).into(),
        ])
        .into()
    });
    let shown = |ui: &Simulator| {
        let id = ui.access_tree().find_label(words).expect("read in full").id;
        let node = ui.tree().node_ref::<TextBox>(id).unwrap();
        (node.is_shortened(), node.glyph_count())
    };
    let (cut, few) = shown(&ui);
    assert!(cut);
    ui.click_label("Wide").settle();
    let (cut, all) = shown(&ui);
    assert!(!cut && all > few);
}

#[test]
fn keys_the_surface_does_not_take_go_on() {
    let seen = Seen::default();
    let mut ui = editor(&seen, 1.0, true);
    ui.click(middle(&seen, "save"))
        .press_key(KeyCode::Named(NamedKey::Delete));
    assert!(ui.last_response().handled);
    let surface = ui.ui().router().focus().focused();
    ui.tab();
    assert_ne!(ui.ui().router().focus().focused(), surface, "Tab leaves");
}

#[test]
fn zoom_scales_positions_but_not_what_is_reported_as_local() {
    for zoom in [0.5, 1.0, 2.0] {
        let seen = Seen::default();
        let mut ui = editor(&seen, zoom, true);
        let r = seen.handle.rect("empty").unwrap();
        assert_eq!(r.size, Size::new(120.0 * zoom, 60.0 * zoom));
        ui.move_to(middle(&seen, "empty"));
        let log = seen.pointer.borrow();
        let hit = &log.last().unwrap().hits[0];
        assert_eq!(hit.tag.as_str(), "empty");
        assert!((hit.local.x - 60.0).abs() < 0.01 && (hit.local.y - 30.0).abs() < 0.01);
    }
}

#[test]
fn a_resize_handle_reports_content_units_and_escape_puts_it_back() {
    let seen = Seen::default();
    let mut ui = editor(&seen, 2.0, true);
    let r = seen.handle.window_rect("empty").unwrap();
    let corner = Point::new(r.max_x(), r.max_y());
    let to = Point::new(corner.x + 40.0, corner.y - 20.0);
    ui.drag(corner, to, 4);
    {
        let log = seen.resize.borrow();
        assert_eq!(log[0].phase, DragPhase::Start);
        let last = log.last().unwrap();
        assert_eq!(last.phase, DragPhase::End);
        assert_eq!(last.handle, ResizeHandle::BottomRight);
        assert_eq!(last.tag.as_str(), "empty");
        assert_eq!(last.delta, Point::new(20.0, -10.0));
        assert_eq!(last.to.size, Size::new(140.0, 50.0));
        assert_eq!(last.from.size, Size::new(120.0, 60.0));
    }
    assert!(!seen.phases().contains(&SurfacePhase::Down));

    ui.move_to(corner).press().move_to(to).key(NamedKey::Escape);
    let last = seen.resize.borrow().last().cloned().unwrap();
    assert_eq!((last.phase, last.to), (DragPhase::Cancel, last.from));
    let count = seen.resize.borrow().len();
    ui.move_to(corner).release();
    assert_eq!(seen.resize.borrow().len(), count, "over is over");
}

#[test]
fn insertion_follows_the_direction_of_the_container() {
    let handle = SurfaceHandle::new();
    let h = handle.clone();
    let _ui = app("Insert").test(move |_| {
        let item = |name: &str| design_node(name, fixed(50.0, 40.0));
        design_surface(
            column([
                design_node("row", row([item("a"), item("b"), item("c")]).spacing(10.0)),
                design_node("column", column([item("d"), item("e")]).spacing(10.0)),
                design_node("bare", row([fixed(200.0, 40.0)])),
            ])
            .cross(CrossAlign::Start),
        )
        .handle(&h)
        .into()
    });
    let at = |tag: &str, x: f32, y: f32| handle.insertion(tag, Point::new(x, y)).unwrap().index;
    assert_eq!(handle.axis("row"), Some(Axis::Horizontal));
    assert_eq!(at("row", 5.0, 20.0), 0);
    assert_eq!(at("row", 40.0, 20.0), 1);
    assert_eq!(at("row", 200.0, 20.0), 3);
    assert_eq!(at("column", 5.0, 41.0), 0);
    assert_eq!(at("column", 5.0, 300.0), 2);
    assert_eq!(at("bare", 5.0, 150.0), 0);
    assert_eq!(handle.axis("bare"), Some(Axis::Horizontal));
    assert_eq!(handle.insertion("unknown", Point::ZERO), None);
    let names: Vec<String> = handle
        .children("row")
        .iter()
        .map(ViewTag::to_string)
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
}

// ---------------------------------------------------------------------------
// Drag and drop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Component(String);

type Drops = Log<(DropPhase, String, Option<Insertion>)>;

/// A palette of thirty entries in a scroll view, beside a surface.
fn builder(drops: &Drops, handle: &SurfaceHandle, activated: Option<Log<String>>) -> Simulator {
    let (drops, handle) = (drops.clone(), handle.clone());
    app("Builder").test(move |_| {
        let drag = use_drag_state();
        let _unused = use_surface_handle();
        let palette = column((0..30).map(|i| {
            let name = format!("Part {i}");
            let mut source = drag_source(
                &drag,
                DragItem::new(Component(name.clone())).label(&name),
                fixed(160.0, 44.0),
            );
            if let Some(log) = activated.clone() {
                source = source.on_activate(move || log.borrow_mut().push(name.clone()));
            }
            View::from(source)
        }));
        let canvas = design_node(
            "page",
            column([
                design_node("one", fixed(200.0, 50.0)),
                design_node("two", fixed(200.0, 50.0)),
            ])
            .cross(CrossAlign::Start),
        );
        let (log, h) = (drops.clone(), handle.clone());
        let surface = design_surface(canvas)
            .handle(&handle)
            .drag_from(&drag, |e| {
                let tag = e.innermost()?;
                (tag.as_str() != "page")
                    .then(|| DragItem::new(Component(tag.to_string())).label(tag.as_str()))
            });
        let target = drop_target::<Component>(surface).on_drag(move |e| {
            let place = h.insertion("page", e.local);
            log.borrow_mut().push((e.phase, e.payload.0.clone(), place));
        });
        drag_layer(
            &drag,
            row([
                constrained(
                    BoxConstraints::tight(Size::new(200.0, 300.0)),
                    scroll_view(palette),
                ),
                constrained(BoxConstraints::tight(Size::new(400.0, 300.0)), target),
            ])
            .cross(CrossAlign::Start),
        )
    })
}

fn dropped(drops: &Drops) -> Vec<(DropPhase, String, Option<usize>)> {
    let log = drops.borrow();
    log.iter()
        .filter(|d| d.0 != DropPhase::Move)
        .map(|(p, n, i)| (*p, n.clone(), i.as_ref().map(|i| i.index)))
        .collect()
}

#[test]
fn a_part_from_a_scrolled_palette_lands_on_the_surface() {
    let (drops, handle) = (Drops::default(), SurfaceHandle::new());
    let mut ui = builder(&drops, &handle, None);
    ui.move_to(Point::new(50.0, 100.0));
    ui.scroll_by(0.0, -440.0).settle();
    let from = ui.require_center("Part 12");
    assert!(
        from.y > 0.0 && from.y < 300.0,
        "scrolled into view: {from:?}"
    );

    ui.move_to(from).press();
    ui.move_to(Point::new(from.x + 10.0, from.y)).frame();
    ui.move_to(Point::new(400.0, 60.0)).frame();
    // The preview is over the surface, outside the palette's scroll view.
    assert!(ui.has_label("Part 12"));
    ui.release().settle();
    assert_eq!(
        dropped(&drops),
        [
            (DropPhase::Enter, "Part 12".to_string(), Some(1)),
            (DropPhase::Drop, "Part 12".to_string(), Some(1)),
        ]
    );
}

#[test]
fn leaving_and_escape_are_told_to_the_target() {
    let (drops, handle) = (Drops::default(), SurfaceHandle::new());
    let mut ui = builder(&drops, &handle, None);
    let from = ui.require_center("Part 1");
    let over = Point::new(400.0, 100.0);
    ui.move_to(from).press().move_to(over).move_to(from);
    ui.move_to(over).key(NamedKey::Escape);
    ui.move_to(Point::new(410.0, 100.0)).release().settle();
    let phases: Vec<DropPhase> = dropped(&drops).iter().map(|d| d.0).collect();
    use DropPhase::{Enter, Leave};
    assert_eq!(phases, [Enter, Leave, Enter, Leave]);
}

#[test]
fn a_component_can_be_dragged_off_the_surface_onto_itself() {
    let (drops, handle) = (Drops::default(), SurfaceHandle::new());
    let mut ui = builder(&drops, &handle, None);
    let from = handle.window_rect("two").unwrap().center();
    ui.drag(from, Point::new(from.x, 5.0), 5).settle();
    assert_eq!(
        dropped(&drops).last(),
        Some(&(DropPhase::Drop, "two".to_string(), Some(0)))
    );
}

#[test]
fn the_keyboard_can_carry_an_item_too() {
    let (drops, handle) = (Drops::default(), SurfaceHandle::new());
    let mut ui = builder(&drops, &handle, None);
    ui.tab().tab().key(NamedKey::Space).frame();
    assert_eq!(dropped(&drops).len(), 1, "picked up over the first target");
    for _ in 0..9 {
        ui.key(NamedKey::ArrowUp);
    }
    ui.key(NamedKey::Enter).settle();
    let (phase, name, index) = dropped(&drops).last().cloned().unwrap();
    assert_eq!((phase, index), (DropPhase::Drop, Some(0)));
    assert!(name.starts_with("Part"), "{name}");

    ui.key(NamedKey::Space).key(NamedKey::Escape).settle();
    assert_eq!(dropped(&drops).last().unwrap().0, DropPhase::Leave);
}

#[test]
fn an_application_can_give_the_keyboard_its_own_way() {
    let activated = Log::<String>::default();
    let (drops, handle) = (Drops::default(), SurfaceHandle::new());
    let mut ui = builder(&drops, &handle, Some(activated.clone()));
    let at = ui.require_center("Part 2");
    ui.click(at).key(NamedKey::Enter);
    assert_eq!(*activated.borrow(), ["Part 2"]);
    ui.wait(std::time::Duration::from_secs(1)).double_click(at);
    assert_eq!(*activated.borrow(), ["Part 2", "Part 2"]);
    assert!(drops.borrow().is_empty());
}

#[test]
fn nothing_moves_when_nothing_is_dragged() {
    let (drops, handle) = (Drops::default(), SurfaceHandle::new());
    let mut ui = builder(&drops, &handle, None);
    ui.drag(Point::new(50.0, 20.0), Point::new(400.0, 60.0), 4)
        .settle();
    assert!(ui.ui().is_idle() && !ui.ui().is_animating());
    let report = ui.frame();
    assert_eq!((report.rebuilt, report.relayouts), (0, 0));
}

#[test]
fn a_source_that_disappears_takes_its_drag_along() {
    let drops = Log::<DropPhase>::default();
    let log = drops.clone();
    let mut ui = app("Gone").test(move |_| {
        let drag = use_drag_state();
        let dragging = drag.is_dragging();
        let log = log.clone();
        let source = View::from(drag_source(&drag, DragItem::new(7u8), fixed(60.0, 44.0)));
        let target = drop_target::<u8>(fixed(100.0, 100.0))
            .on_drag(move |e| log.borrow_mut().push(e.phase))
            .into();
        // As a list does that is rebuilt while something from it is held.
        let first = if dragging { div().into() } else { source };
        drag_layer(&drag, column([target, first]).cross(CrossAlign::Start))
    });
    ui.move_to(Point::new(10.0, 110.0)).press();
    ui.move_to(Point::new(10.0, 50.0)).settle();
    assert_eq!(*drops.borrow(), [DropPhase::Enter, DropPhase::Leave]);
}

#[test]
fn leaving_the_page_in_the_middle_of_a_drag_is_safe() {
    let mut ui = app("Leave")
        .provide(DragState::new)
        .provide(|rt| rt.signal(true))
        .test(|cx| {
            let drag: DragState = cx.expect_env();
            let shown: Signal<bool> = cx.expect_env();
            let state = drag.clone();
            let page = move |_: &BuildCtx| {
                let over = use_signal(|| false);
                column([
                    View::from(drag_source(&state, DragItem::new(7u8), fixed(60.0, 44.0))),
                    drop_target::<u8>(fixed(100.0, 100.0))
                        .on_drag(move |e| over.set(e.phase != DropPhase::Leave))
                        .into(),
                ])
                .cross(CrossAlign::Start)
                .into()
            };
            let content = if shown.get() {
                component("page", page)
            } else {
                text("Elsewhere").into()
            };
            drag_layer(&drag, content)
        });
    ui.move_to(Point::new(10.0, 10.0)).press();
    ui.move_to(Point::new(10.0, 80.0)).frame();
    let drag: DragState = ui.ui().env().unwrap();
    assert!(drag.item().is_some());
    ui.ui().env::<Signal<bool>>().unwrap().set(false);
    ui.settle();
    assert!(ui.has_label("Elsewhere") && drag.item().is_none());

    // And closing the window with something in the hand.
    ui.ui().env::<Signal<bool>>().unwrap().set(true);
    ui.settle();
    ui.release().move_to(Point::new(10.0, 10.0)).press();
    ui.move_to(Point::new(10.0, 80.0)).frame();
    drop(ui);
}
