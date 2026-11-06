//! The app's timers, on GPUI's executor (no thread, no polling: the executor wakes the main
//! thread when a timer is due).
//!
//! - `schedule`: each `Effect::Timer { after_ms, reply }` the engine asked for (collected by
//!   `AppWeb`) becomes a GPUI timer that delivers `WebEvent::TimerFired { reply }` through
//!   `Engine::on_web_event`.
//! - `start_tick`: `tabs.tick` (INTERNAL) every 30 s, which puts the tabs that are due to sleep
//!   (R1). It is the only periodic wake-up of an idle browser.

use std::time::Duration;

use emblem_engine::WebEvent;
use emblem_primitives::ReplyId;
use emblem_sys_mac::trampoline;
use gpui::{AsyncApp, Context, WeakEntity};
use serde_json::json;

use crate::app::Browser;

/// How often `tabs.tick` runs.
pub const TICK: Duration = Duration::from_secs(30);

/// Starts one GPUI timer per `(after_ms, reply)`.
pub fn schedule(timers: Vec<(u64, ReplyId)>, cx: &mut Context<Browser>) {
    for (after_ms, reply) in timers {
        cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(after_ms))
                .await;
            trampoline::guard(|| {
                let _gone = this.update(cx, |browser, cx| {
                    browser.web_event(WebEvent::TimerFired { reply }, cx);
                });
            });
        })
        .detach();
    }
}

/// Runs `tabs.tick` every `TICK` for as long as the browser lives.
pub fn start_tick(cx: &mut Context<Browser>) {
    cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(TICK).await;
            let alive = trampoline::guard(|| {
                this.update(cx, |browser, cx| {
                    browser.internal("tabs.tick", json!({}), cx);
                })
                .is_ok()
            });
            if !alive {
                break;
            }
        }
    })
    .detach();
}
