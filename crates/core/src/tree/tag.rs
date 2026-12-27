//! [`ViewTag`] — the application's own name for a view.
//!
//! A tag is data beside the node, not a node of its own, so tagging changes
//! nothing: not the layout (a tagged `expanded` child still grows), not the
//! drawing, not the accessibility tree. It exists so that a tool built *around*
//! an interface can find the parts of it again: a visual builder selecting a
//! component, an inspector, a guided tour.
//!
//! ```
//! use silka_core::tree::{BoxConstraints, RenderTree, ViewTag};
//! use silka_core::view::{column, fixed, reconcile, tagged};
//! use silka_paint::{Rect, Size};
//!
//! let mut tree = RenderTree::new();
//! reconcile(&mut tree, column([tagged("title", fixed(120.0, 24.0)), fixed(80.0, 20.0).into()]));
//! tree.layout(BoxConstraints::loose(Size::new(200.0, 200.0)));
//!
//! let title = tree.find_tag(&ViewTag::new("title")).unwrap();
//! assert_eq!(tree.bounds(title), Rect::new(0.0, 0.0, 120.0, 24.0));
//! ```

use std::fmt;
use std::rc::Rc;

/// A name the application gave a view, cheap to clone and compare.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewTag(Rc<str>);

impl ViewTag {
    /// A tag with this name.
    pub fn new(name: impl AsRef<str>) -> Self {
        Self(name.as_ref().into())
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ViewTag {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

impl From<String> for ViewTag {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

impl From<&String> for ViewTag {
    fn from(name: &String) -> Self {
        Self::new(name)
    }
}

impl From<&ViewTag> for ViewTag {
    fn from(tag: &ViewTag) -> Self {
        tag.clone()
    }
}

impl fmt::Display for ViewTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ViewTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ViewTag({})", self.0)
    }
}
