#[allow(unused_imports)]
use crate::auth::*;
#[allow(unused_imports)]
use crate::config::*;
#[allow(unused_imports)]
use crate::content_viewer::*;
#[allow(unused_imports)]
use crate::export::*;
#[allow(unused_imports)]
use crate::ledger::*;
#[allow(unused_imports)]
use crate::markdown::*;
#[allow(unused_imports)]
use crate::models::*;
#[allow(unused_imports)]
use crate::moderation_helpers::*;
#[allow(unused_imports)]
use crate::query::*;
#[allow(unused_imports)]
use crate::routing::*;
#[allow(unused_imports)]
use crate::ui::*;
#[allow(unused_imports)]
use crate::upload::*;

mod markdown_and_upload_tests;
mod moderation_and_export_tests;
mod rendering_and_query_tests;

/// レンダリング結果から `id="..."` を順に取り出す（見出しアンカー用）。
fn heading_ids(html: &str) -> Vec<String> {
    const PREFIX: &str = " id=\"";
    html.match_indices(PREFIX)
        .map(|(idx, _)| {
            html[idx + PREFIX.len()..]
                .split('"')
                .next()
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

/// TOC の `href="#..."` からフラグメントを順に取り出す。
fn anchor_fragments(html: &str) -> Vec<String> {
    const PREFIX: &str = "href=\"#";
    html.match_indices(PREFIX)
        .map(|(idx, _)| {
            html[idx + PREFIX.len()..]
                .split('"')
                .next()
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
mod tests_snapshots;
#[cfg(not(target_arch = "wasm32"))]
mod ui_snapshot;
