//! Demo page: **banner** (`KOMPONEN.md` Tier 4).
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | Four tones, readable without colour | every tone has its own symbol |
//! | Text wraps, buttons stay whole | make the window narrow |
//! | It belongs to the page | dismissing one moves what is below it up |
//! | It is announced | a screen reader says it when it appears |
//!
//! ```text
//! cargo run -p silka-gallery -- --page banner
//! ```

use silka_core::app::BuildCtx;
use silka_core::signals::use_signal;
use silka_core::view::{column, View};
use silka_widgets::{banner, button, ToastTone};

use crate::header;

/// The page title.
pub const TITLE: &str = "Banner";

/// The paragraph under the title.
pub const CAPTION: &str = "A message that stays in the page until it is no \
    longer true. A toast goes away by itself, an alert has to be answered; a \
    banner does neither.";

/// The banner that can be dismissed.
pub const OFFLINE: &str = "You are offline";
/// The button that brings it back.
pub const AGAIN: &str = "Go offline again";

/// The view tree for the whole page.
pub fn page(cx: &BuildCtx) -> View {
    let t = header::start(cx);
    let offline = use_signal(|| true);
    let tries = use_signal(|| 0u32);

    let mut stack: Vec<View> = Vec::new();
    if offline.get() {
        stack.push(
            banner(OFFLINE)
                .key("offline")
                .tone(ToastTone::Warning)
                .message("Changes are kept on this computer and sent later.")
                .on_dismiss(move || offline.set(false))
                .into(),
        );
    } else {
        stack.push(
            button(AGAIN)
                .on_press(move || offline.set(true))
                .key("again")
                .into(),
        );
    }
    stack.push(
        banner("The list could not be refreshed")
            .key("error")
            .tone(ToastTone::Error)
            .message(format!(
                "You are looking at the customers of 09:12. Tried again {} times.",
                tries.get()
            ))
            .action("Try again", move || tries.update(|n| *n += 1))
            .into(),
    );
    stack.push(
        banner("The invoice was sent")
            .key("success")
            .tone(ToastTone::Success)
            .into(),
    );
    stack.push(
        banner("Prices are shown without tax")
            .key("info")
            .message(
                "Tax depends on where the customer lives, and is added on the \
                 last page of the order, together with the cost of delivery.",
            )
            .into(),
    );

    header::page(
        cx,
        &t,
        TITLE,
        CAPTION,
        [column(stack).spacing(t.space(3.0)).into()],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::access::AccessLive;
    use silka_core::signals::Signal;
    use silka_platform::headless_app;
    use silka_theme::Theme;

    #[test]
    fn a_banner_speaks_for_its_texts_and_errors_interrupt() {
        let mut ui = headless_app(Theme::default(), page).sized(800.0, 700.0);
        ui.frame();
        let _: Signal<Theme> = ui.env().unwrap();
        let tree = ui.access_tree();
        let of = |label: &str| tree.find_label(label).expect(label);
        assert_eq!(of(OFFLINE).node.live, AccessLive::Polite);
        let error = of("The list could not be refreshed");
        assert_eq!(error.node.live, AccessLive::Assertive);
        assert!(error.node.value.as_ref().unwrap().contains("09:12"));
        for name in ["Dismiss", "Try again"] {
            assert!(of(name).bounds.size.height >= 44.0, "{name} is too small");
        }
    }
}
