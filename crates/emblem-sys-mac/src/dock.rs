//! The Dock tile while downloads run (F8): a badge with how many run, and a progress bar over the
//! app's icon when their size is known. Nothing runs: the plain icon, no badge.
//!
//! The app calls `Dock::show` after each engine call with the state's numbers
//! (`Downloads::running`, `Downloads::progress`); the tile is redrawn only when what it shows
//! changed (`DockLook`: the count, and the share done in whole percents), so a stream of progress
//! events costs at most a hundred redraws, and nothing here runs a timer. Also `reveal_in_finder`:
//! a file selected in a Finder window (`NSWorkspace activateFileViewerSelectingURLs:`).

use std::path::Path;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_app_kit::{
    NSApplication, NSImageView, NSProgressIndicator, NSProgressIndicatorStyle, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};

/// What the tile shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DockLook {
    /// How many downloads run (the badge); 0 is no badge.
    pub running: usize,
    /// The share done, 0 to 100, when known.
    pub percent: Option<u8>,
}

impl DockLook {
    /// The look for `running` downloads that are `fraction` done (0 to 1) together.
    pub fn of(running: usize, fraction: Option<f64>) -> DockLook {
        let percent = fraction.filter(|_| running > 0).map(|f| {
            let p = (f.clamp(0.0, 1.0) * 100.0).floor();
            // 0.0 to 100.0, a whole number: `u8` without `as`.
            (0_u8..=100).find(|n| f64::from(*n) >= p).unwrap_or(100)
        });
        DockLook { running, percent }
    }

    /// The badge's text: the count, or none.
    pub fn badge(self) -> Option<String> {
        (self.running > 0).then(|| self.running.to_string())
    }
}

/// The Dock tile of this app. Keep one for the run.
#[derive(Default)]
pub struct Dock {
    shown: DockLook,
    bar: Option<(Retained<NSView>, Retained<NSProgressIndicator>)>,
}

impl Dock {
    /// Shows `running` downloads, `fraction` done; redraws only when the look changed. Nothing
    /// off the main thread.
    pub fn show(&mut self, running: usize, fraction: Option<f64>) {
        let look = DockLook::of(running, fraction);
        if look == self.shown {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        self.shown = look;
        let tile = NSApplication::sharedApplication(mtm).dockTile();
        let badge = look.badge().map(|b| NSString::from_str(&b));
        tile.setBadgeLabel(badge.as_deref());
        match look.percent {
            Some(percent) => {
                let (view, bar) = self.bar.get_or_insert_with(|| bar_view(mtm));
                bar.setDoubleValue(f64::from(percent));
                if tile.contentView(mtm).is_none() {
                    tile.setContentView(Some(view));
                }
            }
            None => {
                tile.setContentView(None);
            }
        }
        tile.display();
    }
}

/// The app's icon with a bar along its bottom.
fn bar_view(mtm: MainThreadMarker) -> (Retained<NSView>, Retained<NSProgressIndicator>) {
    let size = NSSize::new(128.0, 128.0);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), size);
    let icon = NSApplication::sharedApplication(mtm).applicationIconImage();
    let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
    if let Some(icon) = icon {
        view.setImage(Some(&icon));
    }
    let bar_frame = NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(104.0, 20.0));
    let bar = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), bar_frame);
    bar.setStyle(NSProgressIndicatorStyle::Bar);
    bar.setIndeterminate(false);
    bar.setMinValue(0.0);
    bar.setMaxValue(100.0);
    view.addSubview(&bar);
    (Retained::into_super(Retained::into_super(view)), bar)
}

/// Shows the file at `path` selected in a Finder window. `false` off the main thread, or for a
/// path that is not UTF-8. It opens nothing: the Finder only shows where the file is.
pub fn reveal_in_finder(path: &Path) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Some(text) = path.to_str() else {
        return false;
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    NSWorkspace::sharedWorkspace()
        .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_look_follows_the_numbers() {
        assert_eq!(DockLook::of(0, None), DockLook::default());
        assert_eq!(DockLook::of(0, Some(0.5)).percent, None);
        assert_eq!(DockLook::of(2, None).badge().as_deref(), Some("2"));
        assert_eq!(DockLook::of(1, Some(0.256)).percent, Some(25));
        assert_eq!(DockLook::of(1, Some(1.5)).percent, Some(100));
        assert_eq!(DockLook::of(1, Some(-1.0)).percent, Some(0));
        // A change below a whole percent is no change.
        assert_eq!(DockLook::of(1, Some(0.251)), DockLook::of(1, Some(0.259)));
    }

    #[test]
    fn off_the_main_thread_nothing_happens() {
        let mut dock = Dock::default();
        dock.show(3, Some(0.5));
        // libtest runs this on a worker thread: nothing shown, so nothing remembered either.
        assert_eq!(dock.shown, DockLook::default());
        assert!(!reveal_in_finder(Path::new("/tmp")));
    }
}
