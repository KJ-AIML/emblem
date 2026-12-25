//! Windows Hello, or the Windows password where Hello is not set up (MCP 3h step 4, P4 decision 4):
//! asked for every reveal, every copy and every agent action on a high-risk site, with no reuse
//! window. A PC that can ask for neither is refused (`NotPossible`), and so is an account with no
//! password. The API is `emblem_sys_mac::auth`'s.
//!
//! Windows' own dialogs do the asking, on a thread of their own, because both block. The answer
//! goes back through a channel; the message that wakes the UI thread says nothing, because any
//! program of the same user could post it (`sink`).
//!
//! The password is checked by Windows (`LogonUserW`), the account must be the one running Emblem,
//! and every buffer that held it is cleared.
//!
//! Never called by a test or a test world: those use `EMBLEM_TEST_AUTH` (default deny). Agents
//! never show the real dialog; it is an owner check.

#![allow(unsafe_code)]

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::sync::mpsc;

use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::{
    ERROR_ACCOUNT_RESTRICTION, ERROR_CANCELLED, ERROR_LOGON_FAILURE, ERROR_SUCCESS, HANDLE, HWND,
    LPARAM, LRESULT, WIN32_ERROR, WPARAM,
};
use windows::Win32::Security::Credentials::{
    CRED_PACK_PROTECTED_CREDENTIALS, CREDUI_INFOW, CREDUIWIN_ENUMERATE_CURRENT_USER,
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW,
};
use windows::Win32::Security::{LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, LogonUserW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, WM_APP,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, factory};
use windows_future::IAsyncOperation;

use crate::sink::Sink;
use crate::{pipe, trampoline};

/// What the person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    Allowed,
    Denied,
    /// The PC cannot ask (no Windows Hello and no password, or no window to ask over).
    NotPossible,
}

/// "Look in the channel": the worker's only message.
const WM_LOOK: u32 = WM_APP + 0x51;
/// How many wrong passwords one question takes.
const TRIES: u32 = 3;
/// Characters of a user name and a password, with the null (`CREDUI_MAX_*` are 513 and 256).
const LONGEST: usize = 514;

/// The UI thread's end: the hidden window the workers wake, and where their answers arrive.
struct Desk {
    sink: Sink,
    answers: mpsc::Sender<(u64, AuthResult)>,
}

type Done = Box<dyn FnOnce(AuthResult)>;

thread_local! {
    static DESK: OnceCell<Option<Desk>> = const { OnceCell::new() };
    /// The questions out, by number.
    static ASKING: RefCell<BTreeMap<u64, Done>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Asks the person to prove it is them, saying "Emblem is trying to `reason`"; `done` runs on this
/// thread, which needs a message loop, with the answer. A PC that cannot ask gives `NotPossible`.
pub fn prove(reason: &str, done: impl FnOnce(AuthResult) + 'static) {
    let Some(window) = our_window() else {
        trampoline::report("auth::prove: no window of ours in front to ask over");
        done(AuthResult::NotPossible);
        return;
    };
    let reason = sentence(reason);
    ask_with(move || ask(window, &reason), Box::new(done));
}

/// Runs `question` on a thread of its own and `done` with its answer on this one.
fn ask_with(question: impl FnOnce() -> AuthResult + Send + 'static, done: Done) {
    let out = DESK.with(|desk| {
        desk.get_or_init(open_desk)
            .as_ref()
            .map(|d| (d.answers.clone(), address(d.sink.hwnd())))
    });
    let Some((answers, wake)) = out else {
        done(AuthResult::NotPossible);
        return;
    };
    let id = NEXT.with(|n| {
        let id = n.get();
        n.set(id.wrapping_add(1));
        id
    });
    ASKING.with(|a| a.borrow_mut().insert(id, done));
    let worker = std::thread::Builder::new()
        .name("emblem-auth".to_owned())
        .spawn(move || {
            // A panic in the question is a "can't ask", not a question left open.
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(question))
                .unwrap_or(AuthResult::NotPossible);
            let _sent = answers.send((id, answer));
            // SAFETY: posting is allowed from any thread; the window lives as long as the UI
            // thread, and a dead handle is only an error.
            let _woken =
                unsafe { PostMessageW(Some(window_at(wake)), WM_LOOK, WPARAM(0), LPARAM(0)) };
        });
    if let Err(e) = worker {
        trampoline::report(&format!("auth::prove: no thread to ask on: {e}"));
        answer(id, AuthResult::NotPossible);
    }
}

fn open_desk() -> Option<Desk> {
    let (answers, arrived) = mpsc::channel();
    let sink = Sink::new(move |message, _| {
        if message != WM_LOOK {
            return None;
        }
        while let Ok((id, result)) = arrived.try_recv() {
            answer(id, result);
        }
        Some(LRESULT(0))
    })?;
    Some(Desk { sink, answers })
}

fn answer(id: u64, result: AuthResult) {
    // Taken out first: `done` may ask again.
    if let Some(done) = ASKING.with(|a| a.borrow_mut().remove(&id)) {
        done(result);
    }
}

/// The sentence in Windows' dialog. macOS writes "Emblem is trying to" itself.
fn sentence(reason: &str) -> String {
    format!("Emblem is trying to {reason}.")
}

fn address(window: HWND) -> usize {
    window.0.expose_provenance()
}

fn window_at(address: usize) -> HWND {
    HWND(std::ptr::with_exposed_provenance_mut(address))
}

/// The window the person is in, when it is ours: the dialog belongs to it, so it opens in front.
fn our_window() -> Option<usize> {
    // SAFETY: both only read which window is active.
    let (active, front) = unsafe { (GetActiveWindow(), GetForegroundWindow()) };
    [active, front]
        .into_iter()
        .find(|w| {
            let mut process = 0_u32;
            // SAFETY: `w` may be null or gone, which answers thread 0.
            let thread = unsafe { GetWindowThreadProcessId(*w, Some(&raw mut process)) };
            // SAFETY: both only read this thread's own ids.
            let ours = unsafe { (GetCurrentThreadId(), GetCurrentProcessId()) };
            (thread, process) == ours
        })
        .map(address)
}

/// Windows Hello, else the password. Blocks until the person answers.
fn ask(window: usize, reason: &str) -> AuthResult {
    match hello(window, reason) {
        Ok(Some(answer)) => answer,
        Ok(None) => password(window, reason),
        Err(e) => {
            trampoline::report(&format!("auth: Windows Hello: {e}"));
            password(window, reason)
        }
    }
}

/// What Windows Hello said; `None` when this PC or account has none.
fn hello(window: usize, reason: &str) -> windows::core::Result<Option<AuthResult>> {
    if UserConsentVerifier::CheckAvailabilityAsync()?.join()?
        != UserConsentVerifierAvailability::Available
    {
        return Ok(None);
    }
    let verifier = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
    // SAFETY: a window of this process and a live string; the type asked for is the one the
    // documentation names for this call.
    let asked: IAsyncOperation<UserConsentVerificationResult> = unsafe {
        verifier.RequestVerificationForWindowAsync(window_at(window), &HSTRING::from(reason))?
    };
    Ok(hello_said(asked.join()?))
}

/// `None` (ask for the password) only where Hello could not ask: a person who cancelled, or whom it
/// did not know, has answered.
fn hello_said(result: UserConsentVerificationResult) -> Option<AuthResult> {
    match result {
        UserConsentVerificationResult::Verified => Some(AuthResult::Allowed),
        UserConsentVerificationResult::DeviceNotPresent
        | UserConsentVerificationResult::NotConfiguredForUser
        | UserConsentVerificationResult::DisabledByPolicy
        | UserConsentVerificationResult::DeviceBusy => None,
        _ => Some(AuthResult::Denied),
    }
}

/// Text that held a secret: cleared when dropped.
struct Clearing([u16; LONGEST]);

impl Clearing {
    fn new() -> Clearing {
        Clearing([0; LONGEST])
    }

    /// The text up to its null.
    fn text(&self) -> &[u16] {
        self.0.split(|c| *c == 0).next().unwrap_or_default()
    }
}

impl Drop for Clearing {
    fn drop(&mut self) {
        clear(self.0.as_mut_ptr().cast(), size_of_val(&self.0));
    }
}

/// Zeroes `size` bytes at `memory`, which must be ours to write, and is not optimised away.
fn clear(memory: *mut u8, size: usize) {
    for at in 0..size {
        // SAFETY: the callers pass memory they own, of at least `size` bytes.
        unsafe { memory.add(at).write_volatile(0) };
    }
}

/// What Windows' password dialog gave: the packed credentials, cleared and freed when dropped.
struct Packed {
    memory: *mut core::ffi::c_void,
    size: u32,
}

impl Drop for Packed {
    fn drop(&mut self) {
        if !self.memory.is_null() {
            clear(self.memory.cast(), usize::try_from(self.size).unwrap_or(0));
            // SAFETY: allocated by the dialog for us to free with this, once.
            unsafe { CoTaskMemFree(Some(self.memory)) };
        }
    }
}

/// Asks for the Windows password until it is right, `TRIES` times at most.
fn password(window: usize, reason: &str) -> AuthResult {
    let mut error = ERROR_SUCCESS;
    for _ in 0..TRIES {
        let packed = match prompt(window, reason, error) {
            Ok(packed) => packed,
            Err(ERROR_CANCELLED) => return AuthResult::Denied,
            Err(e) => {
                trampoline::report(&format!("auth: the password dialog: error {}", e.0));
                return AuthResult::NotPossible;
            }
        };
        let Some((user, secret)) = unpack(&packed) else {
            return AuthResult::NotPossible;
        };
        drop(packed);
        match check(&user, &secret) {
            Err(ERROR_LOGON_FAILURE) => error = ERROR_LOGON_FAILURE,
            said => return password_said(said),
        }
    }
    AuthResult::Denied
}

/// `said` is whether the account is the one running Emblem, or why Windows would not sign it in.
/// `ERROR_ACCOUNT_RESTRICTION` is what a right but empty password gives: such an account can prove
/// nothing.
fn password_said(said: Result<bool, WIN32_ERROR>) -> AuthResult {
    match said {
        Ok(true) => AuthResult::Allowed,
        Ok(false) | Err(ERROR_LOGON_FAILURE) => AuthResult::Denied,
        Err(e) => {
            if e != ERROR_ACCOUNT_RESTRICTION {
                trampoline::report(&format!("auth: checking the password: error {}", e.0));
            }
            AuthResult::NotPossible
        }
    }
}

fn prompt(window: usize, reason: &str, error: WIN32_ERROR) -> Result<Packed, WIN32_ERROR> {
    let (title, text) = (HSTRING::from("Emblem"), HSTRING::from(reason));
    let info = CREDUI_INFOW {
        cbSize: u32::try_from(size_of::<CREDUI_INFOW>()).unwrap_or(0),
        hwndParent: window_at(window),
        pszMessageText: PCWSTR(text.as_ptr()),
        pszCaptionText: PCWSTR(title.as_ptr()),
        ..CREDUI_INFOW::default()
    };
    let mut package = 0_u32;
    let mut packed = Packed {
        memory: std::ptr::null_mut(),
        size: 0,
    };
    // SAFETY: `info` and its two strings outlive the call; the three out values are ours.
    let said = WIN32_ERROR(unsafe {
        CredUIPromptForWindowsCredentialsW(
            Some(&raw const info),
            error.0,
            &raw mut package,
            None,
            0,
            &raw mut packed.memory,
            &raw mut packed.size,
            None,
            CREDUIWIN_ENUMERATE_CURRENT_USER,
        )
    });
    if said == ERROR_SUCCESS {
        Ok(packed)
    } else {
        Err(said)
    }
}

/// The user name and password in `packed`; `None` when it holds something else.
fn unpack(packed: &Packed) -> Option<(Clearing, Clearing)> {
    let (mut user, mut secret) = (Clearing::new(), Clearing::new());
    let longest = u32::try_from(LONGEST).ok()?;
    let (mut user_len, mut secret_len) = (longest, longest);
    // SAFETY: `packed` is live and `size` bytes; both buffers are as long as their lengths say.
    unsafe {
        CredUnPackAuthenticationBufferW(
            CRED_PACK_PROTECTED_CREDENTIALS,
            packed.memory,
            packed.size,
            Some(PWSTR(user.0.as_mut_ptr())),
            &raw mut user_len,
            None,
            None,
            Some(PWSTR(secret.0.as_mut_ptr())),
            &raw mut secret_len,
        )
    }
    .inspect_err(|e| trampoline::report(&format!("auth: not a password: {e}")))
    .ok()?;
    Some((user, secret))
}

/// `DOMAIN\user` as (user, domain); a name with no domain is of this PC, and `user@domain` goes
/// whole.
fn split_user(name: &str) -> (&str, Option<&str>) {
    match name.split_once('\\') {
        Some((domain, user)) => (user, Some(domain)),
        None if name.contains('@') => (name, None),
        None => (name, Some(".")),
    }
}

/// Signs `user` in with `secret`, and says whether that is who runs Emblem. The sign-in is undone
/// at once.
fn check(user: &Clearing, secret: &Clearing) -> Result<bool, WIN32_ERROR> {
    let name = String::from_utf16_lossy(user.text());
    let (user, domain) = split_user(&name);
    let user = HSTRING::from(user);
    let domain = domain.map(HSTRING::from);
    let mut token = HANDLE::default();
    // SAFETY: null-terminated strings that outlive the call (`Clearing` is longer than the text it
    // can be given), and a place for the token.
    unsafe {
        LogonUserW(
            &user,
            domain
                .as_ref()
                .map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            PCWSTR(secret.0.as_ptr()),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &raw mut token,
        )
    }
    .map_err(|e| WIN32_ERROR::from_error(&e).unwrap_or(ERROR_CANCELLED))?;
    // `user_of` closes the token.
    let who = pipe::user_of(token);
    Ok(matches!((who, pipe::our_user()), (Ok(a), Ok(b)) if a == b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SendMessageW,
    };

    fn pump_until(done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "no answer in 10 s");
            let mut message = MSG::default();
            // SAFETY: this thread's own message queue.
            while unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                // SAFETY: a message just taken from the queue.
                let _said = unsafe { DispatchMessageW(&raw const message) };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn answers_come_back_to_the_asking_thread_each_to_its_own_question() {
        let here = std::thread::current().id();
        let got = Rc::new(RefCell::new(Vec::new()));
        for answer in [
            AuthResult::Allowed,
            AuthResult::Denied,
            AuthResult::NotPossible,
        ] {
            let got = Rc::clone(&got);
            ask_with(
                move || {
                    assert_ne!(std::thread::current().id(), here);
                    answer
                },
                Box::new(move |said| {
                    assert_eq!(std::thread::current().id(), here);
                    got.borrow_mut().push((answer, said));
                }),
            );
        }
        pump_until(|| got.borrow().len() == 3);
        assert!(got.borrow().iter().all(|(want, said)| want == said));
    }

    #[test]
    fn a_question_that_panics_is_one_that_could_not_be_asked() {
        let got = Rc::new(Cell::new(None));
        let set = Rc::clone(&got);
        ask_with(
            || panic!("a test"),
            Box::new(move |said| set.set(Some(said))),
        );
        pump_until(|| got.get().is_some());
        assert_eq!(got.get(), Some(AuthResult::NotPossible));
    }

    /// Another program can post to the window; nothing it says is an answer.
    #[test]
    fn a_message_alone_answers_nothing() {
        let (let_go, wait) = mpsc::channel::<()>();
        let got = Rc::new(Cell::new(None));
        let set = Rc::clone(&got);
        ask_with(
            move || {
                let _released = wait.recv();
                AuthResult::Denied
            },
            Box::new(move |said| set.set(Some(said))),
        );
        let hwnd = DESK.with(|d| d.get().unwrap().as_ref().unwrap().sink.hwnd());
        for what in 0..4 {
            // SAFETY: a message to our own window, on this thread.
            let _said = unsafe { SendMessageW(hwnd, WM_LOOK, Some(WPARAM(what)), Some(LPARAM(0))) };
        }
        assert_eq!(got.get(), None);
        let_go.send(()).unwrap();
        pump_until(|| got.get().is_some());
        assert_eq!(got.get(), Some(AuthResult::Denied));
    }

    #[test]
    fn only_a_hello_that_could_not_ask_falls_back_to_the_password() {
        use UserConsentVerificationResult as R;
        assert_eq!(hello_said(R::Verified), Some(AuthResult::Allowed));
        for no in [R::Canceled, R::RetriesExhausted, R(99)] {
            assert_eq!(hello_said(no), Some(AuthResult::Denied));
        }
        for cannot in [
            R::DeviceNotPresent,
            R::NotConfiguredForUser,
            R::DisabledByPolicy,
            R::DeviceBusy,
        ] {
            assert_eq!(hello_said(cannot), None);
        }
    }

    #[test]
    fn only_the_person_running_emblem_is_allowed() {
        assert_eq!(password_said(Ok(true)), AuthResult::Allowed);
        assert_eq!(password_said(Ok(false)), AuthResult::Denied);
        assert_eq!(password_said(Err(ERROR_LOGON_FAILURE)), AuthResult::Denied);
        // An account with no password.
        assert_eq!(
            password_said(Err(ERROR_ACCOUNT_RESTRICTION)),
            AuthResult::NotPossible
        );
    }

    #[test]
    fn user_names_are_split_as_the_sign_in_wants_them() {
        assert_eq!(split_user(r"PC\ann"), ("ann", Some("PC")));
        assert_eq!(
            split_user(r"MicrosoftAccount\ann@example.com"),
            ("ann@example.com", Some("MicrosoftAccount"))
        );
        assert_eq!(split_user("ann@example.com"), ("ann@example.com", None));
        assert_eq!(split_user("ann"), ("ann", Some(".")));
    }

    /// A made-up account, so no real one collects a failed sign-in.
    #[test]
    fn an_account_that_does_not_exist_is_a_failed_sign_in() {
        let mut user = Clearing::new();
        for (to, from) in user.0.iter_mut().zip("emblem-no-such-user".encode_utf16()) {
            *to = from;
        }
        let mut secret = Clearing::new();
        secret.0[0] = 120;
        assert_eq!(check(&user, &secret), Err(ERROR_LOGON_FAILURE));
    }
}
