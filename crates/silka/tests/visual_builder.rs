//! A small visual builder, used the way its user would: a palette in a scrolled
//! sidebar, and a page with containers inside containers on a design surface.
//!
//! `SILKA_BUILDER_SHOTS=<folder>` also writes pictures of it there, in both
//! presets, light and dark.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use silka::core::input::{KeyCode, KeyEvent, NamedKey};
use silka::core::tree::{Axis, Track};
use silka::core::view::fixed;
use silka::paint::{Insets, Point, Rect, Size};
use silka::prelude::*;
use silka::testing::{png, Headless, Simulator};
use silka::widgets::{
    active_fonts, active_images, DragState, SurfaceHandle, SurfacePointer, SurfaceResize,
};

#[derive(Debug, Clone, PartialEq)]
struct Part {
    id: String,
    kind: &'static str,
    width: Option<f32>,
    children: Vec<Part>,
}

fn part(id: &str, kind: &'static str) -> Part {
    group(id, kind, [])
}

fn group(id: &str, kind: &'static str, children: impl IntoIterator<Item = Part>) -> Part {
    Part {
        id: id.into(),
        kind,
        width: None,
        children: children.into_iter().collect(),
    }
}

const CONTAINERS: [&str; 6] = ["page", "row", "column", "grid", "card", "scroll"];

impl Part {
    fn find(&self, id: &str) -> Option<&Part> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(id))
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut Part> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find_mut(id))
    }

    fn remove(&mut self, id: &str) -> Option<(String, usize, Part)> {
        if let Some(i) = self.children.iter().position(|c| c.id == id) {
            return Some((self.id.clone(), i, self.children.remove(i)));
        }
        self.children.iter_mut().find_map(|c| c.remove(id))
    }

    fn insert(&mut self, at: &Insertion, part: Part) {
        let parent = self.find_mut(at.parent.as_str()).expect("a known parent");
        parent.children.insert(at.index, part);
    }

    fn ids(&self) -> Vec<&str> {
        self.children.iter().map(|c| c.id.as_str()).collect()
    }

    fn view(&self, bench: &Bench) -> View {
        let children = || self.children.iter().map(|c| c.view(bench));
        let view: View = match self.kind {
            "page" => column(children())
                .spacing(12.0)
                .cross(CrossAlign::Start)
                .padding(Insets::all(16.0))
                .into(),
            "row" => row(children()).spacing(8.0).into(),
            "column" => column(children()).spacing(8.0).into(),
            "grid" => grid(children())
                .cols([Track::fr(1.0), Track::fr(1.0)])
                .gap(8.0, 8.0)
                .into(),
            "card" => card_padded(children()).into(),
            "scroll" => constrained(
                BoxConstraints::tight(Size::new(240.0, 90.0)),
                scroll_view(column(children()).spacing(4.0)),
            )
            .into(),
            "heading" => text("Customers")
                .text_2xl()
                .font_semibold()
                .text_color(ColorToken::Label)
                .into(),
            "text" => text(format!("Line {}", self.id))
                .text_color(ColorToken::Label)
                .into(),
            "button" => {
                let log = bench.leaks.clone();
                button(format!("Do {}", self.id))
                    .on_press(move || log.borrow_mut().push("press".into()))
                    .into()
            }
            "field" => {
                let log = bench.leaks.clone();
                let field = text_field("")
                    .label("Name")
                    .placeholder("Name")
                    .on_change(move |t| log.borrow_mut().push(t.into()));
                match self.width {
                    Some(_) => field.into(),
                    None => constrained(BoxConstraints::width(180.0), field).into(),
                }
            }
            "table" => {
                let names = ["Ana", "Budi", "Citra"];
                constrained(
                    BoxConstraints::tight(Size::new(300.0, 150.0)),
                    component("table", move |_| {
                        let state = use_table_state();
                        table(state, vec![col("Name"), col("City")], 3, move |r, c| {
                            text(if c == 0 { names[r] } else { "Bandung" })
                                .text_color(ColorToken::Label)
                                .into()
                        })
                        .into()
                    }),
                )
                .into()
            }
            "chart" => constrained(
                BoxConstraints::tight(Size::new(300.0, 150.0)),
                bar_chart([("Q1", 3.0), ("Q2", 5.0), ("Q3", 4.0)])
                    .x_label(|d| d.0.to_string())
                    .y_named("Sales", |d| d.1),
            )
            .into(),
            other => unreachable!("no part of kind {other}"),
        };
        let view = match self.width {
            Some(w) => constrained(BoxConstraints::new(w, w, 0.0, f32::INFINITY), view).into(),
            None => view,
        };
        design_node(&self.id, view)
    }
}

#[derive(Debug, Clone)]
enum Carried {
    New(&'static str),
    Existing(ViewTag),
}

#[derive(Clone)]
struct Bench {
    page: Signal<Part>,
    selection: Signal<Vec<ViewTag>>,
    target: Signal<Option<Insertion>>,
    zoom: Signal<f32>,
    active: Signal<bool>,
    drag: DragState,
    handle: SurfaceHandle,
    /// What the content heard although it is being edited; stays empty.
    leaks: Rc<RefCell<Vec<String>>>,
    pointer: Rc<RefCell<Vec<SurfacePointer>>>,
    resizes: Rc<RefCell<Vec<SurfaceResize>>>,
}

impl Bench {
    fn aim(&self, what: &Carried, at: Point) -> Option<Insertion> {
        let moving = match what {
            Carried::Existing(tag) => Some(tag),
            Carried::New(_) => None,
        };
        let page = self.page.peek();
        self.handle.place(at, moving, |tag| {
            page.find(tag.as_str())
                .is_some_and(|p| CONTAINERS.contains(&p.kind))
        })
    }

    fn put(&self, what: &Carried, at: Insertion) {
        self.page.update(|page| match what {
            Carried::New(kind) => page.insert(&at, part("new", kind)),
            Carried::Existing(id) => {
                let (parent, was, part) = page.remove(id.as_str()).expect("a known part");
                let mut at = at;
                if at.parent.as_str() == parent && was < at.index {
                    at.index -= 1;
                }
                page.insert(&at, part);
            }
        });
    }

    fn rect(&self, tag: &str) -> Rect {
        self.handle.window_rect(tag).expect(tag)
    }
}

fn sample() -> Part {
    group(
        "page",
        "page",
        [
            part("title", "heading"),
            group(
                "row",
                "row",
                [
                    part("name", "field"),
                    group(
                        "card",
                        "card",
                        [
                            part("one", "text"),
                            part("two", "text"),
                            part("ok", "button"),
                        ],
                    ),
                ],
            ),
            group(
                "grid",
                "grid",
                [
                    part("g1", "text"),
                    part("g2", "button"),
                    part("g3", "text"),
                    part("g4", "text"),
                ],
            ),
            group(
                "scroll",
                "scroll",
                ["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"].map(|id| part(id, "text")),
            ),
            part("table", "table"),
            part("chart", "chart"),
        ],
    )
}

fn builder_view(cx: &BuildCtx) -> View {
    let b: Bench = cx.expect_env();
    let palette = scroll_view(
        column((0..20).map(|i| {
            let kind = ["button", "text", "field", "card"][i % 4];
            let entry = div()
                .p(SpaceToken::S3)
                .bg(ColorToken::Surface)
                .rounded(RadiusToken::Md)
                .child(text(format!("{kind} {i}")).text_color(ColorToken::Label));
            drag_source(
                &b.drag,
                DragItem::new(Carried::New(kind)).label(format!("{kind} {i}")),
                entry,
            )
            .key(i)
        }))
        .spacing(8.0)
        .padding(Insets::all(8.0)),
    );

    let (b1, b2, b3, b4) = (b.clone(), b.clone(), b.clone(), b.clone());
    let surface = design_surface(b.page.get().view(&b))
        .active(b.active.get())
        .handle(&b.handle)
        .zoom(b.zoom.get())
        .content_constraints(BoxConstraints::new(520.0, 520.0, 400.0, f32::INFINITY))
        .selection(b.selection.get().into_iter().map(|t| {
            let name = t.to_string();
            selected(t).name(name).resizable(true)
        }))
        .highlighted(b.target.get().map(|t| t.parent))
        .insertion(b.target.get())
        .on_pointer(move |p| {
            b1.pointer.borrow_mut().push(p.clone());
            if p.phase == SurfacePhase::Down {
                b1.selection
                    .set(p.innermost().cloned().into_iter().collect());
            }
        })
        .on_resize(move |r| {
            b2.resizes.borrow_mut().push(r.clone());
            b2.page.update(|p| {
                p.find_mut(r.tag.as_str()).expect("a known part").width = Some(r.to.size.width);
            });
        })
        .drag_from(&b.drag, |p| {
            let tag = p.innermost().filter(|t| t.as_str() != "page")?.clone();
            let label = tag.to_string();
            Some(DragItem::new(Carried::Existing(tag)).label(label))
        });
    let canvas = drop_target::<Carried>(surface).on_drag(move |e| match e.phase {
        DropPhase::Enter | DropPhase::Move => {
            b3.target.set_if_changed(b3.aim(&e.payload, e.local));
        }
        DropPhase::Leave => b3.target.set(None),
        DropPhase::Drop => {
            b3.target.set(None);
            if let Some(at) = b3.aim(&e.payload, e.local) {
                b3.put(&e.payload, at);
            }
        }
    });
    let sheet = div().bg(ColorToken::Surface).child(canvas);
    drag_layer(
        &b4.drag,
        row([
            View::from(constrained(
                BoxConstraints::tight(Size::new(180.0, 600.0)),
                palette,
            )),
            expanded(scroll_view(scroll_view(sheet).horizontal()).label("Canvas")).into(),
        ]),
    )
}

fn bench_in(preset: Preset, appearance: Appearance) -> (Simulator, Bench) {
    let ui = app("Builder")
        .preset(preset)
        .appearance(appearance)
        .size(800.0, 600.0)
        .provide(|rt| Bench {
            page: rt.signal(sample()),
            selection: rt.signal(Vec::new()),
            target: rt.signal(None),
            zoom: rt.signal(1.0),
            active: rt.signal(true),
            drag: DragState::new(rt),
            handle: SurfaceHandle::new(),
            leaks: Rc::default(),
            pointer: Rc::default(),
            resizes: Rc::default(),
        })
        .test(builder_view);
    let mut ui = ui.size(800.0, 600.0);
    ui.settle();
    let bench: Bench = ui.ui().env().unwrap();
    (ui, bench)
}

fn bench() -> (Simulator, Bench) {
    bench_in(Preset::Cupertino, Appearance::Light)
}

fn assert_quiet(ui: &mut Simulator) {
    ui.settle();
    assert!(ui.ui().is_idle() && !ui.ui().is_animating());
    let report = ui.frame();
    assert_eq!((report.rebuilt, report.relayouts), (0, 0));
}

#[test]
fn every_rectangle_is_where_the_part_is_drawn() {
    let (mut ui, b) = bench();
    for (zoom, scrolled) in [(0.5, 0.0), (1.0, 0.0), (2.0, 0.0), (1.0, -50.0)] {
        b.zoom.set(zoom);
        ui.settle();
        // First inside the page, then the page itself.
        ui.move_to(b.rect("s0").center());
        ui.scroll_by(0.0, scrolled).settle();
        ui.move_to(b.rect("title").center());
        ui.scroll_by(0.0, scrolled).settle();
        let page = b.page.peek();
        let mut ids = vec![page];
        while let Some(p) = ids.pop() {
            let tree = ui.tree();
            let node = tree.find_tag(&p.id.as_str().into()).unwrap();
            assert_eq!(b.rect(&p.id), tree.bounds(node), "{} at {zoom}", p.id);
            ids.extend(p.children);
        }
    }
}

/// The direction of a container is its own, not that of what it stands in.
#[test]
fn a_container_does_not_take_the_direction_of_its_parent() {
    let (_ui, b) = bench();
    for (tag, axis) in [
        ("page", Axis::Vertical),
        ("row", Axis::Horizontal),
        ("card", Axis::Vertical),
        ("grid", Axis::Horizontal),
        ("scroll", Axis::Vertical),
    ] {
        assert_eq!(b.handle.axis(tag), Some(axis), "{tag}");
    }
}

/// Nothing but the place along the column counts, however narrow a part is.
#[test]
fn beside_a_narrow_part_the_height_decides() {
    let (_ui, b) = bench();
    let title = b.handle.rect("title").unwrap();
    let beside = |y: f32| Point::new(500.0, y);
    let index = |p| b.handle.insertion("page", p).unwrap().index;
    assert_eq!(index(beside(title.min_y() + 2.0)), 0);
    assert_eq!(index(beside(title.max_y() - 2.0)), 1);

    // The cells of a grid, line by line, the last one short of its row.
    let g = |id: &str| b.handle.rect(id).unwrap();
    let cell = |id: &str| b.handle.insertion("grid", g(id).center()).unwrap().index;
    assert!([0, 1].contains(&cell("g1")));
    let after = |id: &str| {
        let at = Point::new(g(id).max_x() + 1.0, g(id).center().y);
        b.handle.insertion("grid", at).unwrap().index
    };
    assert_eq!((after("g1"), after("g2")), (1, 2));
    assert_eq!((after("g3"), after("g4")), (3, 4));
}

#[test]
fn a_new_part_from_the_scrolled_palette_goes_into_a_nested_card() {
    for preset in Preset::ALL {
        for appearance in [Appearance::Light, Appearance::Dark] {
            drop_into_the_card(bench_in(preset, appearance));
        }
    }
}

fn drop_into_the_card((mut ui, b): (Simulator, Bench)) {
    ui.move_to(Point::new(60.0, 300.0)).scroll_by(0.0, -300.0);
    ui.settle();
    let from = ui.require_center("button 12");
    let two = b.rect("two");
    ui.move_to(from).press();
    ui.move_to(Point::new(from.x + 30.0, from.y)).frame();
    ui.move_to(Point::new(two.center().x, two.min_y() + 1.0))
        .frame();
    assert_eq!(
        b.target.peek(),
        Some(Insertion {
            parent: "card".into(),
            index: 1
        })
    );
    ui.release().settle();
    assert_eq!(
        b.page.peek().find("card").unwrap().ids(),
        ["one", "new", "two", "ok"]
    );
    assert_eq!(b.target.peek(), None);
    assert!(b.leaks.borrow().is_empty());
    assert_quiet(&mut ui);
}

#[test]
fn parts_move_within_and_between_containers_but_never_into_themselves() {
    for preset in Preset::ALL {
        move_parts(bench_in(preset, Appearance::Light));
    }
}

fn move_parts((mut ui, b): (Simulator, Bench)) {
    let (ok, one) = (b.rect("ok"), b.rect("one"));
    ui.drag(
        ok.center(),
        Point::new(one.center().x, one.min_y() + 1.0),
        6,
    )
    .settle();
    assert_eq!(
        b.page.peek().find("card").unwrap().ids(),
        ["ok", "one", "two"]
    );

    // The card over its own content goes nowhere: it stays in its row.
    let card = b.rect("card");
    let edge = Point::new(card.min_x() + 3.0, card.center().y);
    ui.drag(edge, b.rect("two").center(), 6).settle();
    assert_eq!(b.page.peek().find("row").unwrap().ids(), ["name", "card"]);
    assert_eq!(
        b.page.peek().find("card").unwrap().ids(),
        ["ok", "one", "two"]
    );

    // Out of the card, between two parts of the page.
    let grid = b.rect("grid");
    ui.drag(
        b.rect("ok").center(),
        Point::new(grid.center().x, grid.min_y() - 6.0),
        6,
    )
    .settle();
    let page = b.page.peek();
    assert_eq!(&page.ids()[..4], ["title", "row", "ok", "grid"]);
    assert!(b.leaks.borrow().is_empty());
    assert_quiet(&mut ui);
}

/// A container that fills its parent must leave a way in beside it.
#[test]
fn the_edge_of_a_container_belongs_to_the_one_around_it() {
    let (_ui, b) = bench();
    let grid = b.handle.rect("grid").unwrap();
    let new = Carried::New("text");
    let at = |y: f32| b.aim(&new, Point::new(grid.center().x, y)).unwrap();
    assert_eq!(at(grid.min_y() + 2.0).parent.as_str(), "page");
    assert_eq!(at(grid.min_y() + 2.0).index, 2);
    assert_eq!(at(grid.max_y() - 2.0).index, 3);
    assert_eq!(at(grid.center().y).parent.as_str(), "grid");
}

#[test]
fn resizing_a_nested_part_at_two_hundred_percent() {
    let (mut ui, b) = bench();
    b.zoom.set(2.0);
    b.selection.set(vec!["name".into()]);
    ui.settle();
    let r = b.rect("name");
    let right = Point::new(r.max_x(), r.center().y);
    ui.drag(right, Point::new(right.x + 40.0, right.y), 5)
        .settle();
    assert_eq!(b.page.peek().find("name").unwrap().width, Some(200.0));
    assert!((b.rect("name").size.width - 400.0).abs() < 0.5);
    assert_quiet(&mut ui);
}

/// What is scrolled away can neither be seen, nor hit, nor taken by a handle.
#[test]
fn decorations_stop_at_the_scroll_view_they_are_in() {
    let (mut ui, b) = bench();
    let s1 = b.rect("s1");
    ui.move_to(s1.center()).scroll_by(0.0, -60.0).settle();
    assert!(b.rect("s1").min_y() < b.rect("scroll").min_y());
    b.selection.set(vec!["s1".into()]);
    ui.settle();
    let r = b.rect("s1");
    let corner = Point::new(r.max_x(), r.max_y());
    b.resizes.borrow_mut().clear();
    ui.drag(corner, Point::new(corner.x + 30.0, corner.y), 4);
    assert!(b.resizes.borrow().is_empty(), "nothing to take hold of");
}

#[test]
fn scrolling_with_a_still_pointer_moves_the_target_along() {
    let (mut ui, b) = bench();
    let from = ui.require_center("text 1");
    let over = b.rect("scroll").center();
    ui.move_to(from).press().move_to(over).frame();
    let before = b.target.peek().unwrap();
    assert_eq!(before.parent.as_str(), "scroll");
    ui.scroll_by(0.0, -60.0).settle();
    let after = b.target.peek().unwrap();
    assert!(after.index > before.index, "{before:?} -> {after:?}");
    ui.release().settle();
    assert_eq!(
        b.page.peek().find("scroll").unwrap().ids()[after.index],
        "new"
    );
    assert_quiet(&mut ui);
}

#[test]
fn a_rebuild_in_the_middle_of_a_drag_changes_nothing() {
    let (mut ui, b) = bench();
    let from = ui.require_center("text 1");
    ui.move_to(from)
        .press()
        .move_to(b.rect("two").center())
        .frame();
    assert!(b.drag.is_dragging());
    b.page.update(|p| {
        p.remove("one");
    });
    ui.settle();
    assert!(b.drag.is_dragging());
    let two = b.rect("two");
    ui.move_to(Point::new(two.center().x, two.max_y() - 1.0));
    ui.release().settle();
    assert_eq!(
        b.page.peek().find("card").unwrap().ids(),
        ["two", "new", "ok"]
    );
}

#[test]
fn escape_and_switching_off_leave_nothing_behind() {
    let (mut ui, b) = bench();
    let ok = b.rect("ok").center();
    let before = b.page.peek();
    ui.move_to(ok)
        .press()
        .move_to(b.rect("g1").center())
        .frame();
    assert!(b.target.peek().is_some());
    ui.key(NamedKey::Escape).settle();
    assert!(b.target.peek().is_none() && !b.drag.is_dragging());
    ui.release().settle();
    assert_eq!(b.page.peek(), before);

    ui.move_to(ok)
        .press()
        .move_to(b.rect("g1").center())
        .frame();
    b.active.set(false);
    ui.settle();
    assert!(!b.drag.is_dragging() && b.target.peek().is_none());
    ui.release().settle();
    ui.click(b.rect("ok").center()).settle();
    assert_eq!(*b.leaks.borrow(), ["press"], "in use it is a button again");
    assert_quiet(&mut ui);
}

#[test]
fn hovering_does_not_keep_the_application_awake() {
    let (mut ui, b) = bench();
    for tag in ["ok", "name", "table", "chart", "s1"] {
        ui.move_to(b.rect(tag).center());
        assert_quiet(&mut ui);
    }
    ui.click(b.rect("chart").center());
    assert_quiet(&mut ui);
}

/// The nearer the pointer is to the edge, the more of the page comes into view.
#[test]
fn a_drag_held_at_the_edge_scrolls_the_canvas() {
    let (mut ui, b) = bench();
    let from = ui.require_center("text 1");
    ui.move_to(from).press();
    ui.move_to(Point::new(from.x, 592.0)).advance(30);
    assert!(ui.center_of("text 1").is_some(), "the palette stays put");
    ui.move_to(Point::new(400.0, 592.0)).advance(400);
    let chart = b.rect("chart");
    assert!(chart.max_y() < 600.0, "{chart:?}");
    ui.key(NamedKey::Escape);
    assert_quiet(&mut ui);
}

/// A held key repeats, and must not let go what it has just picked up.
#[test]
fn holding_the_space_bar_picks_up_once() {
    let (mut ui, b) = bench();
    let from = ui.require_center("text 1");
    ui.click(from);
    let mut space = KeyEvent::pressed(KeyCode::Named(NamedKey::Space), Duration::ZERO);
    let mut press = |ui: &mut Simulator| {
        ui.ui_mut()
            .dispatch(&silka::core::input::Event::Key(space.clone()));
        space.repeat = true;
    };
    press(&mut ui);
    press(&mut ui);
    ui.frame();
    assert!(b.drag.is_dragging());
}

#[test]
fn a_target_that_goes_away_in_the_middle_of_a_drag_is_forgotten() {
    let mut ui = app("Pages")
        .provide(DragState::new)
        .provide(|rt| rt.signal(1u32))
        .test(|cx| {
            let drag: DragState = cx.expect_env();
            let page: Signal<u32> = cx.expect_env();
            let target = component(format!("page {}", page.get()), |_| {
                let over = use_signal(|| 0);
                drop_target::<u8>(fixed(100.0, 100.0))
                    .on_drag(move |_| over.update(|n| *n += 1))
                    .into()
            });
            let source = drag_source(&drag, DragItem::new(7u8), fixed(60.0, 44.0));
            drag_layer(
                &drag,
                column([View::from(source), target]).cross(CrossAlign::Start),
            )
        });
    let page: Signal<u32> = ui.ui().env().unwrap();
    let drag: DragState = ui.ui().env().unwrap();
    ui.move_to(Point::new(10.0, 10.0)).press();
    ui.move_to(Point::new(10.0, 80.0)).frame();
    page.set(2);
    ui.settle();
    assert!(drag.is_dragging());
    ui.move_to(Point::new(300.0, 300.0));
    ui.move_to(Point::new(10.0, 80.0)).frame();
    page.set(3);
    ui.frame();
    ui.key(NamedKey::Escape).release().settle();
    assert!(!drag.is_dragging());
}

#[test]
fn a_target_may_call_the_drag_off() {
    let phases = Rc::new(RefCell::new(Vec::new()));
    let log = phases.clone();
    let mut ui = app("Refuse").provide(DragState::new).test(move |cx| {
        let drag: DragState = cx.expect_env();
        let (d, log) = (drag.clone(), log.clone());
        let target = drop_target::<u8>(fixed(100.0, 100.0)).on_drag(move |e| {
            log.borrow_mut().push(e.phase);
            if e.phase == DropPhase::Enter {
                d.cancel();
            }
        });
        let source = drag_source(&drag, DragItem::new(7u8), fixed(60.0, 44.0));
        drag_layer(
            &drag,
            column([View::from(source), target.into()]).cross(CrossAlign::Start),
        )
    });
    let drag: DragState = ui.ui().env().unwrap();
    ui.drag(Point::new(10.0, 10.0), Point::new(10.0, 80.0), 5)
        .settle();
    assert!(!drag.is_dragging());
    assert_eq!(*phases.borrow(), [DropPhase::Enter, DropPhase::Leave]);
}

#[test]
fn pictures_of_the_builder() {
    let Some(folder) = std::env::var_os("SILKA_BUILDER_SHOTS") else {
        return;
    };
    let mut gpu = Headless::try_new().expect("a graphics adapter for the pictures");
    active_fonts().set_scale_factor(2.0);
    active_images().set_scale_factor(2.0);
    for (preset, appearance, name) in [
        (Preset::Cupertino, Appearance::Light, "cupertino-light"),
        (Preset::Cupertino, Appearance::Dark, "cupertino-dark"),
        (Preset::Tailwind, Appearance::Light, "tailwind-light"),
        (Preset::Tailwind, Appearance::Dark, "tailwind-dark"),
    ] {
        for zoom in [0.5, 1.0, 1.5, 2.0] {
            let (ui, b) = bench_in(preset, appearance);
            let mut ui = ui.scale(2.0);
            b.zoom.set(zoom);
            b.selection.set(vec!["ok".into(), "s1".into()]);
            ui.settle();
            // Half of the second one is scrolled away.
            ui.move_to(b.rect("s1").center());
            ui.scroll_by(0.0, -30.0).settle();
            let from = ui.require_center("text 1");
            let two = b.rect("two");
            ui.move_to(from).press();
            ui.move_to(Point::new(two.min_x() + 5.0, two.max_y() - 1.0));
            ui.settle();
            let shot = active_fonts().with(|fonts| {
                active_images().with(|images| {
                    gpu.capture_with_sources(
                        ui.scene(),
                        Size::new(800.0, 600.0),
                        2.0,
                        fonts,
                        images,
                    )
                })
            });
            let file = format!("builder-{name}-{}.png", (zoom * 100.0) as u32);
            std::fs::write(std::path::Path::new(&folder).join(file), png::encode(&shot)).unwrap();
        }
        // Every component at 75 %, some of them selected.
        let size = Size::new(800.0, 1100.0);
        let ui = app("Catalog")
            .preset(preset)
            .appearance(appearance)
            .test(|_| {
                let mut columns = [Vec::new(), Vec::new()];
                for (i, (tag, view)) in catalog().into_iter().enumerate() {
                    columns[usize::from(i > 26)].push(design_node(tag, view));
                }
                let page = row(columns
                    .map(|c| constrained(BoxConstraints::width(480.0), column(c).spacing(8.0))))
                .spacing(24.0)
                .padding(Insets::all(12.0));
                design_surface(page)
                    .zoom(0.75)
                    .selection(["alert", "stat", "table"].map(|t| selected(t).name(t)))
                    .into()
            });
        let mut ui = ui.size(size.width, size.height).scale(2.0);
        ui.advance(240);
        let shot = active_fonts().with(|fonts| {
            active_images()
                .with(|images| gpu.capture_with_sources(ui.scene(), size, 2.0, fonts, images))
        });
        let file = format!("catalog-{name}.png");
        std::fs::write(std::path::Path::new(&folder).join(file), png::encode(&shot)).unwrap();
    }
}

/// One of every component a builder offers, by the constructors in the prelude
/// unless a path is given.
fn catalog() -> Vec<(&'static str, View)> {
    use silka::widgets::menu::item;
    let label = |s: &str| View::from(text(s).text_color(ColorToken::Label));
    let sized = |w: f32, h: f32, view: View| -> View {
        constrained(BoxConstraints::tight(Size::new(w, h)), view).into()
    };
    let picture = active_images()
        .insert_rgba(2, 2, &[200, 60, 60, 255].repeat(4))
        .expect("room in the atlas");
    let choice = use_signal(silka::widgets::SelectState::default);
    let choice = select(["Small", "Large"]).label("Size").bind(choice);
    let combo = use_signal(MenuState::new);
    let combo = combo_box("Ban")
        .key("city")
        .label("City")
        .suggestions(["Bandung", "Banten"])
        .bind(combo);
    let actions = use_signal(MenuState::new);
    let actions = menu([item("edit", "Edit"), item("delete", "Delete")]).bind(actions);
    let date = date_picker(silka::widgets::DatePickerState::default())
        .label("Birthday")
        .on_intent(|_| {});
    let sales = || [("Q1", 3.0), ("Q2", 5.0), ("Q3", 4.0)];
    let rows = use_table_state();
    let lines = use_list_state();
    vec![
        ("row", row([label("a"), label("b")]).into()),
        ("column", column([label("a"), label("b")]).into()),
        (
            "grid",
            grid([label("a"), label("b")])
                .cols([Track::fr(1.0), Track::fr(1.0)])
                .into(),
        ),
        ("card", card_padded([label("a")]).into()),
        (
            "split",
            sized(
                300.0,
                80.0,
                split_view(label("a"), label("b"))
                    .fraction(0.4)
                    .on_resize(|_| {})
                    .into(),
            ),
        ),
        (
            "tabs",
            tabs([tab("First"), tab("Second")])
                .selected(0)
                .on_select(|_| {})
                .into(),
        ),
        ("scroll", sized(200.0, 60.0, scroll_view(label("a")).into())),
        ("divider", divider().into()),
        ("spacer", spacer().into()),
        (
            "heading",
            text("Title")
                .text_2xl()
                .font_semibold()
                .text_color(ColorToken::Label)
                .into(),
        ),
        ("text", label("Text")),
        ("badge", badge("New").tone(BadgeTone::Success).into()),
        ("icon", icon(IconName::Star).label("Star").into()),
        (
            "image",
            image(picture).size(40.0, 40.0).label("Picture").into(),
        ),
        (
            "link",
            button_variant("Website", ButtonVariant::Link)
                .on_press(|| {})
                .into(),
        ),
        ("button", button("Save").on_press(|| {}).into()),
        (
            "icon_button",
            icon_button(IconName::Trash, "Delete")
                .on_press(|| {})
                .into(),
        ),
        ("text_field", text_field("Ana").label("Name").into()),
        ("text_area", sized(300.0, 90.0, text_area("Notes").into())),
        ("number_field", number_field("3").label("Count").into()),
        ("checkbox", checkbox("Agree").checked(true).into()),
        ("switch", switch("On").on(true).into()),
        (
            "radio",
            radio_group(["Yes", "No"])
                .selected(Some(0))
                .on_select(|_| {})
                .into(),
        ),
        ("select", choice.trigger()),
        ("combo_box", combo.field()),
        ("slider", slider(0.4).label("Volume").into()),
        ("date_picker", date.field()),
        (
            "file_picker",
            file_field("").label("File").on_browse(|| {}).into(),
        ),
        (
            "table",
            sized(
                300.0,
                140.0,
                table(rows, vec![col("Name"), col("City")], 2, move |r, c| {
                    text(format!("{r}/{c}"))
                        .text_color(ColorToken::Label)
                        .into()
                })
                .into(),
            ),
        ),
        (
            "list",
            sized(
                300.0,
                100.0,
                list(lines, 5, move |i| {
                    text(format!("Item {i}"))
                        .text_color(ColorToken::Label)
                        .into()
                })
                .into(),
            ),
        ),
        (
            "line_chart",
            sized(
                300.0,
                120.0,
                line_chart(sales())
                    .category()
                    .x_label(|d| d.0.to_string())
                    .y_named("Sales", |d| d.1)
                    .into(),
            ),
        ),
        (
            "bar_chart",
            sized(
                300.0,
                120.0,
                bar_chart(sales())
                    .x_label(|d| d.0.to_string())
                    .y_named("Sales", |d| d.1)
                    .into(),
            ),
        ),
        (
            "pie_chart",
            sized(
                300.0,
                140.0,
                pie_chart(sales())
                    .x_label(|d| d.0.to_string())
                    .y_named("Sales", |d| d.1)
                    .legend(true)
                    .into(),
            ),
        ),
        ("gauge", sized(160.0, 120.0, gauge_chart(60.0).into())),
        (
            "stat",
            stat("Revenue", "Rp 12 M")
                .change(Trend::Up, "8%")
                .caption("this month")
                .into(),
        ),
        ("progress", progress_bar(0.4).into()),
        ("spinner", progress_circle(0.0).indeterminate().into()),
        (
            "alert",
            banner("Not saved")
                .tone(ToastTone::Warning)
                .message("Check the name.")
                .into(),
        ),
        ("menu_button", actions.trigger("Actions")),
        (
            "breadcrumb",
            breadcrumb([crumb("Home"), crumb("Customers")]).into(),
        ),
        ("pagination", pagination(1, 9).on_change(|_| {}).into()),
    ]
}

/// Whatever is put on a page can be found, pointed at and selected there, and
/// none of it hears of that.
#[test]
fn every_component_works_on_a_surface() {
    for preset in Preset::ALL {
        for zoom in [1.0, 1.5] {
            let handle = SurfaceHandle::new();
            let hits = Rc::new(RefCell::new(Vec::new()));
            let (h, log) = (handle.clone(), hits.clone());
            let kinds = Rc::new(RefCell::new(Vec::new()));
            let names = kinds.clone();
            let mut ui = app("Catalog").preset(preset).test(move |_| {
                let parts = catalog();
                *names.borrow_mut() = parts.iter().map(|p| p.0).collect::<Vec<_>>();
                let page = column(parts.into_iter().map(|(tag, view)| design_node(tag, view)))
                    .spacing(8.0)
                    .padding(Insets::all(12.0));
                let log = log.clone();
                design_surface(design_node("page", page))
                    .handle(&h)
                    .zoom(zoom)
                    .content_constraints(BoxConstraints::new(400.0, 400.0, 0.0, f32::INFINITY))
                    .on_pointer(move |p| {
                        if p.phase == SurfacePhase::Down {
                            log.borrow_mut().push(p.innermost().cloned());
                        }
                    })
                    .into()
            });
            ui = ui.size(700.0, 7000.0);
            // The spinner never rests, so there is no settling here.
            ui.advance(5);
            let page = handle.rect("page").unwrap();
            for kind in kinds.borrow().iter() {
                let r = handle.rect(*kind).expect(kind);
                assert!(
                    r.min_x() >= page.min_x() && r.max_x() <= page.max_x() + 0.5,
                    "{kind} sticks out: {r:?}"
                );
                if *kind == "spacer" {
                    continue;
                }
                assert!(r.size.width > 0.0 && r.size.height > 0.0, "{kind}: {r:?}");
                hits.borrow_mut().clear();
                ui.click(handle.window_rect(*kind).unwrap().center())
                    .frame();
                assert_eq!(*hits.borrow(), [Some(ViewTag::new(*kind))], "{preset:?}");
            }
        }
    }
}

/// The panel of a field on a zoomed page opens at the field, wherever the
/// overlay layer is.
#[test]
fn popups_open_at_their_field_on_a_zoomed_page() {
    for layer_inside in [true, false] {
        let handle = SurfaceHandle::new();
        let h = handle.clone();
        let mut ui = app("Zoom").test(move |_| {
            let state = use_signal(silka::widgets::SelectState::default);
            let choice = select(["Small", "Large"]).label("Size").bind(state);
            let page = column([
                fixed(20.0, 60.0).into(),
                design_node(
                    "size",
                    constrained(BoxConstraints::width(150.0), choice.trigger()),
                ),
            ])
            .cross(CrossAlign::Start);
            let surface = |content: View| {
                design_surface(content)
                    .active(false)
                    .zoom(1.5)
                    .handle(&h)
                    .content_constraints(BoxConstraints::tight(Size::new(400.0, 300.0)))
            };
            let content: View = if layer_inside {
                surface(overlay_layer(page).overlay(choice.popup()).into()).into()
            } else {
                overlay_layer(surface(page.into()))
                    .overlay(choice.popup())
                    .into()
            };
            row([fixed(50.0, 10.0).into(), content])
                .cross(CrossAlign::Start)
                .into()
        });
        let field = handle.window_rect("size").unwrap();
        ui.click(field.center()).settle();
        let option = ui.bounds_of("Large").expect("the open list");
        assert!(
            option.min_y() >= field.max_y() - 1.0 && option.min_y() < field.max_y() + 150.0,
            "inside: {layer_inside}, field {field:?}, option {option:?}"
        );
        assert!((option.min_x() - field.min_x()).abs() < 30.0);
    }
}

/// A button that was being pressed when editing began must not stay pressed, or
/// be pressed by a release that has nothing to do with it.
#[test]
fn switching_to_editing_in_the_middle_of_a_press_ends_it() {
    let (mut ui, b) = bench();
    b.active.set(false);
    ui.settle();
    let look = |ui: &Simulator| -> Vec<String> {
        let commands = ui.scene().commands().iter();
        commands.map(|c| format!("{c:?}")).collect()
    };
    let rested = look(&ui);
    let ok = b.rect("ok").center();
    ui.move_to(ok).press().settle();
    b.active.set(true);
    ui.settle();
    ui.move_to(Point::new(600.0, 590.0)).release().settle();
    b.active.set(false);
    ui.settle();
    let mut changed = look(&ui);
    changed.retain(|c| !rested.contains(c));
    assert!(changed.is_empty(), "{changed:#?}");
    assert!(b.leaks.borrow().is_empty());
}

/// A wrapping row, read from the right, and a container whose first named child
/// stands in no row or column of its own.
#[test]
fn insertion_in_lines_and_from_right_to_left() {
    let handle = SurfaceHandle::new();
    let h = handle.clone();
    let mut ui = app("Lines").test(move |_| {
        let item = |name: &str, height: f32| design_node(name, fixed(50.0, height));
        let wrap = div().flex_row().wrap().items_start().children(
            [("a", 20.0), ("b", 60.0), ("c", 20.0), ("d", 20.0)].map(|(n, h)| item(n, h)),
        );
        let scroll = constrained(
            BoxConstraints::tight(Size::new(80.0, 40.0)),
            scroll_view(item("alone", 30.0)),
        );
        design_surface(row([
            design_node(
                "wrap",
                constrained(BoxConstraints::tight(Size::new(120.0, 100.0)), wrap),
            ),
            design_node("scroll", scroll),
        ]))
        .handle(&h)
        .into()
    });
    assert_eq!(handle.axis("scroll"), Some(Axis::Vertical));
    let index = |tag: &str, dx: f32| {
        let r = handle.rect(tag).unwrap();
        let at = Point::new(r.center().x + dx, r.center().y);
        handle.insertion("wrap", at).unwrap().index
    };
    let all = |dx: f32| ["a", "b", "c", "d"].map(|t| index(t, dx));
    assert_eq!(all(-5.0), [0, 1, 2, 3]);
    assert_eq!(all(5.0), [1, 2, 3, 4]);
    // Under the short "a", beside the tall "b": still the first line.
    let a = handle.rect("a").unwrap();
    let under = Point::new(a.min_x() + 2.0, a.max_y() + 15.0);
    assert_eq!(handle.insertion("wrap", under).unwrap().index, 0);

    ui.ui_mut()
        .set_direction(silka::core::tree::TextDirection::Rtl);
    ui.settle();
    assert!(handle.rect("a").unwrap().min_x() > handle.rect("b").unwrap().min_x());
    assert_eq!(all(5.0), [0, 1, 2, 3]);
    assert_eq!(all(-5.0), [1, 2, 3, 4]);
}

/// What is carried keeps its cursor over whatever it passes.
#[test]
fn the_cursor_stays_the_one_of_the_drag() {
    use silka::core::input::CursorIcon;
    let (mut ui, b) = bench();
    b.active.set(false);
    ui.settle();
    ui.move_to(b.rect("name").center());
    assert_eq!(ui.ui().router().cursor(), CursorIcon::Text);
    let from = ui.require_center("text 1");
    ui.move_to(from).press().move_to(b.rect("name").center());
    assert_eq!(ui.ui().router().cursor(), CursorIcon::Grabbing);
    ui.release();
    ui.move_to(b.rect("name").center());
    assert_eq!(ui.ui().router().cursor(), CursorIcon::Text);
}

/// The tooltip of a chart on a zoomed page belongs at the bar as it is seen.
#[test]
fn a_chart_on_a_zoomed_page_says_where_the_bar_is_seen() {
    let handle = SurfaceHandle::new();
    let hover = Rc::new(RefCell::new(None));
    let (h, seen) = (handle.clone(), hover.clone());
    let mut ui = app("Chart").test(move |_| {
        let seen = seen.clone();
        let chart = bar_chart([("Q1", 3.0), ("Q2", 5.0)])
            .x_label(|d| d.0.to_string())
            .y_named("Sales", |d| d.1)
            .on_hover(move |hit| {
                if hit.is_some() {
                    *seen.borrow_mut() = hit;
                }
            });
        design_surface(design_node("chart", chart))
            .active(false)
            .zoom(2.0)
            .handle(&h)
            .content_constraints(BoxConstraints::tight(Size::new(300.0, 200.0)))
            .into()
    });
    ui.settle();
    let chart = handle.window_rect("chart").unwrap();
    ui.move_to(Point::new(chart.max_x() - 100.0, chart.max_y() - 100.0))
        .settle();
    let anchor = hover.borrow().as_ref().expect("a bar").anchor;
    assert!(
        anchor.center().x > chart.center().x,
        "{anchor:?} in {chart:?}"
    );
    assert!(anchor.max_x() <= chart.max_x() + 0.5);
}

/// The parts of an open dialog are found before the page behind it, and its
/// buttons do nothing while it is edited.
#[test]
fn the_parts_of_an_open_dialog_can_be_edited() {
    let handle = SurfaceHandle::new();
    let pressed = Rc::new(RefCell::new(false));
    let (h, p) = (handle.clone(), pressed.clone());
    let mut ui = app("Dialog").test(move |_| {
        let p = p.clone();
        let content = column([design_node(
            "ok",
            button("OK").on_press(move || *p.borrow_mut() = true),
        )]);
        let page = design_node("page", fixed(600.0, 400.0));
        design_surface(
            overlay_layer(page).overlay(
                dialog("Delete?")
                    .open(true)
                    .content(design_node("dialog", content)),
            ),
        )
        .handle(&h)
        .content_constraints(BoxConstraints::tight(Size::new(600.0, 400.0)))
        .into()
    });
    ui.settle();
    let ok = handle.rect("ok").unwrap();
    let tags: Vec<_> = handle
        .hits(ok.center())
        .into_iter()
        .map(|h| h.tag)
        .collect();
    assert_eq!(tags, [ViewTag::new("ok"), ViewTag::new("dialog")]);
    ui.click(handle.window_rect("ok").unwrap().center())
        .settle();
    assert!(!*pressed.borrow());
}
