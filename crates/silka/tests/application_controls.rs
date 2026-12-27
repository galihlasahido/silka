//! Small promises applications rely on: passwords stay hidden, a table and a
//! list tell what the user picked, a sidebar can ask before it opens a page,
//! and a short page fills its window.

use std::cell::RefCell;
use std::rc::Rc;

use silka::core::access::AccessRole;
use silka::core::input::{KeyCode, Modifiers, NamedKey};
use silka::core::view::fixed;
use silka::paint::{Command, Point};
use silka::prelude::*;
use silka::testing::Simulator;

fn label(s: impl Into<String>) -> View {
    text(s).text_color(ColorToken::Label).into()
}

#[test]
fn a_masked_field_shows_dots_and_reports_what_was_typed() {
    let typed = Rc::new(RefCell::new(String::new()));
    let log = typed.clone();
    let mut ui = app("Sign in").test(move |_| {
        let log = log.clone();
        let value = use_signal(String::new);
        text_field(value.get())
            .label("Password")
            .masked(true)
            .on_change(move |t| {
                *log.borrow_mut() = t.into();
                value.set(t.into());
            })
            .into()
    });
    let field = |ui: &Simulator| {
        let tree = ui.access_tree();
        let entry = tree.find_role(AccessRole::TextInput).unwrap();
        (entry.node.value.clone(), entry.node.text_selection)
    };
    ui.click_label("Password").type_text("añb").settle();
    assert_eq!(*typed.borrow(), "añb");
    let (value, selection) = field(&ui);
    assert_eq!(value.as_deref(), Some("•••"));
    assert_eq!(selection.unwrap().focus, 3);
    assert!(!ui.access_dump().contains("añb"));

    // The caret counts what was typed, not the dots.
    ui.key(NamedKey::ArrowLeft)
        .key(NamedKey::Backspace)
        .settle();
    assert_eq!(*typed.borrow(), "ab");
    ui.type_text("é").settle();
    assert_eq!(*typed.borrow(), "aéb");

    // A click at the end of the dots puts the caret at the end of the text.
    let end = ui.bounds_of("Password").unwrap();
    ui.click(Point::new(end.max_x() - 4.0, end.center().y))
        .type_text("!")
        .settle();
    assert_eq!(*typed.borrow(), "aéb!");
}

type Picked = Rc<RefCell<Vec<Option<usize>>>>;

fn rows(kind: &'static str) -> (Simulator, Picked, Rc<RefCell<Vec<usize>>>) {
    let picked = Picked::default();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let (p, o) = (picked.clone(), opened.clone());
    let ui = app("Rows").test(move |_| {
        let (p, o) = (p.clone(), o.clone());
        let lines = use_list_state();
        let grid = use_table_state();
        if kind == "list" {
            list(lines, 3, |i| label(format!("row {i}")))
                .on_select(move |i| p.borrow_mut().push(i))
                .on_activate(move |i| o.borrow_mut().push(i))
                .into()
        } else {
            table(grid, vec![col("Name")], 3, |r, _| label(format!("row {r}")))
                .single_selection()
                .on_select(move |i| p.borrow_mut().push(i))
                .on_activate(move |i| o.borrow_mut().push(i))
                .into()
        }
    });
    (ui, picked, opened)
}

#[test]
fn picking_a_row_is_told_every_time_the_user_does_it() {
    for kind in ["list", "table"] {
        let (mut ui, picked, opened) = rows(kind);
        let row = |ui: &Simulator, name: &str| ui.require_center(name);
        let at = row(&ui, "row 1");
        ui.click(at).settle();
        ui.wait(std::time::Duration::from_secs(2));
        ui.click(at).settle();
        assert_eq!(*picked.borrow(), [Some(1), Some(1)], "{kind}");
        ui.key(NamedKey::ArrowDown).settle();
        assert_eq!(picked.borrow().last(), Some(&Some(2)), "{kind}");
        // There is no row below, so nothing was picked.
        ui.key(NamedKey::ArrowDown).settle();
        assert_eq!(picked.borrow().len(), 3, "{kind}");

        picked.borrow_mut().clear();
        ui.wait(std::time::Duration::from_secs(2));
        let at = row(&ui, "row 0");
        ui.double_click(at).settle();
        assert_eq!(*picked.borrow(), [Some(0)], "{kind}");
        assert_eq!(*opened.borrow(), [0], "{kind}");

        if kind == "table" {
            ui.key(NamedKey::Escape).settle();
            assert_eq!(picked.borrow().last(), Some(&None));
        }
    }
}

#[test]
fn a_sidebar_can_leave_the_decision_to_the_application() {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let log = asked.clone();
    let mut ui = app("Pages").test(move |cx| {
        let page = use_signal(|| 1);
        let log = log.clone();
        scaffold(cx, "Pages")
            .sidebar(
                navigation(page)
                    .item(1, "One")
                    .item(2, "Two")
                    .on_select(move |p| log.borrow_mut().push(p)),
            )
            .body(label(format!("page {}", page.get())))
            .into()
    });
    ui.click_label("Two").settle();
    assert_eq!(*asked.borrow(), [2]);
    assert!(ui.has_label("page 1"));
}

#[test]
fn the_content_of_a_scroll_view_can_fill_it() {
    for (content, expected) in [(40.0, 300.0), (900.0, 900.0)] {
        for fill in [false, true] {
            let ui = app("Page")
                .test(move |_| {
                    let page = column([
                        fixed(50.0, content).into(),
                        View::from(expanded(fixed(50.0, 0.0).label("rest"))),
                    ]);
                    let view = scroll_view(page);
                    if fill { view.fill_viewport() } else { view }.into()
                })
                .size(200.0, 300.0);
            let mut ui = ui;
            ui.frame();
            let bottom = ui.bounds_of("rest").unwrap().max_y();
            let expected = if fill { expected } else { content };
            assert_eq!(bottom, expected, "fill: {fill}");
        }
    }
}

#[test]
fn a_button_can_have_a_symbol_and_another_size() {
    use silka::theme::ControlToken;
    let width = |symbol: bool, size: ControlToken| {
        let ui = app("Buttons").test(move |_| {
            let button = button("Add").size(size).on_press(|| {});
            let button = if symbol {
                button.icon(IconName::Plus)
            } else {
                button
            };
            row([View::from(button)]).cross(CrossAlign::Start).into()
        });
        assert!(!ui.access_dump().to_lowercase().contains("plus"));
        ui.bounds_of("Add").unwrap()
    };
    let plain = width(false, ControlToken::Md);
    let symbol = width(true, ControlToken::Md);
    assert!(symbol.size.width > plain.size.width + 10.0);
    assert_eq!(symbol.size.height, plain.size.height);
    assert!(width(true, ControlToken::Sm).size.width < symbol.size.width);
}

#[test]
fn a_rounded_table_keeps_its_border_and_its_round_header() {
    let round = |t: &Theme| t.corners_of(RadiusToken::Md);
    let ui = app("Table").test(move |_| {
        let t = active_theme();
        table(
            use_table_state(),
            vec![col("Name"), col("Email")],
            3,
            |row, _| label(format!("{row}")),
        )
        .corners(round(&t))
        .border(3.0, t.color.destructive)
        .into()
    });
    let mut ui = ui.size(300.0, 200.0);
    ui.frame();
    let quads: Vec<_> = ui
        .scene()
        .commands()
        .iter()
        .filter_map(|command| match command {
            silka::paint::Command::Quad(quad) => Some(quad),
            _ => None,
        })
        .collect();
    let border = quads.iter().rposition(|quad| quad.border_width == 3.0);
    let header = quads.iter().position(|quad| {
        let radii = quad.corners.radii;
        quad.rect.size.width == 300.0 && radii.top_left > 0.0 && radii.bottom_left == 0.0
    });
    assert!(header.expect("a round header") < border.expect("a border"));
}

#[test]
fn the_text_of_a_low_dropdown_or_date_field_is_in_its_middle() {
    let top = |date: bool, height: f32| {
        let ui = app("Choice").test(move |_| {
            let choice = if date {
                let day = silka::core::date::Date::from_days(20_000);
                let state = silka::widgets::date_picker::DatePickerState {
                    value: Some(day),
                    ..Default::default()
                };
                date_picker(state).field()
            } else {
                select(["All"]).label("Region").trigger()
            };
            let low = constrained(BoxConstraints::new(0.0, 200.0, height, height), choice);
            column([View::from(low)]).into()
        });
        let glyphs = ui
            .scene()
            .commands()
            .iter()
            .find_map(|command| match command {
                silka::paint::Command::GlyphRun(run) => {
                    run.glyphs.first().map(|glyph| glyph.bounds.min_y())
                }
                _ => None,
            });
        glyphs.expect("a text") - height / 2.0
    };
    for date in [false, true] {
        assert!((top(date, 24.0) - top(date, 60.0)).abs() <= 1.0, "{date}");
    }
}

#[test]
fn an_open_dialog_takes_the_keyboard_and_gives_it_back() {
    use silka::widgets::overlay::{overlay, overlay_layer, Barrier, Dismiss};

    let pressed = Rc::new(RefCell::new(0));
    let count = pressed.clone();
    let mut ui = app("Dialog").test(move |_| {
        let open = use_signal(|| false);
        let count = count.clone();
        let page = button("Open").on_press(move || {
            *count.borrow_mut() += 1;
            open.set(true);
        });
        overlay_layer(page)
            .overlay(
                overlay(button("Inside"))
                    .open(open.get())
                    .barrier(Barrier::Modal)
                    .dismiss(Dismiss::ALL)
                    .label("Dialog")
                    .on_dismiss(move || open.set(false)),
            )
            .into()
    });
    let focused = |ui: &Simulator| {
        let tree = ui.access_tree();
        let entry = tree.get(tree.focus()).unwrap();
        entry.node.label.clone().unwrap_or_default()
    };
    ui.tab().settle();
    assert_eq!(focused(&ui), "Open");
    ui.key(NamedKey::Enter).settle();
    assert_eq!(*pressed.borrow(), 1);
    assert_eq!(focused(&ui), "Dialog");

    // The button behind it no longer hears the keyboard.
    ui.key(NamedKey::Enter).settle();
    assert_eq!(*pressed.borrow(), 1);
    ui.tab().tab().settle();
    assert_eq!(focused(&ui), "Inside");

    // Escape closes it, and the keyboard is back where it was.
    ui.key(NamedKey::Escape).settle();
    assert_eq!(focused(&ui), "Open");
    ui.key(NamedKey::Enter).settle();
    assert_eq!(*pressed.borrow(), 2);
}

#[test]
fn text_is_cut_from_one_field_and_pasted_into_another() {
    let texts = Rc::new(RefCell::new((String::from("wool"), String::new())));
    let log = texts.clone();
    let mut ui = app("Copy").test(move |_| {
        let (from, to) = (log.clone(), log.clone());
        let source = use_signal(|| String::from("wool"));
        let target = use_signal(String::new);
        let one = text_field(source.get()).label("One").on_change(move |t| {
            from.borrow_mut().0 = t.into();
            source.set(t.into());
        });
        let many = text_area(target.get()).label("Many").on_change(move |t| {
            to.borrow_mut().1 = t.into();
            target.set(t.into());
        });
        column([View::from(one), View::from(many)]).into()
    });
    for (field, keys) in [("One", ['a', 'x']), ("Many", ['v', 'v'])] {
        ui.click_label(field);
        ui = ui.hold_modifiers(Modifiers::COMMAND);
        for key in keys {
            ui.key_code(KeyCode::Character(key)).settle();
        }
        ui = ui.hold_modifiers(Modifiers::NONE);
    }
    assert_eq!(*texts.borrow(), (String::new(), "woolwool".to_string()));
}

#[test]
fn a_long_text_in_a_table_ends_with_its_column() {
    let ui = app("Table").test(|_| {
        let long = "many words ".repeat(20);
        table(
            use_table_state(),
            vec![col("Name"), col("Email")],
            1,
            move |_, column| {
                label(if column == 0 {
                    long.clone()
                } else {
                    "short".into()
                })
            },
        )
        .into()
    });
    let mut ui = ui.size(300.0, 200.0);
    ui.frame();
    let next = ui.bounds_of("short").unwrap().origin.x;
    let mut clips = Vec::new();
    let mut ends = Vec::new();
    for command in ui.scene().commands() {
        match command {
            Command::PushClip(area) => clips.push(*area),
            Command::PopClip => {
                clips.pop();
            }
            Command::GlyphRun(_) => ends.push(clips.last().map(|area| area.max_x())),
            _ => {}
        }
    }
    assert!(ends.iter().flatten().any(|end| *end <= next), "{ends:?}");
}
