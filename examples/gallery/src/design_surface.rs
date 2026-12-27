//! Demo page: **design surface** (`KOMPONEN.md` Tier 6).
//!
//! A palette, a page and a zoom: the smallest thing that can be called a visual
//! editor, and the example to copy from.
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | Nothing inside reacts | click the button on the page: it is selected, not pressed |
//! | A drop lands where the line is | drag "Field" from the list between two parts, or into the row |
//! | Parts move by dragging | drag the title below the button |
//! | Handles speak in the page's own units | resize a part at 200 % |
//! | The same page works | switch "Edit" off and use it |
//! | Everything by keyboard | Enter on a palette entry adds it; Delete removes the selection |
//!
//! ```text
//! cargo run -p silka-gallery -- --page design-surface
//! ```

use silka_core::app::BuildCtx;
use silka_core::input::{DragPhase, NamedKey};
use silka_core::signals::{use_signal, Signal};
use silka_core::tree::{BoxConstraints, CrossAlign, ViewTag};
use silka_core::view::{column, constrained, div, expanded, row, View};
use silka_paint::{Insets, Size};
use silka_theme::{ColorToken, RadiusToken, SpaceToken};
use silka_widgets::{
    button, checkbox, design_node, design_surface, drag_layer, drag_source, drop_target,
    scroll_view, segment, segmented_control, selected, switch, text, text_field, use_drag_state,
    use_surface_handle, DragItem, DropPhase, Insertion, SurfaceHandle, SurfacePhase,
};

use crate::header;

/// The page title.
pub const TITLE: &str = "Design surface";

/// The paragraph under the title.
pub const CAPTION: &str = "Real components, edited instead of used. Drag from \
    the list onto the page, drag parts around, resize them, delete them. Switch \
    editing off, and the page works.";

/// The switch between editing and using.
pub const EDIT: &str = "Edit";

/// The kinds in the palette.
pub const KINDS: [&str; 5] = ["Title", "Button", "Field", "Checkbox", "Row"];

const ZOOMS: [(&str, f32); 4] = [
    ("50 %", 0.5),
    ("100 %", 1.0),
    ("150 %", 1.5),
    ("200 %", 2.0),
];

/// One part of the page being edited.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    id: String,
    kind: &'static str,
    width: Option<f32>,
    children: Vec<Part>,
}

impl Part {
    fn new(id: &str, kind: &'static str) -> Self {
        Self {
            id: id.into(),
            kind,
            width: None,
            children: Vec::new(),
        }
    }

    fn holds_others(&self) -> bool {
        matches!(self.kind, "Page" | "Row")
    }

    fn find(&mut self, id: &str) -> Option<&mut Part> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter_mut().find_map(|c| c.find(id))
    }

    /// Take the part out, with where it was.
    fn take(&mut self, id: &str) -> Option<(String, usize, Part)> {
        if let Some(i) = self.children.iter().position(|c| c.id == id) {
            return Some((self.id.clone(), i, self.children.remove(i)));
        }
        self.children.iter_mut().find_map(|c| c.take(id))
    }

    fn insert(&mut self, at: &Insertion, part: Part) {
        if let Some(parent) = self.find(at.parent.as_str()) {
            let index = at.index.min(parent.children.len());
            parent.children.insert(index, part);
        }
    }

    /// Move a part to `at`, which counted with the part still in its old place.
    fn relocate(&mut self, id: &str, at: &Insertion) {
        if let Some((parent, was, part)) = self.take(id) {
            let mut at = at.clone();
            if at.parent.as_str() == parent && was < at.index {
                at.index -= 1;
            }
            self.insert(&at, part);
        }
    }

    fn view(&self) -> View {
        let children = || self.children.iter().map(Part::view).collect::<Vec<_>>();
        let view: View = match self.kind {
            "Page" => column(children())
                .spacing(12.0)
                .cross(CrossAlign::Start)
                .padding(Insets::all(20.0))
                .into(),
            "Row" => div()
                .flex_row()
                .gap_2()
                .p(SpaceToken::S2)
                .items_center()
                .border_1()
                .border_color(ColorToken::Separator)
                .rounded(RadiusToken::Md)
                .children(children())
                .child(silka_core::view::fixed(24.0, 44.0))
                .into(),
            "Title" => text("Customers")
                .text_2xl()
                .font_semibold()
                .text_color(ColorToken::Label)
                .into(),
            "Button" => button("Save").on_press(|| {}).into(),
            "Field" => {
                let field = text_field("").placeholder("Name").label("Name");
                match self.width {
                    Some(_) => field.into(),
                    None => constrained(BoxConstraints::width(200.0), field).into(),
                }
            }
            _ => checkbox("Send a copy").into(),
        };
        let view = match self.width {
            Some(w) => constrained(BoxConstraints::new(w, w, 0.0, f32::INFINITY), view).into(),
            None => view,
        };
        design_node(&self.id, view)
    }
}

/// What travels from the palette or across the page.
#[derive(Debug, Clone)]
enum Carried {
    New(&'static str),
    Existing(ViewTag),
}

#[derive(Clone, Copy)]
struct Editor {
    page: Signal<Part>,
    next: Signal<u32>,
    selection: Signal<Option<ViewTag>>,
    hovered: Signal<Option<ViewTag>>,
    target: Signal<Option<Insertion>>,
}

impl Editor {
    fn place(&self, what: &Carried, at: &Insertion) {
        let id = match what {
            Carried::New(kind) => {
                let id = format!("part-{}", self.next.peek());
                self.next.update(|n| *n += 1);
                self.page.update(|p| p.insert(at, Part::new(&id, kind)));
                ViewTag::new(id)
            }
            Carried::Existing(id) => {
                self.page.update(|p| p.relocate(id.as_str(), at));
                id.clone()
            }
        };
        self.selection.set(Some(id));
    }

    /// Put a new part at the end of the page, for the keyboard.
    fn append(&self, kind: &'static str) {
        let at = Insertion {
            parent: ViewTag::new("page"),
            index: usize::MAX,
        };
        self.place(&Carried::New(kind), &at);
    }

    /// Where something at `position` would go: into the innermost container that
    /// is not the part being moved, or in it.
    fn aim(
        &self,
        surface: &SurfaceHandle,
        what: &Carried,
        position: silka_paint::Point,
    ) -> Option<Insertion> {
        let moving = match what {
            Carried::Existing(id) => Some(id),
            Carried::New(_) => None,
        };
        let mut page = self.page.peek();
        let page = std::cell::RefCell::new(&mut page);
        surface.place(position, moving, |tag| {
            page.borrow_mut()
                .find(tag.as_str())
                .is_some_and(|p| p.holds_others())
        })
    }
}

fn first_page() -> Part {
    let mut row = Part::new("row", "Row");
    row.children = vec![Part::new("save", "Button"), Part::new("copy", "Checkbox")];
    let mut page = Part::new("page", "Page");
    page.children = vec![Part::new("title", "Title"), Part::new("name", "Field"), row];
    page
}

/// The view tree for the whole page.
pub fn page(cx: &BuildCtx) -> View {
    let t = header::start(cx);
    let drag = use_drag_state();
    let surface = use_surface_handle();
    let editing = use_signal(|| true);
    let zoom = use_signal(|| 1usize);
    let e = Editor {
        page: use_signal(first_page),
        next: use_signal(|| 1),
        selection: use_signal(|| None),
        hovered: use_signal(|| None),
        target: use_signal(|| None),
    };

    let palette = scroll_view(
        column(KINDS.map(|kind| {
            let entry = div()
                .p(SpaceToken::S3)
                .bg(ColorToken::Surface)
                .border_1()
                .border_color(ColorToken::Border)
                .rounded(RadiusToken::Md)
                .child(text(kind).text_color(ColorToken::Label));
            drag_source(&drag, DragItem::new(Carried::New(kind)).label(kind), entry)
                .key(kind)
                .on_activate(move || e.append(kind))
        }))
        .spacing(t.space(2.0)),
    );

    let kind_of = move |tag: &ViewTag| {
        e.page
            .peek()
            .find(tag.as_str())
            .map_or(String::new(), |p| p.kind.to_string())
    };
    let canvas = design_surface(e.page.get().view())
        .active(editing.get())
        .handle(&surface)
        .zoom(ZOOMS[zoom.get()].1)
        .content_constraints(BoxConstraints::new(420.0, 420.0, 320.0, f32::INFINITY))
        .selection(e.selection.get().map(|tag| {
            let name = kind_of(&tag);
            let resizable = name == "Field" || name == "Button";
            selected(tag).name(name).resizable(resizable)
        }))
        .hovered(e.hovered.get())
        .highlighted(e.target.get().map(|at| at.parent))
        .insertion(e.target.get())
        .on_pointer(move |p| match p.phase {
            SurfacePhase::Down => e.selection.set(p.innermost().cloned()),
            SurfacePhase::Move => {
                e.hovered.set_if_changed(p.innermost().cloned());
            }
            SurfacePhase::Leave => e.hovered.set(None),
            _ => {}
        })
        .on_key(move |k| {
            let Some(id) = e.selection.peek().filter(|id| id.as_str() != "page") else {
                return false;
            };
            if !k.code.is(NamedKey::Delete) && !k.code.is(NamedKey::Backspace) {
                return false;
            }
            e.page.update(|p| p.take(id.as_str()));
            e.selection.set(None);
            true
        })
        .on_resize(move |r| {
            let width = match r.phase {
                DragPhase::Cancel => r.from.size.width,
                _ => r.to.size.width.max(44.0).round(),
            };
            e.page.update(|p| {
                if let Some(part) = p.find(r.tag.as_str()) {
                    part.width = Some(width);
                }
            });
        })
        .drag_from(&drag, move |p| {
            let id = p.innermost().filter(|id| id.as_str() != "page")?.clone();
            let label = kind_of(&id);
            Some(DragItem::new(Carried::Existing(id)).label(label))
        });
    let handle = surface.clone();
    let canvas = drop_target::<Carried>(canvas).on_drag(move |d| match d.phase {
        DropPhase::Enter | DropPhase::Move => {
            e.target.set_if_changed(e.aim(&handle, &d.payload, d.local));
        }
        DropPhase::Leave => e.target.set(None),
        DropPhase::Drop => {
            e.target.set(None);
            if let Some(at) = e.aim(&handle, &d.payload, d.local) {
                e.place(&d.payload, &at);
            }
        }
    });
    let sheet = div()
        .bg(ColorToken::Surface)
        .border_1()
        .border_color(ColorToken::Border)
        .child(canvas);

    let controls = row([
        View::from(
            switch(EDIT)
                .on(editing.get())
                .on_change(move |on| editing.set(on)),
        ),
        segmented_control(ZOOMS.map(|z| segment(z.0)))
            .selected(zoom.get())
            .label("Zoom")
            .on_select(move |i| zoom.set(i))
            .into(),
    ])
    .spacing(t.space(4.0))
    .cross(CrossAlign::Center);

    let work = row([
        View::from(constrained(
            BoxConstraints::tight(Size::new(150.0, 420.0)),
            palette,
        )),
        expanded(constrained(
            BoxConstraints::new(0.0, f32::INFINITY, 420.0, 420.0),
            // One axis each: a scroll view scrolls one way.
            scroll_view(scroll_view(sheet).horizontal()),
        ))
        .into(),
    ])
    .spacing(t.space(4.0));

    drag_layer(
        &drag,
        header::page(cx, &t, TITLE, CAPTION, [controls.into(), work.into()]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::app::AppRuntime;
    use silka_core::input::{Event, PointerButton, PointerEvent, PointerPhase};
    use silka_paint::Point;
    use silka_platform::headless_app;
    use silka_theme::Theme;
    use std::time::Duration;

    fn drag(ui: &mut AppRuntime, from: Point, to: Point) {
        let near = Point::new(from.x + 8.0, from.y);
        for (phase, p) in [
            (PointerPhase::Down, from),
            (PointerPhase::Move, near),
            (PointerPhase::Move, to),
            (PointerPhase::Up, to),
        ] {
            let e = PointerEvent::new(phase, p, Duration::ZERO).button(PointerButton::Primary);
            ui.dispatch(&Event::Pointer(e));
            ui.frame();
        }
    }

    fn tag(ui: &AppRuntime, name: &str) -> silka_paint::Rect {
        let tree = ui.tree();
        tree.bounds(tree.find_tag(&name.into()).expect(name))
    }

    #[test]
    fn a_new_part_lands_in_the_row_and_an_old_one_moves() {
        let mut ui = headless_app(Theme::default(), page).sized(900.0, 700.0);
        ui.frame();
        let button = ui.access_tree().find_label("Button").unwrap().bounds;
        let save = tag(&ui, "save");
        drag(
            &mut ui,
            button.center(),
            Point::new(save.min_x() + 4.0, save.center().y),
        );
        let new = tag(&ui, "part-1");
        assert!(new.max_x() <= tag(&ui, "save").min_x());
        assert!(tag(&ui, "row").contains(new.center()));

        let title = tag(&ui, "title").center();
        let end = tag(&ui, "row");
        drag(&mut ui, title, Point::new(end.min_x(), end.max_y() + 8.0));
        assert!(tag(&ui, "title").min_y() > tag(&ui, "row").max_y());
    }

    #[test]
    fn a_part_is_never_put_into_itself() {
        let mut page = first_page();
        let at = Insertion {
            parent: ViewTag::new("page"),
            index: 3,
        };
        page.relocate("title", &at);
        let order: Vec<&str> = page.children.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, ["name", "row", "title"]);
    }
}
