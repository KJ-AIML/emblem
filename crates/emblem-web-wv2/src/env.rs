//! WebView2 runtime detection, user-data folder (R9), profile naming, and async environment
//! creation (P7 W1, ADR-007 §5, Plan Decisions 9–10).

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};

use emblem_primitives::StoreKey;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString,
    ICoreWebView2Environment,
};
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler, take_pwstr,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::wv;

/// WebView2 download page opened via `ShellExecuteW` when the Evergreen runtime is missing (R2:
/// Emblem itself never fetches this URL).
pub const WEBVIEW2_DOWNLOAD_URL: &str =
    "https://developer.microsoft.com/en-us/microsoft-edge/webview2/";

/// Chromium switches for every world.
/// - `--disable-component-update`: no background component updater (R2: Emblem manages its own lists
///   and updates; Windows updates the Evergreen runtime itself). It also ends the intermittent ~5 s
///   first-controller stall of MicrosoftEdge/WebView2Feedback#5796.
/// - `--disable-renderer-backgrounding`: a hidden tab's process keeps its normal priority. Without
///   it that is the lowest priority, so while other programs keep the PC busy a page opened behind
///   took 3 s to load, over 8 s at worst, and an agent's calls there timed out (#136). The tab is still hidden to its page, and its timers are still throttled.
const BROWSER_ARGUMENTS: PCWSTR = w!("--disable-component-update --disable-renderer-backgrounding");

/// Returns the installed Microsoft Edge WebView2 Evergreen Runtime version (e.g. `"158.0.4370.33"`),
/// or `None` if no compatible WebView2 runtime is installed on this PC.
pub fn runtime_version() -> Option<String> {
    let mut raw = PWSTR::null();
    // SAFETY: `GetAvailableCoreWebView2BrowserVersionString` writes a `CoTaskMemAlloc`-allocated
    // wide string into `raw` on success, which `take_pwstr` frees immediately after copying.
    let ok =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut raw).is_ok() };
    if !ok || raw.is_null() {
        return None;
    }
    let version = take_pwstr(raw);
    let trimmed = version.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The WebView2 user-data folder for one Emblem world: `<world profile folder>\WebView2` (ADR-007
/// §5, R9: every test world gets its own isolated user-data folder inside its world folder).
pub fn user_data_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join("WebView2")
}

/// Maps an Emblem [`StoreKey`] to a valid WebView2 `ProfileName` (ASCII alphanumeric + `-` only,
/// max 64 chars). Distinct keys produce distinct profile names.
pub fn profile_name_for(store: &StoreKey) -> String {
    match store {
        StoreKey::World => "Default".to_owned(),
        StoreKey::Profile(profile) => {
            let safe: String = profile
                .as_str()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            format!("emblem-profile-{safe}")
        }
        StoreKey::Space(profile, space) => {
            let safe: String = profile
                .as_str()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            format!("emblem-space-{safe}-{space}")
        }
    }
}

/// Starts asynchronous creation of the world's shared `ICoreWebView2Environment` using
/// `user_data_dir(profile_dir)`. `on_ready` runs on the UI thread inside `wv::guard`.
pub(crate) fn create_environment(
    profile_dir: &Path,
    on_ready: impl FnOnce(Result<ICoreWebView2Environment, String>) + 'static,
) -> Result<(), String> {
    let data_dir = user_data_dir(profile_dir);
    std::fs::create_dir_all(&data_dir).map_err(|e| {
        format!(
            "cannot create WebView2 data dir {}: {e}",
            data_dir.display()
        )
    })?;

    // Ensure STA COM is initialized on the calling thread (harmless if GPUI already called
    // `OleInitialize` / `CoInitializeEx`).
    // SAFETY: standard COM apartment initialization on the UI thread.
    let _com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let options: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions =
        CoreWebView2EnvironmentOptions::default().into();
    // SAFETY: `options` is a valid `ICoreWebView2EnvironmentOptions` created above.
    let _args = unsafe { options.SetAdditionalBrowserArguments(BROWSER_ARGUMENTS) };
    let user_data = HSTRING::from(data_dir.as_os_str());
    let mut done = Some(on_ready);

    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
            wv::guard(|| {
                let Some(cb) = done.take() else {
                    return;
                };
                match (result, env) {
                    (Ok(()), Some(env)) => cb(Ok(env)),
                    (Err(e), _) => cb(Err(format!("WebView2 environment failed: {e}"))),
                    (Ok(()), None) => cb(Err("WebView2 environment returned null".to_owned())),
                }
            });
            Ok(())
        }));

    // SAFETY: `user_data` is a live NUL-terminated `HSTRING`, `options` is a valid COM
    // `ICoreWebView2EnvironmentOptions`, and `handler` is a valid COM completion handler whose
    // body is wrapped in `wv::guard`.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR::from_raw(user_data.as_ptr()),
            &options,
            &handler,
        )
    }
    .map_err(|e| format!("CreateCoreWebView2EnvironmentWithOptions failed: {e}"))
}

/// Queries `ICoreWebView2Environment10` (for `CreateCoreWebView2ControllerWithOptions` / profiles).
pub(crate) fn as_env10(
    env: &ICoreWebView2Environment,
) -> Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment10> {
    env.cast().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{ProfileId, SpaceId};

    #[test]
    fn runtime_version_is_detected_on_windows_11() {
        let ver = runtime_version().expect("WebView2 Evergreen runtime must be present on this PC");
        assert!(
            ver.split('.').all(|part| part.parse::<u32>().is_ok()),
            "unexpected WebView2 version: {ver:?}"
        );
    }

    #[test]
    fn user_data_dir_lives_inside_the_world_profile_folder() {
        let world = Path::new(r"C:\Users\me\AppData\Local\Emblem (t1)");
        assert_eq!(user_data_dir(world), world.join("WebView2"));
    }

    #[test]
    fn profile_names_are_valid_and_distinct() {
        let p2 = ProfileId::parse("p2").unwrap();
        let w = profile_name_for(&StoreKey::World);
        let p = profile_name_for(&StoreKey::Profile(p2.clone()));
        let s = profile_name_for(&StoreKey::Space(p2, SpaceId::from_raw(3)));
        assert_eq!(w, "Default");
        assert_ne!(w, p);
        assert_ne!(p, s);
        for name in [&w, &p, &s] {
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "invalid WebView2 profile name: {name}"
            );
        }
    }
}
