//! Refusals WebView2 kept by itself, forgotten.
//!
//! Emblem's settings are the only record of what a site may do (#80): **Allow** is kept there, and
//! **Don't Allow** is kept nowhere, so the site asks again. WebView2 keeps an answer in its own
//! profile unless told not to (`SetSavesInProfile(false)`), and Emblem 0.1.3 and earlier, which
//! refused every camera and microphone request, did not tell it. A site refused then was refused
//! for good: WebView2 answers from its record and never raises `PermissionRequested`, so no later
//! version could ask, and nothing in Settings showed why.
//!
//! So each profile's stored refusals go back to "ask" when the first view of a run opens on it.
//! After that there are none: every request is now answered with `SetSavesInProfile(false)`.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeSet;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_STATE,
    COREWEBVIEW2_PERMISSION_STATE_DEFAULT, COREWEBVIEW2_PERMISSION_STATE_DENY, ICoreWebView2,
    ICoreWebView2_13, ICoreWebView2PermissionRequestedEventArgs,
    ICoreWebView2PermissionRequestedEventArgs3, ICoreWebView2PermissionSetting,
    ICoreWebView2PermissionSettingCollectionView, ICoreWebView2Profile4,
};
use webview2_com::{
    GetNonDefaultPermissionSettingsCompletedHandler, SetPermissionStateCompletedHandler, take_pwstr,
};
use windows::core::{HSTRING, Interface, PWSTR};

use crate::wv;

thread_local! {
    /// The profiles (their folders) looked at in this run.
    static LOOKED: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

/// Is `state` a refusal to forget?
fn is_refusal(state: COREWEBVIEW2_PERMISSION_STATE) -> bool {
    state == COREWEBVIEW2_PERMISSION_STATE_DENY
}

/// The first time a view opens on a profile in this run: its stored refusals go back to "ask".
pub(crate) fn forget_refusals(webview: &ICoreWebView2) {
    let Ok(wv13) = webview.cast::<ICoreWebView2_13>() else {
        return;
    };
    // SAFETY: queries the profile of a live `ICoreWebView2_13` on the UI thread.
    let Ok(profile) = (unsafe { wv13.Profile() }) else {
        return;
    };
    let mut raw = PWSTR::null();
    // SAFETY: reads the live profile's folder into a string `take_pwstr` frees.
    let path_ok = unsafe { profile.ProfilePath(&mut raw) }.is_ok();
    if !path_ok || raw.is_null() || !LOOKED.with(|l| l.borrow_mut().insert(take_pwstr(raw))) {
        return;
    }
    let Ok(profile) = profile.cast::<ICoreWebView2Profile4>() else {
        return; // a runtime too old to say
    };
    let own = profile.clone();
    let handler =
        GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |res, list| {
            wv::guard(|| match (res, list) {
                (Ok(()), Some(list)) => forget_each(&own, &list),
                (Err(e), _) => wv::report(&format!("stored permissions not read: {e}")),
                (Ok(()), None) => {}
            });
            Ok(())
        }));
    // SAFETY: asks the live profile for its stored permissions, answered to a guarded handler.
    let _ok = unsafe { profile.GetNonDefaultPermissionSettings(&handler) };
}

fn forget_each(
    profile: &ICoreWebView2Profile4,
    list: &ICoreWebView2PermissionSettingCollectionView,
) {
    let mut count = 0_u32;
    // SAFETY: reads the live collection's length.
    if unsafe { list.Count(&mut count) }.is_err() {
        return;
    }
    for at in 0..count {
        // SAFETY: `at` is inside the live collection.
        if let Ok(setting) = unsafe { list.GetValueAtIndex(at) } {
            forget(profile, &setting);
        }
    }
}

fn forget(profile: &ICoreWebView2Profile4, setting: &ICoreWebView2PermissionSetting) {
    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
    let mut state = COREWEBVIEW2_PERMISSION_STATE::default();
    let mut raw = PWSTR::null();
    // SAFETY: reads the kind of a live setting.
    let kind_ok = unsafe { setting.PermissionKind(&mut kind) }.is_ok();
    // SAFETY: reads the state of a live setting.
    let state_ok = unsafe { setting.PermissionState(&mut state) }.is_ok();
    if !kind_ok || !state_ok || !is_refusal(state) {
        return;
    }
    // SAFETY: reads the origin of a live setting into a string `take_pwstr` frees.
    if unsafe { setting.PermissionOrigin(&mut raw) }.is_err() || raw.is_null() {
        return;
    }
    let origin = HSTRING::from(take_pwstr(raw));
    let handler = SetPermissionStateCompletedHandler::create(Box::new(|res| {
        wv::guard(|| {
            if let Err(e) = res {
                wv::report(&format!("a stored refusal was not forgotten: {e}"));
            }
        });
        Ok(())
    }));
    // SAFETY: sets one stored permission of the live profile back to "ask", with a guarded handler.
    let _ok = unsafe {
        profile.SetPermissionState(
            kind,
            &origin,
            COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            &handler,
        )
    };
}

/// WebView2 must not keep the answer to this request in its profile.
pub(crate) fn keep_nothing(args: &ICoreWebView2PermissionRequestedEventArgs) {
    if let Ok(args3) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
        // SAFETY: sets a flag of live `PermissionRequested` args.
        let _ok = unsafe { args3.SetSavesInProfile(false) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PERMISSION_STATE_ALLOW;

    #[test]
    fn only_a_refusal_is_forgotten() {
        assert!(is_refusal(COREWEBVIEW2_PERMISSION_STATE_DENY));
        assert!(!is_refusal(COREWEBVIEW2_PERMISSION_STATE_ALLOW));
        assert!(!is_refusal(COREWEBVIEW2_PERMISSION_STATE_DEFAULT));
    }

    /// Every answer to `PermissionRequested` in `view.rs` is one WebView2 does not keep.
    #[test]
    fn no_answer_is_kept_by_webview2() {
        let view = include_str!("view.rs");
        let step = &view[view
            .find("PermissionRequestedEventHandler::create(")
            .unwrap()..];
        let step = &step[..step.find("add_PermissionRequested").unwrap()];
        let keep = step
            .find("crate::permissions::keep_nothing(&args)")
            .unwrap();
        assert!(keep < step.find("SetState(").unwrap());
        assert!(keep < step.find("ask_permission(").unwrap());
    }
}
