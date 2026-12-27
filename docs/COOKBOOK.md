# Cookbook

Short answers to "how do I…", each one a complete view you can paste into a
project. Every example here is compiled and run by `cargo test`.

New to silka? [`TUTORIAL.md`](TUTORIAL.md) builds one application step by step.

- [Start a project](#start-a-project)
- [Validate a form](#validate-a-form)
- [Show a table](#show-a-table)
- [Ask before deleting](#ask-before-deleting)
- [Load data without freezing the window](#load-data-without-freezing-the-window)
- [Say that something worked](#say-that-something-worked)
- [Give the window a sidebar](#give-the-window-a-sidebar)
- [Offer a dark mode setting](#offer-a-dark-mode-setting)
- [Move things by dragging](#move-things-by-dragging)
- [Edit a screen on a design surface](#edit-a-screen-on-a-design-surface)
- [Suggest names in a formula](#suggest-names-in-a-formula)
- [Let the user choose a file](#let-the-user-choose-a-file)
- [Share state between pages](#share-state-between-pages)
- [Adjust colours and spacing while the app runs](#adjust-colours-and-spacing-while-the-app-runs)
- [Test a screen](#test-a-screen)
- [Give the application an icon](#give-the-application-an-icon)
- [Reach the operating system](#reach-the-operating-system)

## Start a project

```bash
cargo install cargo-generate
cargo generate --git https://github.com/advancedynamic/silka templates/sidebar --name my-app
cd my-app && cargo run
```

| Template | What you get |
| --- | --- |
| `templates/blank` | one window, one button |
| `templates/sidebar` | a sidebar, two pages, shared state, an appearance setting |
| `templates/dashboard` | figures, a chart and a table, loaded in the background |

Without `cargo-generate`, add the dependency to any project:

```toml
[dependencies]
silka = "0.1"
```

On Linux, install the packages listed in `.github/scripts/linux-deps.sh` first.

## Validate a form

Validation is a value: work out what is wrong, and tell the field.

```rust
use silka::prelude::*;

fn sign_up(_cx: &BuildCtx) -> View {
    let email = use_signal(String::new);
    let tried = use_signal(|| false);

    let problem = (!email.get().contains('@')).then(|| "Enter an email address".to_string());
    let valid = problem.is_none();

    div()
        .p_6()
        .gap_4()
        .child(form([field(
            "Email",
            text_field(email.get())
                .key("email")
                .label("Email")
                .on_change(move |s| email.set(s.to_string())),
        )
        .required(true)
        // Only after the first attempt: nobody likes being corrected mid-word.
        .error(problem.filter(|_| tried.get()))]))
        .child(button("Sign up").on_press(move || {
            tried.set(true);
            if valid {
                // Send it.
            }
        }))
        .into()
}

let mut ui = app("Sign up").test(sign_up);
assert!(!ui.has_label("Enter an email address"));
ui.click_label("Sign up").settle();
assert!(ui.has_label("Enter an email address"));
```

## Show a table

The closure is asked only for the rows on screen, so a hundred thousand rows
cost the same as twenty.

```rust
use silka::prelude::*;

fn invoices(_cx: &BuildCtx) -> View {
    let state = use_table_state();
    let columns = vec![
        col("No.").fixed(90.0),
        col("Customer").flex(1.0),
        col("Amount").fixed(120.0).trailing(),
    ];
    table(state, columns, 100_000, |row, column| {
        text(match column {
            0 => format!("{}", row + 1),
            1 => format!("Customer {}", row + 1),
            _ => format!("${}", (row + 1) * 25),
        })
        .single_line()
        .into()
    })
    .striped()
    .label("Invoices")
    .on_activate(|row| println!("open invoice {}", row + 1))
    .into()
}

let ui = app("Invoices").test(invoices);
assert!(ui.has_label("Customer 1"));
```

## Ask before deleting

A dialog is always part of the view; `open` decides whether it shows. Float it
over the page with `overlay_layer`, or with `.overlay(…)` on a `scaffold`.

```rust
use silka::prelude::*;

fn page(_cx: &BuildCtx) -> View {
    let asking = use_signal(|| false);
    let deleted = use_signal(|| false);

    let content = div()
        .p_6()
        .child(text(if deleted.get() { "Deleted" } else { "One document" }))
        .child(
            button_variant("Delete…", ButtonVariant::Destructive)
                .on_press(move || asking.set(true)),
        );

    overlay_layer(content)
        .overlay(
            dialog("Delete this document?")
                .message("This cannot be undone.")
                .open(asking.get())
                .cancel("Keep", move || asking.set(false))
                .destructive("Delete", move || {
                    deleted.set(true);
                    asking.set(false);
                }),
        )
        .into()
}

let mut ui = app("Documents").test(page);
ui.click_label("Delete…").settle();
ui.click_label("Delete").settle();
assert!(ui.has_label("Deleted"));
```

## Load data without freezing the window

`use_resource` runs a closure once on a background thread and gives back a
signal that follows it. The closure may block, so any HTTP client or database
driver works.

```rust
use silka::prelude::*;

fn fetch_rate() -> Result<f64, String> {
    // For example, with the `ureq` crate:
    // ureq::get(URL).call().map_err(|e| e.to_string())?…
    Ok(16_250.0)
}

fn rate(_cx: &BuildCtx) -> View {
    let rate = use_resource(|_cancel| fetch_rate());
    match rate.get() {
        Load::Loading => text("Loading…").into(),
        Load::Failed(why) => text(format!("Could not load the rate: {why}")).into(),
        Load::Ready(rate) => text(format!("1 USD = {rate} IDR")).into(),
    }
}

let mut ui = app("Rates").test(|_cx| component("rate", rate));
ui.ui().tasks().wait_for_idle();
ui.settle();
assert!(ui.has_label("1 USD = 16250 IDR"));
```

To start work from a button instead, take `let tasks = cx.tasks();` while
building and call `tasks.spawn_blocking(work, then)` in the handler. `then` runs
back on the UI thread, so it may write signals.

## Say that something worked

```rust
use silka::prelude::*;

fn page(_cx: &BuildCtx) -> View {
    let messages = use_toast_state();
    let save = button("Save").on_press(move || {
        messages.push(toast("Changes saved").tone(ToastTone::Success));
    });
    overlay_layer(div().p_6().child(save))
        .overlay(toasts(messages.items()).on_dismiss(move |id| {
            messages.dismiss(id);
        }))
        .into()
}

let mut ui = app("Settings").test(page);
ui.click_label("Save").frame();
ui.frame();
assert!(ui.has_label("Changes saved"));
```

## Give the window a sidebar

```rust
use silka::prelude::*;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Inbox,
    Archive,
}

fn mail(cx: &BuildCtx) -> View {
    let page = use_signal(|| Page::Inbox);
    scaffold(cx, "Mail")
        .sidebar(
            navigation(page)
                .section("Mailboxes")
                .item(Page::Inbox, "Inbox")
                .badge("3")
                .item(Page::Archive, "Archive"),
        )
        .action(appearance_button(cx))
        .status("Up to date")
        .body(match page.get() {
            Page::Inbox => component("inbox", |_cx| text("Three messages").into()),
            Page::Archive => component("archive", |_cx| text("Nothing here").into()),
        })
        .into()
}

let mut ui = app("Mail").merged_title_bar().test(mail);
ui.click_label("Archive").settle();
assert!(ui.has_label("Nothing here"));
```

Two rules to know:

- Wrap each page in `component`. `use_signal` relies on being called in the same
  order on every build, and two pages of the same function would not be.
- `merged_title_bar` lets the sidebar run up to the window's own buttons on
  macOS. Elsewhere it changes nothing.

## Offer a dark mode setting

An application follows the OS until told otherwise. `appearance_button(cx)` is a
ready-made switch; for a setting with a "System" option, use `ThemeControl`:

```rust
use silka::prelude::*;

const CHOICES: [(&str, Option<Appearance>); 3] = [
    ("System", None),
    ("Light", Some(Appearance::Light)),
    ("Dark", Some(Appearance::Dark)),
];

fn setting(cx: &BuildCtx) -> View {
    let theme = ThemeControl::of(cx);
    let chosen = theme.choice().appearance;
    segmented_control(CHOICES.map(|(label, _)| segment(label)))
        .label("Appearance")
        .selected(CHOICES.iter().position(|c| c.1 == chosen).unwrap_or(0))
        .on_select(move |i| theme.set_appearance(CHOICES[i].1))
        .into()
}

let mut ui = app("Settings").test(setting);
ui.click_label("Dark").settle();
assert_eq!(ThemeControl::in_app(ui.ui()).theme().appearance, Appearance::Dark);
```

Writing `Signal<Theme>` yourself does not work: the window sets it every frame.

## Move things by dragging

A `drag_source` carries a value of any type, and a `drop_target` accepts one
type. The `drag_layer` around both draws what is being carried.

```rust
use silka::prelude::*;

struct Customer(&'static str);

fn mailing(_cx: &BuildCtx) -> View {
    let drag = use_drag_state();
    let invited = use_signal(|| "nobody");
    let over = use_signal(|| false);

    let source = drag_source(
        &drag,
        DragItem::new(Customer("Ana")).label("Ana"),
        div().p_3().child(text("Ana").text_color(ColorToken::Label)),
    );
    let list = div()
        .p_6()
        .bg(if over.get() { ColorToken::AccentMuted } else { ColorToken::Surface })
        .child(text(format!("Invited: {}", invited.get())).text_color(ColorToken::Label));
    let target = drop_target::<Customer>(list).on_drag(move |e| match e.phase {
        DropPhase::Enter => over.set(true),
        DropPhase::Move => {}
        DropPhase::Leave => over.set(false),
        DropPhase::Drop => {
            over.set(false);
            invited.set(e.payload.0);
        }
    });
    drag_layer(&drag, column([View::from(source), target.into()]))
}

let mut ui = app("Mailing").test(mailing);
let (from, to) = (ui.require_center("Ana"), ui.require_center("Invited: nobody"));
ui.drag(from, to, 4).settle();
assert!(ui.has_label("Invited: Ana"));
```

Escape puts it back. With the keyboard, Space picks up, Tab goes from target to
target and Space lets go; `on_activate` replaces that with something shorter.

## Edit a screen on a design surface

`design_node` gives a view a name. While a `design_surface` is active, the views
in it are not used but pointed at: clicks and keys go to the surface, which says
what was hit by name.

```rust
use silka::prelude::*;

fn editor(_cx: &BuildCtx) -> View {
    let editing = use_signal(|| true);
    let selection = use_signal(|| None);
    let saved = use_signal(|| 0);

    let page = design_node(
        "page",
        column([
            design_node("title", text("Customers").text_color(ColorToken::Label)),
            design_node("save", button("Save").on_press(move || saved.update(|n| *n += 1))),
        ]),
    );
    let surface = design_surface(page)
        .active(editing.get())
        .zoom(1.5)
        .selection(selection.get().map(|tag| selected(tag).name("Button").resizable(true)))
        .on_pointer(move |e| {
            if e.phase == SurfacePhase::Down {
                selection.set(e.innermost().cloned());
            }
        });
    let chosen = selection.get().map_or("nothing".to_string(), |t| t.to_string());
    column([
        View::from(surface),
        text(format!("Selected {chosen}, saved {}", saved.get())).into(),
    ])
    .into()
}

let mut ui = app("Editor").test(editor);
let save = ui.tree().find_tag(&"save".into()).unwrap();
let at = ui.tree().bounds(save).center();
ui.click(at).settle();
assert!(ui.has_label("Selected save, saved 0"), "{}", ui.access_dump());
```

A palette is a list of `drag_source`s. Put a `drop_target` around the surface,
and ask `SurfaceHandle::place` which container the drop belongs in, and where.
The gallery page "Design surface" is a complete small editor.

## Suggest names in a formula

A `combo_box` completes the whole value. Tell it where the caret is and it
completes a word in the middle.

```rust
use silka::prelude::*;

const NAMES: [&str; 3] = ["price", "price_with_tax", "quantity"];

/// Where the word that ends at the caret begins.
fn word_start(value: &str, caret: usize) -> usize {
    let before = value.get(..caret).unwrap_or(value);
    before
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8))
}

fn formula(_cx: &BuildCtx) -> View {
    let value = use_signal(String::new);
    let caret = use_signal(|| 0);
    let list = use_signal(MenuState::new);

    let now = value.get();
    let start = word_start(&now, caret.get());
    let word = now.get(start..caret.get()).unwrap_or("").to_string();
    let hits = NAMES.into_iter().filter(|n| !word.is_empty() && n.starts_with(&word));

    let field = combo_box(now)
        .label("Formula")
        .suggestions(hits)
        .bind(list)
        .on_change(move |s| value.set(s.to_string()))
        .on_caret(move |at| caret.set(at))
        .on_select(move |_, name| {
            value.update(|v| v.replace_range(start..start + word.len(), name));
            caret.set(start + name.len());
        });
    let mut layer = overlay_layer(column([field.field()]));
    for panel in field.overlays() {
        layer = layer.overlay(panel);
    }
    layer.into()
}

use silka::core::input::NamedKey;

let mut ui = app("Formula").test(formula);
ui.click_label("Formula").type_text(" * 2").settle();
ui.key(NamedKey::Home).type_text("qu").settle();
ui.key(NamedKey::ArrowDown).settle();
ui.key(NamedKey::Enter).settle();
assert!(ui.access_dump().contains("\"quantity * 2\""), "{}", ui.access_dump());
// The caret is behind the name, so typing goes on there.
ui.type_text(" + 1").settle();
assert!(ui.access_dump().contains("\"quantity + 1 * 2\""), "{}", ui.access_dump());
```

## Let the user choose a file

`file_field` shows the name and asks; `FileChooser` opens the system's dialog.
Every `app` provides one.

```rust
use silka::platform::file_dialog;
use silka::prelude::*;

fn attachment(cx: &BuildCtx) -> View {
    let files: FileChooser = cx.expect_env();
    let path = use_signal(String::new);
    file_field(path.get())
        .label("Attachment")
        .on_browse(move || {
            let dialog = file_dialog().title("Attachment").filter("PDF", &["pdf"]);
            files.pick_file(dialog, move |p| path.set(p.display().to_string()));
        })
        .on_clear(move || path.set(String::new()))
        .into()
}

// No dialog opens in a test, but it shows that one was asked for.
let mut ui = app("Letter").test(attachment);
ui.click_label("Choose…").settle();
let files: FileChooser = ui.ui().env().unwrap();
assert_eq!(files.pending(), 1);
```

## Share state between pages

`provide` puts a value where every component can read it. Values are found by
type, so wrap signals in a struct of your own.

```rust
use silka::prelude::*;

#[derive(Clone, Copy)]
struct Cart {
    items: Signal<u32>,
}

fn shop(_cx: &BuildCtx) -> View {
    div()
        .child(component("product", |cx| {
            let cart: Cart = cx.expect_env();
            button("Add to cart")
                .on_press(move || cart.items.update(|n| *n += 1))
                .into()
        }))
        .child(component("summary", |cx| {
            let cart: Cart = cx.expect_env();
            text(format!("{} in the cart", cart.items.get())).into()
        }))
        .into()
}

let mut ui = app("Shop")
    .provide(|rt| Cart { items: rt.signal(0) })
    .test(shop);
ui.click_label("Add to cart").settle();
assert!(ui.has_label("1 in the cart"));
```

## Adjust colours and spacing while the app runs

Point the application at a theme file. In a debug build, saving that file updates
the open window; a release build ignores it.

```rust,no_run
use silka::prelude::*;

app("Notes")
    .theme_file(concat!(env!("CARGO_MANIFEST_DIR"), "/theme.silka"))
    .run(|_cx| text("Hello").into())
    .unwrap();
```

```text
color.accent = #7C3AED
radius.md = 10
space.unit = 4
font.body.size = 14
```

This covers values: colours, radii, spacing, control heights and type sizes. New
widgets and changed handlers still need `cargo run`. For a ready list of every
key, write one out with `silka::theme::dev::ThemeFile::write_template`.

Once the values are right, move them into the code, for example with
`.accent(…)`.

## Test a screen

Turn on the `testing` feature for tests, then use `test` where `main` uses `run`:

```toml
[dev-dependencies]
silka = { version = "0.1", features = ["testing"] }
```

```rust
use silka::prelude::*;

fn greeting(_cx: &BuildCtx) -> View {
    let name = use_signal(String::new);
    div()
        .child(
            text_field(name.get())
                .key("name")
                .label("Name")
                .on_change(move |s| name.set(s.to_string())),
        )
        .child(text(format!("Hello, {}", name.get())))
        .into()
}

let mut ui = app("Greeting").test(greeting);
ui.click_label("Name").type_text("Ada").settle();
assert!(ui.has_label("Hello, Ada"), "{}", ui.access_dump());
```

Everything is found by the name a screen reader announces, so a control a test
cannot find is one a blind user cannot either.

## Give the application an icon

Put a square PNG of at least 512 pixels next to `Cargo.toml`:

```rust,ignore
app("Editor")
    .icon(include_bytes!("../icon.png"))
    .run(window)
```

It shows in the Dock on macOS and in the title bar and taskbar on Windows and
X11. The icons an installer needs, and the one Wayland shows, are files made
from the same PNG: see [Releasing](RELEASE.md).

## Reach the operating system

Menus, tray icons, file dialogs, notifications and the clipboard are in
`silka::platform`. Window options that `app` has no method for go through
`window`:

```rust,no_run
use silka::platform::{file_dialog, FileStore};
use silka::prelude::*;

app("Editor")
    // Reopen where the user left the window.
    .window(|w| w.restore_state(FileStore::for_app("Editor")))
    .run(|_cx| {
        let path = use_signal(|| "No file".to_string());
        div()
            .child(text(path.get()))
            .child(button("Open…").on_press(move || {
                if let Some(file) = file_dialog().pick_file() {
                    path.set(file.display().to_string());
                }
            }))
            .into()
    })
    .unwrap();
```

The [`native_tail`](../crates/platform/examples/native_tail.rs) example shows the
rest.
