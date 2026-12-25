//! Golden semantic UI snapshot tests for `openIllustration` client.

use super::ui_snapshot::{
    ClientSnapshotInput, assert_semantic_snapshot, capture_client_semantic_snapshot,
};
use crate::moderation_helpers::StatsFailure;

#[test]
fn semantic_snapshot_dashboard_filtered_and_markdown_sanitization() {
    let input = ClientSnapshotInput {
        hash: "#dashboard?cid=bafybeiexample01".to_string(),
        query: "cat art".to_string(),
        tag: "original".to_string(),
        content_type: "illustration".to_string(),
        favorite_only: true,
        card_cid: "bafybeiexample01".to_string(),
        card_title: "Sunset <Sky> & Clouds".to_string(),
        card_description: "Painted with \"soft\" brushes.".to_string(),
        card_tags: vec!["landscape".to_string(), "sunset".to_string()],
        markdown_body:
            "# Overview\n\nSafe [link](https://example.org) and [blocked](javascript:alert(1)).\n\n## Notes\n\nDetails."
                .to_string(),
        report_cid: "bafybeiexample01".to_string(),
        report_reason: "Duplicate upload".to_string(),
        vote_http_status: Some(409),
        reports_http_status: Some(403),
        stats_failure: StatsFailure::Fetch,
        stats_generated_ms: 1_700_000_000_000.0,
        stats_now_ms: 1_700_000_300_000.0,
    };

    let yaml = capture_client_semantic_snapshot(&input);
    let meta_line = yaml
        .lines()
        .find(|line| line.trim_start().starts_with("meta_html:"))
        .expect("meta_html line must exist");
    assert!(
        meta_line.contains("&lt;Sky&gt;") && !meta_line.contains("<Sky>"),
        "unescaped HTML tag must never appear in meta_html:\n{meta_line}"
    );
    assert!(
        !yaml.contains("javascript:alert"),
        "javascript: URL must be neutralized:\n{yaml}"
    );
    assert_semantic_snapshot("dashboard_filtered_markdown", &yaml);
}

#[test]
fn semantic_snapshot_moderation_routing_and_permissions() {
    let input = ClientSnapshotInput {
        hash: "#moderation".to_string(),
        query: String::new(),
        tag: String::new(),
        content_type: String::new(),
        favorite_only: false,
        card_cid: "bafybeiexample02".to_string(),
        card_title: "Draft Study".to_string(),
        card_description: String::new(),
        card_tags: Vec::new(),
        markdown_body: "# Draft\n\nPlain body.".to_string(),
        report_cid: "   ".to_string(),
        report_reason: String::new(),
        vote_http_status: None,
        reports_http_status: Some(401),
        stats_failure: StatsFailure::Parse,
        stats_generated_ms: 1_700_000_000_000.0,
        stats_now_ms: 1_700_001_500_000.0,
    };

    let yaml = capture_client_semantic_snapshot(&input);
    assert_semantic_snapshot("moderation_routing_permissions", &yaml);
}

#[test]
fn semantic_snapshot_detects_filter_route_and_xss_neutralization_regressions() {
    let base = ClientSnapshotInput {
        hash: "#unknown-section".to_string(),
        query: String::new(),
        tag: String::new(),
        content_type: String::new(),
        favorite_only: false,
        card_cid: "cid-01".to_string(),
        card_title: "Sample".to_string(),
        card_description: String::new(),
        card_tags: Vec::new(),
        markdown_body: "Visit [ok](https://example.org).".to_string(),
        report_cid: "cid-01".to_string(),
        report_reason: "spam".to_string(),
        vote_http_status: Some(500),
        reports_http_status: None,
        stats_failure: StatsFailure::Fetch,
        stats_generated_ms: 1_000.0,
        stats_now_ms: 2_000.0,
    };
    let snap_base = capture_client_semantic_snapshot(&base);
    assert!(
        snap_base.contains("resolved_view: \"dashboard\"")
            && snap_base.contains("known_view_hash: false"),
        "unknown hash must fall back to dashboard:\n{snap_base}"
    );
    assert!(
        snap_base.contains("neutralized_url_count: 0"),
        "safe https URL must not be neutralized:\n{snap_base}"
    );

    let with_fav_and_xss = ClientSnapshotInput {
        hash: "#ledger".to_string(),
        favorite_only: true,
        markdown_body: "Bad [x](javascript:void(0)).".to_string(),
        ..base
    };
    let snap_changed = capture_client_semantic_snapshot(&with_fav_and_xss);
    assert_ne!(snap_base, snap_changed);
    assert!(
        snap_changed.contains("resolved_view: \"ledger\"")
            && snap_changed.contains("filters_active: true")
            && snap_changed.contains("neutralized_url_count: 1"),
        "route, filter, and XSS neutralization mutations must surface in snapshot:\n{snap_changed}"
    );
}
