//! JavaScript `alert`, `confirm` and `prompt` (P2 minimum): an `NSAlert`, as a sheet on the
//! view's window when it has one, else app-modal.
//!
//! The alert names the site that asks (`<host> says`), so a page cannot pass its text off as the
//! browser's. WebKit's completion handler is called **exactly once**: by the button, or, if the
//! alert never answers (its window closed, the handler was dropped, a panic), by `Answer`'s drop
//! with the cancel answer (`alert`: OK, `confirm`: false, `prompt`: nil).

#![allow(unsafe_code)]

use std::cell::Cell;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSModalResponse, NSTextField};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::{WKFrameInfo, WKWebView};

use crate::wk;

/// WebKit's completion handler for one dialog, until it is answered.
pub(crate) enum Answer {
    Alert(RcBlock<dyn Fn()>),
    Confirm(RcBlock<dyn Fn(Bool)>),
    Prompt(RcBlock<dyn Fn(*mut objc2_foundation::NSString)>),
}

/// An `Answer` that answers on drop if nobody did.
struct Once {
    answer: Option<Answer>,
    field: Option<Retained<NSTextField>>,
}

impl Once {
    /// Answers: `ok` is the first button (OK).
    fn answer(&mut self, ok: bool) {
        let Some(answer) = self.answer.take() else {
            return;
        };
        match answer {
            Answer::Alert(done) => done.call(()),
            Answer::Confirm(done) => done.call((Bool::new(ok),)),
            Answer::Prompt(done) => {
                let text = self.field.as_ref().filter(|_| ok).map(|f| f.stringValue());
                let ptr = text
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |t| Retained::as_ptr(t).cast_mut());
                done.call((ptr,));
            }
        }
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        // A drop can run from WebKit's side (the sheet block released), so it is guarded too.
        wk::guard(|| self.answer(false));
    }
}

/// Shows the dialog for `web` and answers through `answer` (see the module docs). `text` is the
/// prompt's default text (`None`: no text field).
pub(crate) fn show(
    web: &WKWebView,
    frame: &WKFrameInfo,
    message: &NSString,
    text: Option<String>,
    answer: Answer,
) {
    let mut once = Once {
        answer: Some(answer),
        field: None,
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return; // `once` answers on drop
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!("{} says", site(frame))));
    alert.setInformativeText(message);
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    if !matches!(once.answer, Some(Answer::Alert(_))) {
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    }
    if let Some(text) = text {
        let field = NSTextField::textFieldWithString(&NSString::from_str(&text), mtm);
        field.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(300.0, 24.0),
        ));
        alert.setAccessoryView(Some(&field));
        once.field = Some(field);
    }
    match web.window() {
        Some(window) => {
            let pending = Cell::new(Some(once));
            let handler = RcBlock::new(move |response: NSModalResponse| {
                wk::guard(|| {
                    if let Some(mut once) = pending.take() {
                        once.answer(response == NSAlertFirstButtonReturn);
                    }
                })
            });
            alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
        }
        None => {
            let response = alert.runModal();
            once.answer(response == NSAlertFirstButtonReturn);
        }
    }
}

/// The host of the frame that asks, or "This page" for one without (a `file:` page).
fn site(frame: &WKFrameInfo) -> String {
    // SAFETY: property reads of live objects on the main thread.
    let host = unsafe { frame.securityOrigin().host() }.to_string();
    if host.is_empty() {
        "This page".to_owned()
    } else {
        host
    }
}
