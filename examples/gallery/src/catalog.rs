//! The gallery's **page catalogue**: which demo pages exist, what they are
//! called, where they sit in `KOMPONEN.md`'s tier list, and how to build each
//! one.
//!
//! This module exists so that adding a component to the gallery is a
//! **one-line change**: add a variant, give it a slug, a title and a tier, and
//! point [`Page::view`] at its page function. The sidebar, the `--page`
//! command line argument, and the tests all read from here, so a page can
//! never be reachable through one of them and invisible to the others — the
//! failure mode that turns a gallery into a graveyard of forgotten demos
//! (REKOMENDASI §9.9).
//!
//! Two things deliberately do **not** live here:
//!
//! - the pages themselves — each one is its own module, and this file only
//!   knows the name of their `page()` function;
//! - anything visual — grouping is a *fact about the catalogue*
//!   (`KOMPONEN.md`), not a design decision, so no color or size appears
//!   anywhere in this file.

use silka_core::app::BuildCtx;
use silka_core::view::View;

/// Where a page sits in the `KOMPONEN.md` tier list.
///
/// This is what the sidebar groups by, and the order of [`Group::ALL`] is
/// the order the groups appear in — a reader scrolling the sidebar walks the
/// catalogue in dependency order, exactly as the document does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// The reactive lifecycle itself: pages that prove the machinery, not a
    /// component.
    Foundation,
    /// Tier 0 — primitives (text, container, corners, shadows).
    Primitives,
    /// Tier 1 — layout and scrolling.
    Layout,
    /// Tier 2 — the basic controls every application needs.
    Controls,
    /// Tier 3 — navigation and application structure.
    Navigation,
    /// Tier 4 — overlays and feedback.
    Overlay,
    /// Tier 5 — data display.
    Data,
    /// Tier 6 — advanced components driven by a flagship application's needs.
    Advanced,
    /// Motion: the spring system the whole design system transitions on.
    Motion,
}

impl Group {
    /// Every group, in sidebar order.
    pub const ALL: [Group; 9] = [
        Group::Foundation,
        Group::Primitives,
        Group::Layout,
        Group::Controls,
        Group::Navigation,
        Group::Overlay,
        Group::Data,
        Group::Advanced,
        Group::Motion,
    ];

    /// The group heading shown in the sidebar.
    pub fn title(self) -> &'static str {
        match self {
            Group::Foundation => "Foundations",
            Group::Primitives => "Tier 0 · Primitives",
            Group::Layout => "Tier 1 · Layout",
            Group::Controls => "Tier 2 · Controls",
            Group::Navigation => "Tier 3 · Navigation",
            Group::Overlay => "Tier 4 · Overlay",
            Group::Data => "Tier 5 · Data",
            Group::Advanced => "Tier 6 · Advanced",
            Group::Motion => "Motion",
        }
    }
}

/// One demo page of the gallery.
///
/// Every variant is a page that lives **inside the shell** — it hands back a
/// view tree and is therefore driven by the reactive lifecycle. The two older
/// pages that assemble a `Scene` by hand (the typography specimen and the
/// corner comparison) are not part of this enum; they hang off
/// `ScenePage` in `main.rs` and are reachable only through `--page`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    /// Tier 0: the type scale, corner shapes, and layered shadows as views.
    Primitives,
    /// Tier 0/1: spacer, divider, stack, align/center, aspect ratio, image and
    /// icon — the primitives every other page is quietly built out of.
    Layout,
    /// The end-to-end counter — the smallest complete proof of the lifecycle.
    Counter,
    /// The card grid driven entirely through the reactive lifecycle.
    Reactive,
    /// The utility vocabulary of §2.6 as a living reference.
    Utility,
    /// Tier 2: the `button` catalogue (five variants, every state).
    Button,
    /// Tier 2: the `text_field` catalogue (caret, selection, IME).
    TextField,
    /// Tier 2: the `text_area` catalogue (soft wrap, goal column, gutter).
    TextArea,
    /// Tier 2: the `checkbox` catalogue (including indeterminate).
    Checkbox,
    /// Tier 2: the `switch` catalogue (a thumb you can drag).
    Switch,
    /// Tier 2: the `slider` catalogue (steps, range, keyboard).
    Slider,
    /// Tier 2: the `select` catalogue (anchored popup, typeahead).
    Select,
    /// Tier 2: files dropped on the window or picked in the native chooser.
    FileUpload,
    /// Tier 2: the `file_field`.
    FileField,
    /// Tier 3: the `tabs` catalogue (three variants on one engine).
    Tabs,
    /// Tier 3: the in-app `menu` catalogue (dropdown + context menu).
    Menu,
    /// Tier 4: modal dialogs and alerts on the overlay system.
    Dialog,
    /// Tier 4: the macOS `sheet`, hinged to the top edge.
    Sheet,
    /// Tier 4: `popover` — a panel with an arrow that points at its trigger.
    Popover,
    /// Tier 4: `tooltip` — the wait is the component.
    Tooltip,
    /// Tier 4: `hover_card` — the preview you are allowed to move into.
    HoverCard,
    /// Tier 4: `drawer` — a full-height panel on a window edge.
    Drawer,
    /// Tier 4: the `toast` stack.
    Toast,
    /// Tier 4: the `banner`, a message in the page.
    Banner,
    /// Tier 4: the `badge` tone matrix.
    Badge,
    /// Tier 4: determinate and indeterminate `progress`.
    Progress,
    /// Tier 4: the `skeleton` placeholder and its shimmer.
    Skeleton,
    /// Tier 1: `scroll_view` — rubber banding, momentum, overlay scrollbars.
    Scroll,
    /// Tier 1: the **virtualized** list.
    List,
    /// Tier 5: the `card` surface vocabulary.
    Card,
    /// Tier 5: the `stat` tile.
    Stat,
    /// Tier 5: `accordion` / `collapsible`.
    Accordion,
    /// Tier 5: the `tag` chip — what a badge is not.
    Tag,
    /// Tier 5: `avatar` and `avatar_group`.
    Avatar,
    /// Tier 5: the `calendar` grid, and the i18n trap it closes.
    Calendar,
    /// Tier 5: the `date_picker` field plus its calendar.
    DatePicker,
    /// Tier 5: the `color_picker` palette.
    ColorPicker,
    /// Tier 5: the **virtualized** table.
    Table,
    /// Tier 5: the **virtualized** tree (outline view).
    Tree,
    /// Tier 5: the `silka-chart` catalogue.
    Chart,
    /// Tier 6: the rich text editor.
    Wysiwyg,
    /// Tier 6: drag and drop inside a window.
    DragDrop,
    /// Tier 6: the design surface, as a small visual editor.
    DesignSurface,
    /// The interactive spring playground.
    Animation,
}

impl Page {
    /// Every page, in sidebar order (grouped by tier).
    pub const ALL: [Page; 44] = [
        Page::Counter,
        Page::Reactive,
        Page::Utility,
        Page::Primitives,
        Page::Layout,
        Page::Scroll,
        Page::List,
        Page::Button,
        Page::TextField,
        Page::TextArea,
        Page::Checkbox,
        Page::Switch,
        Page::Slider,
        Page::Select,
        Page::FileUpload,
        Page::FileField,
        Page::Tabs,
        Page::Menu,
        Page::Dialog,
        Page::Sheet,
        Page::Popover,
        Page::Tooltip,
        Page::HoverCard,
        Page::Drawer,
        Page::Toast,
        Page::Banner,
        Page::Badge,
        Page::Progress,
        Page::Skeleton,
        Page::Card,
        Page::Stat,
        Page::Accordion,
        Page::Tag,
        Page::Avatar,
        Page::Calendar,
        Page::DatePicker,
        Page::ColorPicker,
        Page::Table,
        Page::Tree,
        Page::Chart,
        Page::Wysiwyg,
        Page::DragDrop,
        Page::DesignSurface,
        Page::Animation,
    ];

    /// The page that opens when the gallery is started without arguments.
    pub const INITIAL: Page = Page::Primitives;

    /// The canonical name used by `--page` and as the component key of the
    /// content area.
    ///
    /// Because it is also the component key, two pages sharing a slug would
    /// share their state as well — which is why a test pins them to be unique.
    pub fn slug(self) -> &'static str {
        match self {
            Page::Primitives => "primitives",
            Page::Layout => "layout",
            Page::Counter => "counter",
            Page::Reactive => "reactive",
            Page::Utility => "utility",
            Page::Button => "button",
            Page::TextField => "text-field",
            Page::TextArea => "text-area",
            Page::Checkbox => "checkbox",
            Page::Switch => "switch",
            Page::Slider => "slider",
            Page::Select => "select",
            Page::FileUpload => "file-upload",
            Page::FileField => "file-field",
            Page::Banner => "banner",
            Page::Stat => "stat",
            Page::DragDrop => "drag-drop",
            Page::DesignSurface => "design-surface",
            Page::Tabs => "tabs",
            Page::Menu => "menu",
            Page::Dialog => "dialog",
            Page::Sheet => "sheet",
            Page::Popover => "popover",
            Page::Tooltip => "tooltip",
            Page::HoverCard => "hover-card",
            Page::Drawer => "drawer",
            Page::Toast => "toast",
            Page::Badge => "badge",
            Page::Progress => "progress",
            Page::Skeleton => "skeleton",
            Page::Card => "card",
            Page::Accordion => "accordion",
            Page::Tag => "tag",
            Page::Avatar => "avatar",
            Page::Calendar => "calendar",
            Page::DatePicker => "date-picker",
            Page::ColorPicker => "color-picker",
            Page::Scroll => "scroll",
            Page::List => "list",
            Page::Table => "table",
            Page::Tree => "tree",
            Page::Chart => "chart",
            Page::Wysiwyg => "wysiwyg",
            Page::Animation => "spring",
        }
    }

    /// The label shown in the sidebar — also the a11y name of its nav button,
    /// so what a test clicks is exactly what a screen reader announces (§3.8).
    pub fn title(self) -> &'static str {
        match self {
            Page::Primitives => "Text & containers",
            Page::Layout => crate::layout::TITLE,
            Page::Counter => "Counter",
            Page::Reactive => "Reactive grid",
            Page::Utility => "Utility vocabulary",
            Page::Button => "Button",
            Page::TextField => "Text field",
            Page::TextArea => "Text area",
            Page::Checkbox => "Checkbox",
            Page::Switch => "Switch",
            Page::Slider => "Slider",
            Page::Select => "Select",
            Page::FileUpload => crate::file_upload::TITLE,
            Page::FileField => crate::file_field::TITLE,
            Page::Banner => crate::banner::TITLE,
            Page::Stat => crate::stat::TITLE,
            Page::DragDrop => crate::drag_drop::TITLE,
            Page::DesignSurface => crate::design_surface::TITLE,
            Page::Tabs => "Tabs",
            Page::Menu => "Menu & context menu",
            Page::Dialog => "Dialog & alert",
            Page::Sheet => crate::sheet::TITLE,
            Page::Popover => crate::popover::TITLE,
            Page::Tooltip => crate::tooltip::TITLE,
            Page::HoverCard => crate::hover_card::TITLE,
            Page::Drawer => crate::drawer::TITLE,
            Page::Toast => crate::toast::TITLE,
            Page::Badge => crate::badge::TITLE,
            Page::Progress => crate::progress::TITLE,
            Page::Skeleton => crate::skeleton::TITLE,
            Page::Card => crate::card::TITLE,
            Page::Accordion => crate::accordion::TITLE,
            Page::Tag => crate::tag::TITLE,
            Page::Avatar => crate::avatar::TITLE,
            Page::Calendar => crate::calendar::TITLE,
            Page::DatePicker => crate::date_picker::TITLE,
            Page::ColorPicker => crate::color_picker::TITLE,
            Page::Scroll => "Scroll view",
            Page::List => "List (virtual)",
            Page::Table => "Table (virtual)",
            Page::Tree => "Tree (virtual)",
            Page::Chart => "Chart",
            Page::Wysiwyg => "WYSIWYG editor",
            Page::Animation => "Spring",
        }
    }

    /// The tier this page belongs to.
    pub fn group(self) -> Group {
        match self {
            Page::Counter | Page::Reactive | Page::Utility => Group::Foundation,
            Page::Primitives => Group::Primitives,
            Page::Layout | Page::Scroll | Page::List => Group::Layout,
            Page::Button
            | Page::TextField
            | Page::TextArea
            | Page::Checkbox
            | Page::Switch
            | Page::Slider
            | Page::Select
            | Page::FileUpload
            | Page::FileField => Group::Controls,
            Page::Tabs | Page::Menu => Group::Navigation,
            Page::Dialog
            | Page::Sheet
            | Page::Popover
            | Page::Tooltip
            | Page::HoverCard
            | Page::Drawer
            | Page::Toast
            | Page::Banner
            | Page::Badge
            | Page::Progress
            | Page::Skeleton => Group::Overlay,
            Page::Card
            | Page::Stat
            | Page::Accordion
            | Page::Tag
            | Page::Avatar
            | Page::Calendar
            | Page::DatePicker
            | Page::ColorPicker
            | Page::Table
            | Page::Tree
            | Page::Chart => Group::Data,
            Page::Wysiwyg | Page::DragDrop | Page::DesignSurface => Group::Advanced,
            Page::Animation => Group::Motion,
        }
    }

    /// True when the page manages its own vertical space and must therefore be
    /// handed a **bounded** box.
    ///
    /// The shell wraps every other page in a `scroll_view` so that a long
    /// catalogue is still reachable in a small window. Three kinds of page may
    /// not be wrapped:
    ///
    /// - pages that scroll already (`scroll_view`, `list`, `table`, `chart`) —
    ///   nesting two scroll containers on the same axis is a usability bug, not
    ///   a feature;
    /// - pages built out of `expanded()` (the reactive grid), because a
    ///   scrolling parent hands down an unbounded main axis and a flex child
    ///   cannot divide up infinity;
    /// - pages with an overlay layer (dialog, select), whose panel would be
    ///   **clipped** by the viewport it sits inside.
    pub fn scrolls_itself(self) -> bool {
        matches!(
            self,
            Page::Scroll
                | Page::List
                | Page::Table
                | Page::Tree
                | Page::Chart
                | Page::Reactive
                | Page::Dialog
                | Page::Sheet
                | Page::Popover
                | Page::Tooltip
                | Page::HoverCard
                | Page::Drawer
                | Page::Toast
                | Page::DatePicker
                | Page::Select
                | Page::Menu
                | Page::Wysiwyg
                | Page::DragDrop
                | Page::DesignSurface
        )
    }

    /// Resolve a `--page` argument, including the aliases the older gallery
    /// accepted.
    pub fn from_name(name: &str) -> Option<Page> {
        Some(match name {
            "primitives" => Page::Primitives,
            "layout" | "media" => Page::Layout,
            "counter" => Page::Counter,
            "reactive" => Page::Reactive,
            "utility" => Page::Utility,
            "button" => Page::Button,
            "text-field" | "text_field" => Page::TextField,
            "text-area" | "text_area" | "textarea" => Page::TextArea,
            "checkbox" => Page::Checkbox,
            "switch" | "toggle" => Page::Switch,
            "slider" => Page::Slider,
            "select" | "dropdown" => Page::Select,
            "file-upload" | "file_upload" | "upload" => Page::FileUpload,
            "file-field" | "file_field" => Page::FileField,
            "banner" => Page::Banner,
            "stat" => Page::Stat,
            "drag-drop" | "drag_drop" => Page::DragDrop,
            "design-surface" | "design_surface" => Page::DesignSurface,
            "tabs" | "tab" => Page::Tabs,
            "menu" | "context-menu" | "context_menu" => Page::Menu,
            "dialog" | "alert" => Page::Dialog,
            "sheet" => Page::Sheet,
            "popover" => Page::Popover,
            "tooltip" | "tip" => Page::Tooltip,
            "hover-card" | "hover_card" | "hovercard" => Page::HoverCard,
            "drawer" => Page::Drawer,
            "toast" => Page::Toast,
            "badge" => Page::Badge,
            "progress" => Page::Progress,
            "skeleton" => Page::Skeleton,
            "card" => Page::Card,
            "accordion" | "collapsible" => Page::Accordion,
            "tag" | "chip" => Page::Tag,
            "avatar" => Page::Avatar,
            "calendar" => Page::Calendar,
            "date-picker" | "date_picker" | "datepicker" => Page::DatePicker,
            "color-picker" | "color_picker" | "colorpicker" => Page::ColorPicker,
            "scroll" | "scroll_view" => Page::Scroll,
            "list" => Page::List,
            "table" => Page::Table,
            "tree" | "outline" => Page::Tree,
            "chart" => Page::Chart,
            "wysiwyg" | "editor" | "rich-text" => Page::Wysiwyg,
            "spring" | "animation" => Page::Animation,
            _ => return None,
        })
    }

    /// Build this page's view tree.
    ///
    /// The single place that maps a catalogue entry to a page module. Every
    /// arm has the same shape on purpose: a page is a plain function of
    /// `(&BuildCtx, &Fonts)`, so the shell needs no per-page special case.
    pub fn view(self, cx: &BuildCtx) -> View {
        match self {
            Page::Primitives => crate::primitives::page(cx),
            Page::Layout => crate::layout::page(cx),
            Page::Counter => crate::counter::page(cx),
            Page::Reactive => crate::reactive::page(cx),
            Page::Utility => crate::utility::page(cx),
            Page::Button => crate::button::page(cx),
            Page::TextField => crate::text_field::page(cx),
            Page::TextArea => crate::text_area::page(cx),
            Page::Checkbox => crate::checkbox::page(cx),
            Page::Switch => crate::switch::page(cx),
            Page::Slider => crate::slider::page(cx),
            Page::Select => crate::select::page(cx),
            Page::FileUpload => crate::file_upload::page(cx),
            Page::FileField => crate::file_field::page(cx),
            Page::Banner => crate::banner::page(cx),
            Page::Stat => crate::stat::page(cx),
            Page::DragDrop => crate::drag_drop::page(cx),
            Page::DesignSurface => crate::design_surface::page(cx),
            Page::Tabs => crate::tabs::page(cx),
            Page::Menu => crate::menu::page(cx),
            Page::Dialog => crate::dialog::page(cx),
            Page::Sheet => crate::sheet::page(cx),
            Page::Popover => crate::popover::page(cx),
            Page::Tooltip => crate::tooltip::page(cx),
            Page::HoverCard => crate::hover_card::page(cx),
            Page::Drawer => crate::drawer::page(cx),
            Page::Toast => crate::toast::page(cx),
            Page::Badge => crate::badge::page(cx),
            Page::Progress => crate::progress::page(cx),
            Page::Skeleton => crate::skeleton::page(cx),
            Page::Card => crate::card::page(cx),
            Page::Accordion => crate::accordion::page(cx),
            Page::Tag => crate::tag::page(cx),
            Page::Avatar => crate::avatar::page(cx),
            Page::Calendar => crate::calendar::page(cx),
            Page::DatePicker => crate::date_picker::page(cx),
            Page::ColorPicker => crate::color_picker::page(cx),
            Page::Scroll => crate::scroll_view::page(cx),
            Page::List => crate::list::page(cx),
            Page::Table => crate::table::page(cx),
            Page::Tree => crate::tree::page(cx),
            Page::Chart => crate::chart::page(cx),
            Page::Wysiwyg => crate::wysiwyg::page(cx),
            Page::Animation => crate::spring::page(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_page_has_a_unique_slug() {
        let mut look = HashSet::new();
        for h in Page::ALL {
            assert!(
                look.insert(h.slug()),
                "slug '{}' is used by two pages — both would share state \
                 because the slug is also the component key",
                h.slug()
            );
        }
    }

    #[test]
    fn every_page_has_a_unique_title() {
        let mut look = HashSet::new();
        for h in Page::ALL {
            assert!(
                look.insert(h.title()),
                "title '{}' is used by two pages: a screen reader cannot tell \
                 their navigation buttons apart",
                h.title()
            );
        }
    }

    /// The sidebar only renders pages whose group is in `Group::ALL`, so a
    /// page whose group is missing from that list would silently disappear.
    #[test]
    fn every_page_belongs_to_one_of_the_sidebar_groups() {
        for h in Page::ALL {
            assert!(
                Group::ALL.contains(&h.group()),
                "{} will never appear in the sidebar",
                h.title()
            );
        }
    }

    #[test]
    fn every_group_is_used() {
        for k in Group::ALL {
            assert!(
                Page::ALL.iter().any(|h| h.group() == k),
                "group '{}' is empty",
                k.title()
            );
        }
    }

    #[test]
    fn a_slug_can_be_used_as_an_argument() {
        for h in Page::ALL {
            assert_eq!(
                Page::from_name(h.slug()),
                Some(h),
                "--page {} is not recognised",
                h.slug()
            );
        }
    }

    #[test]
    fn the_old_aliases_are_still_recognised() {
        // The aliases the gallery accepted before the shell existed; breaking
        // them would break every note and script that already uses them.
        for (alias, page) in [
            ("toggle", Page::Switch),
            ("dropdown", Page::Select),
            ("scroll_view", Page::Scroll),
            ("textarea", Page::TextArea),
            ("outline", Page::Tree),
            ("animation", Page::Animation),
            ("tab", Page::Tabs),
            ("alert", Page::Dialog),
        ] {
            assert_eq!(Page::from_name(alias), Some(page), "alias {alias}");
        }
    }

    /// Every Tier 4 component of `KOMPONEN.md` has a page, and every one of
    /// them is filed under Tier 4.
    ///
    /// The roster is written out by hand on purpose: that is what turns
    /// "someone shipped a component and forgot the gallery" into a red test
    /// instead of an omission nobody notices for a year (REKOMENDASI §9.9).
    /// `dialog` and `alert` share one page, which is why the list has nine
    /// entries and the document's table has ten rows.
    #[test]
    fn every_tier_4_component_has_a_page() {
        for slug in [
            "dialog",
            "sheet",
            "popover",
            "tooltip",
            "toast",
            "progress",
            "skeleton",
            "banner",
            "badge",
            "hover-card",
            "drawer",
        ] {
            let h = Page::from_name(slug)
                .unwrap_or_else(|| panic!("Tier 4 '{slug}' has no gallery page"));
            assert_eq!(h.group(), Group::Overlay, "{slug} is in the wrong group");
            assert!(Page::ALL.contains(&h), "{slug} is not in the sidebar");
        }
    }

    /// The same pin for Tier 5. `chart` lives in its own crate and keeps its
    /// own page; everything else here is a `silka-widgets` component.
    #[test]
    fn every_tier_5_component_has_a_page() {
        for slug in [
            "table",
            "tree",
            "card",
            "stat",
            "accordion",
            "avatar",
            "tag",
            "calendar",
            "date-picker",
            "color-picker",
            "chart",
        ] {
            let h = Page::from_name(slug)
                .unwrap_or_else(|| panic!("Tier 5 '{slug}' has no gallery page"));
            assert_eq!(h.group(), Group::Data, "{slug} is in the wrong group");
            assert!(Page::ALL.contains(&h), "{slug} is not in the sidebar");
        }
    }

    /// A page that mounts an overlay layer must be handed a **bounded** box,
    /// or its panel is clipped by the scroll viewport the shell would
    /// otherwise wrap it in.
    #[test]
    fn a_page_with_overlays_manages_its_own_space() {
        for slug in [
            "dialog",
            "sheet",
            "popover",
            "tooltip",
            "hover-card",
            "drawer",
            "toast",
            "date-picker",
            "select",
            "menu",
        ] {
            let h = Page::from_name(slug).expect(slug);
            assert!(
                h.scrolls_itself(),
                "'{slug}' mounts an overlay layer but is still wrapped in a scroll_view: its panel would be clipped by the viewport"
            );
        }
    }

    /// The two pages that predate the widget layer are reached through
    /// `--page` and are **not** catalogue entries; a slug shadowing one of them
    /// would make them unreachable without anyone noticing.
    #[test]
    fn the_old_scene_page_names_are_not_taken_by_the_catalogue() {
        for name in ["cards", "text", "typography"] {
            assert_eq!(
                Page::from_name(name),
                None,
                "'{name}' was taken by the catalogue: the old scene page can no longer be opened"
            );
        }
    }

    #[test]
    fn an_unknown_name_is_rejected_instead_of_becoming_another_page() {
        assert_eq!(Page::from_name("nonsense"), None);
        assert_eq!(Page::from_name(""), None);
    }
}
