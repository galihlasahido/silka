//! Everything an ordinary screen needs, in one import.
//!
//! ```
//! use silka::prelude::*;
//! ```
//!
//! Names are listed one by one instead of being taken wholesale from each
//! crate, because the crates share some: `menu`, `tooltip`, `Date` and `Tick`
//! each exist more than once. What is not here is still one path away, in
//! [`silka::widgets`](crate::widgets), [`silka::core`](crate::core) and the
//! rest.

// The application.
pub use crate::{app, appearance_button, navigation, scaffold, App, FileChooser, ThemeControl};
pub use silka_core::app::{component, BuildCtx};

// State and background work.
pub use silka_core::signals::{use_signal, Key, Runtime, Signal};
pub use silka_core::task::{use_resource, Load};

// Layout.
pub use silka_core::tree::{BoxConstraints, CrossAlign, MainAlign, ViewTag};
pub use silka_core::view::{
    aspect_ratio, center, column, constrained, div, expanded, grid, row, stack, View,
};
pub use silka_core::{Margined, Padded, TextStyled};
pub use silka_widgets::{divider, scroll_view, spacer, split_view, SplitSide};

// Theme.
pub use silka_theme::{
    Appearance, ColorToken, Density, FontToken, Preset, RadiusToken, ShadowToken, SpaceToken, Theme,
};
pub use silka_widgets::active_theme;

// Text, images and small marks.
pub use silka_widgets::{
    avatar, badge, icon, image, progress_bar, progress_circle, skeleton, stat, tag, text,
    BadgeTone, IconName, Trend,
};

// Controls.
pub use silka_widgets::{
    button, button_variant, checkbox, color_picker, combo_box, date_picker, field, file_field,
    form, icon_button, number_field, radio, radio_group, segment, segmented_control, select,
    slider, stepper, switch, text_area, text_field, ButtonVariant,
};

// Containers and navigation.
pub use silka_widgets::{
    accordion, breadcrumb, card, card_body, card_footer, card_header, card_padded, collapsible,
    crumb, pagination, tab, tabs, tool, toolbar,
};

// Data.
pub use silka_widgets::{
    col, list, table, tree, use_list_state, use_table_state, use_tree_state, SelectionMode,
};

// Things that float.
pub use silka_widgets::{
    action, alert, banner, dialog, drawer, hover_card, menu, overlay_layer, popover, sheet, toast,
    toasts, tooltip, use_toast_state, MenuItem, MenuState, ToastTone,
};

// Drag and drop, and editing an interface instead of using it.
pub use silka_widgets::{
    design_node, design_surface, drag_layer, drag_source, drop_target, selected, use_drag_state,
    use_surface_handle, DragItem, DropPhase, Insertion, SurfacePhase,
};

// Charts.
pub use silka_chart::{
    area_chart, bar_chart, donut_chart, gauge_chart, line_chart, pie_chart, scatter_chart,
    sparkline,
};
