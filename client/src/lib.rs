mod app;
mod auth;
mod config;
mod content_viewer;
mod dashboard;
mod export;
mod jxl;
mod ledger;
mod login;
mod markdown;
mod models;
mod moderation;
mod moderation_helpers;
mod query;
mod routing;
mod ui;
mod upload;

#[cfg(test)]
mod tests;

pub use app::App;
pub use auth::{api_fetch, api_fetch_request};
pub use models::{
    AuditLog, ContentMeta, DataExport, ModerationStats, ModerationStatsMonthly,
    ModerationStatsTotals, PublicModerationStats, PublicModerationStatsMonthly,
    PublicModerationStatsTotals, Report, Transaction, VerifyResponse,
};

use leptos::prelude::*;
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
use crate::config::{CLIENT_METRICS_ENABLED, EventClosure};
#[cfg(target_arch = "wasm32")]
use crate::markdown::report_ui_error;
#[cfg(target_arch = "wasm32")]
use std::cell::Cell;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;

#[wasm_bindgen(start)]
pub fn main() {
    // コンソール出力/panic hook は dev-console feature のときだけ有効化する。
    // trunk build は feature を渡さないため、通常ビルドではコンソールに出力しない。
    #[cfg(feature = "dev-console")]
    {
        _ = console_log::init_with_level(log::Level::Debug);
        console_error_panic_hook::set_once();
    }
    // クライアント例外は件数だけを定期的に送る（メッセージ・URL・IP は保持しない）。
    #[cfg(target_arch = "wasm32")]
    if CLIENT_METRICS_ENABLED && let Some(window) = web_sys::window() {
        let errors = Rc::new(Cell::new(0usize));
        let counter = Rc::clone(&errors);
        let on_error: EventClosure = Closure::new(move |_ev: web_sys::Event| {
            counter.set(counter.get().saturating_add(1));
        });
        let _ = window.add_event_listener_with_callback("error", on_error.as_ref().unchecked_ref());
        // 非同期例外（spawn_local 内の Promise rejection）は window.error が出ないため、
        // unhandledrejection も同じカウンタへ件数だけ積む（reason は保持しない）。
        let rejection_counter = Rc::clone(&errors);
        let on_rejection: EventClosure = Closure::new(move |_ev: web_sys::Event| {
            rejection_counter.set(rejection_counter.get().saturating_add(1));
        });
        let _ = window.add_event_listener_with_callback(
            "unhandledrejection",
            on_rejection.as_ref().unchecked_ref(),
        );
        // リスナーをページ寿命で保持する（Rust 側の Closure を破棄しない）。
        on_error.into_js_value();
        on_rejection.into_js_value();
        let tick = {
            let errors = Rc::clone(&errors);
            Closure::<dyn FnMut()>::new(move || {
                let count = errors.get();
                if count > 0 {
                    errors.set(0);
                    report_ui_error(count);
                }
            })
        };
        let _ = window.set_interval_with_callback_and_timeout_and_arguments_0(
            tick.as_ref().unchecked_ref(),
            5_000,
        );
        tick.into_js_value();
    }
    mount_to_body(|| view! { <App /> });
}
