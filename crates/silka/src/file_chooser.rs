//! [`FileChooser`] — the system's file dialogs, asked for from a view.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use silka_platform::{wake_notifier, FileDialog, NativeWindow};

type Request = Box<dyn FnOnce(Option<&NativeWindow>)>;

/// Opens the system's file dialogs for the views of an application.
///
/// A file dialog blocks until it is answered, so it may not be opened from the
/// callback of a button: the application would stand still in the middle of an
/// event. This takes the request there and opens the dialog at the start of the
/// next frame, attached to the window. Every [`App`](crate::App) provides one.
///
/// ```no_run
/// use silka::platform::file_dialog;
/// use silka::prelude::*;
///
/// app("Letters")
///     .run(|cx| {
///         let files: FileChooser = cx.expect_env();
///         let path = use_signal(String::new);
///         file_field(path.get())
///             .label("Attachment")
///             .on_browse(move || {
///                 let dialog = file_dialog().title("Attachment").filter("PDF", &["pdf"]);
///                 files.pick_file(dialog, move |p| path.set(p.display().to_string()));
///             })
///             .on_clear(move || path.set(String::new()))
///             .into()
///     })
///     .unwrap();
/// ```
///
/// Nothing opens in a test; [`FileChooser::pending`] tells that something was
/// asked for.
#[derive(Clone, Default)]
pub struct FileChooser(Rc<RefCell<Vec<Request>>>);

impl FileChooser {
    /// Ask for one file. `chosen` is not called when the dialog is cancelled.
    pub fn pick_file(&self, dialog: FileDialog<'static>, chosen: impl FnOnce(PathBuf) + 'static) {
        self.ask(dialog, |d| d.pick_file(), chosen);
    }

    /// Ask for one or more files.
    pub fn pick_files(
        &self,
        dialog: FileDialog<'static>,
        chosen: impl FnOnce(Vec<PathBuf>) + 'static,
    ) {
        self.ask(dialog, |d| d.pick_files(), chosen);
    }

    /// Ask for a folder.
    pub fn pick_folder(&self, dialog: FileDialog<'static>, chosen: impl FnOnce(PathBuf) + 'static) {
        self.ask(dialog, |d| d.pick_folder(), chosen);
    }

    /// Ask where to save.
    pub fn save_file(&self, dialog: FileDialog<'static>, chosen: impl FnOnce(PathBuf) + 'static) {
        self.ask(dialog, |d| d.save_file(), chosen);
    }

    /// How many dialogs are waiting to be opened.
    pub fn pending(&self) -> usize {
        self.0.borrow().len()
    }

    fn ask<T: 'static>(
        &self,
        dialog: FileDialog<'static>,
        open: impl FnOnce(FileDialog<'_>) -> Option<T> + 'static,
        chosen: impl FnOnce(T) + 'static,
    ) {
        self.0.borrow_mut().push(Box::new(move |window| {
            let dialog = match window {
                Some(window) => dialog.parent(window.winit()),
                None => dialog,
            };
            if let Some(answer) = open(dialog) {
                chosen(answer);
            }
        }));
        // Nothing on screen changed, so without this there may be no next frame.
        wake_notifier()();
    }

    /// Open what was asked for since the last frame, one after the other.
    pub(crate) fn serve(&self, window: Option<&NativeWindow>) {
        let requests = std::mem::take(&mut *self.0.borrow_mut());
        for request in requests {
            request(window);
        }
    }
}
