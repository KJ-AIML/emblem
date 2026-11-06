//! The installed Safari version (the WebKit the pages run on).
//!
//! Read from Safari's `Info.plist` (`CFBundleShortVersionString`) with
//! `NSPropertyListSerialization`; `NSDictionary dictionaryWithContentsOfFile:` would do the same
//! but is deprecated.

#![allow(unsafe_code)]

use std::path::Path;

use objc2_foundation::{
    NSData, NSDictionary, NSPropertyListReadOptions, NSPropertyListSerialization, NSString,
};

/// Where Safari keeps its bundle information.
pub const SAFARI_INFO_PLIST: &str = "/Applications/Safari.app/Contents/Info.plist";

/// Safari's version (`"27.1"`), or `None` when Safari is missing or its plist is unreadable.
pub fn version() -> Option<String> {
    version_at(Path::new(SAFARI_INFO_PLIST))
}

/// `CFBundleShortVersionString` of the property list at `path`.
pub fn version_at(path: &Path) -> Option<String> {
    let data = NSData::dataWithContentsOfFile(&NSString::from_str(path.to_str()?))?;
    // SAFETY: `data` is a live NSData; a null `format` pointer is allowed ("pass NULL if you do
    // not need the format") and nothing is written through it.
    let plist = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListReadOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let info = plist.downcast::<NSDictionary>().ok()?;
    let key = NSString::from_str("CFBundleShortVersionString");
    let value = info.objectForKey(&key)?;
    let version = value.downcast::<NSString>().ok()?;
    Some(version.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safari_version_parses() {
        if !std::path::Path::new(SAFARI_INFO_PLIST).exists() {
            eprintln!("Safari is not installed: skipped");
            return;
        }
        let version = version().unwrap();
        assert!(
            !version.is_empty() && version.split('.').all(|part| part.parse::<u32>().is_ok()),
            "version {version:?}"
        );
    }

    #[test]
    fn version_at_reads_the_short_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Info.plist");
        std::fs::write(
            &path,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
             <key>CFBundleShortVersionString</key><string>27.1.2</string></dict></plist>\n",
        )
        .unwrap();
        assert_eq!(version_at(&path).as_deref(), Some("27.1.2"));
        assert_eq!(version_at(&dir.path().join("missing.plist")), None);
    }
}
