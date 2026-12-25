//! Zero-dependency semantic UI snapshot harness for `openIllustration` client.
//!
//! Captures Leptos client ViewModel / rendering helpers (hash routing, feed
//! query building, empty-state messages, XSS-safe card/Markdown/TOC rendering,
//! and moderation permission/validation states) into deterministic YAML without
//! launching a browser or adding dependencies.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use crate::markdown::{
    illustration_aria_label, render_content_meta_html, render_markdown_with_neutralized_count,
    render_toc,
};
use crate::moderation_helpers::{
    PUBLIC_STATS_FRESHNESS_MAX_AGE_MS, StatsFailure, is_stale_seconds, report_reason_byte_error,
    reports_error_message, stats_error_message, validate_report_input, vote_error_message,
};
use crate::query::{
    build_content_query, card_link_query, content_empty_state_message, report_prefill_query,
    search_filters_active,
};
use crate::routing::{is_known_view_hash, view_from_hash};

pub(super) struct ClientSnapshotInput {
    pub(super) hash: String,
    pub(super) query: String,
    pub(super) tag: String,
    pub(super) content_type: String,
    pub(super) favorite_only: bool,
    pub(super) card_cid: String,
    pub(super) card_title: String,
    pub(super) card_description: String,
    pub(super) card_tags: Vec<String>,
    pub(super) markdown_body: String,
    pub(super) report_cid: String,
    pub(super) report_reason: String,
    pub(super) vote_http_status: Option<u16>,
    pub(super) reports_http_status: Option<u16>,
    pub(super) stats_failure: StatsFailure,
    pub(super) stats_generated_ms: f64,
    pub(super) stats_now_ms: f64,
}

fn yaml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn capture_client_semantic_snapshot(input: &ClientSnapshotInput) -> String {
    let resolved_view = view_from_hash(&input.hash);
    let known_hash = is_known_view_hash(&input.hash);

    let feed_query = build_content_query(
        &input.query,
        &input.tag,
        &input.content_type,
        input.favorite_only,
    );
    let filters_active = search_filters_active(
        &input.query,
        &input.tag,
        &input.content_type,
        input.favorite_only,
    );
    let empty_state = content_empty_state_message(
        &input.query,
        &input.tag,
        &input.content_type,
        input.favorite_only,
    );

    let card_link = card_link_query(&input.card_cid);
    let report_prefill = report_prefill_query(&input.card_cid);
    let aria_label = illustration_aria_label(&input.card_title, &input.card_cid);
    let meta_html =
        render_content_meta_html(&input.card_title, &input.card_description, &input.card_tags);
    let (rendered_md, neutralized_urls) =
        render_markdown_with_neutralized_count(&input.markdown_body);
    let rendered_toc = render_toc(&input.markdown_body);

    let validation = match validate_report_input(&input.report_cid, &input.report_reason) {
        Ok(()) => "ok".to_string(),
        Err(msg) => format!("err:{msg}"),
    };
    let byte_error = report_reason_byte_error(&input.report_reason);
    let vote_err = vote_error_message(input.vote_http_status);
    let reports_err = reports_error_message(input.reports_http_status);
    let stats_err = stats_error_message(input.stats_failure);
    let stats_stale = is_stale_seconds(
        input.stats_generated_ms,
        input.stats_now_ms,
        PUBLIC_STATS_FRESHNESS_MAX_AGE_MS,
    );

    let mut out = String::new();
    let _ = writeln!(out, "routing:");
    let _ = writeln!(out, "  hash: {}", yaml_quote(&input.hash));
    let _ = writeln!(out, "  known_view_hash: {known_hash}");
    let _ = writeln!(out, "  resolved_view: {}", yaml_quote(resolved_view));
    let _ = writeln!(out, "feed:");
    let _ = writeln!(out, "  query_string: {}", yaml_quote(&feed_query));
    let _ = writeln!(out, "  filters_active: {filters_active}");
    let _ = writeln!(out, "  empty_state: {}", yaml_quote(empty_state));
    let _ = writeln!(out, "  card_link_query: {}", yaml_quote(&card_link));
    let _ = writeln!(
        out,
        "  report_prefill_query: {}",
        yaml_quote(&report_prefill)
    );
    let _ = writeln!(out, "content_card:");
    let _ = writeln!(out, "  aria_label: {}", yaml_quote(&aria_label));
    let _ = writeln!(out, "  meta_html: {}", yaml_quote(&meta_html));
    let _ = writeln!(out, "  neutralized_url_count: {neutralized_urls}");
    let _ = writeln!(out, "  markdown_html: {}", yaml_quote(&rendered_md));
    let _ = writeln!(out, "  toc_html: {}", yaml_quote(&rendered_toc));
    let _ = writeln!(out, "moderation:");
    let _ = writeln!(out, "  report_validation: {}", yaml_quote(&validation));
    let _ = writeln!(
        out,
        "  report_byte_error: {}",
        byte_error
            .map(yaml_quote)
            .unwrap_or_else(|| "null".to_string())
    );
    let _ = writeln!(out, "  vote_error: {}", yaml_quote(&vote_err));
    let _ = writeln!(out, "  reports_error: {}", yaml_quote(&reports_err));
    let _ = writeln!(out, "  stats_error: {}", yaml_quote(stats_err));
    let _ = writeln!(out, "  public_stats_stale: {stats_stale}");
    out
}

fn snapshot_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("snapshots")
        .join(format!("{name}.snap.yaml"))
}

pub(super) fn assert_semantic_snapshot(name: &str, actual: &str) {
    let path = snapshot_path(name);
    if std::env::var("UPDATE_SNAPSHOTS").ok().as_deref() == Some("1") {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create snapshot directory");
        }
        fs::write(&path, actual).expect("write golden snapshot");
        return;
    }

    let expected = fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "missing golden snapshot {} ({err}); run with UPDATE_SNAPSHOTS=1 to generate",
            path.display()
        )
    });
    assert_eq!(
        actual, expected,
        "semantic UI snapshot mismatch for {name} (run with UPDATE_SNAPSHOTS=1 to update)"
    );
}
