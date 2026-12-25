//! Golden semantic UI snapshot tests for `openIllustration` client.

use super::ui_snapshot::{
    ClientSnapshotInput, assert_semantic_snapshot, capture_client_semantic_snapshot,
    update_snapshots_requested, validate_snapshot_name, yaml_quote,
};
use crate::markdown::render_markdown_with_neutralized_count;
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
    let (markdown_html, neutralized_urls) =
        render_markdown_with_neutralized_count(&with_fav_and_xss.markdown_body);
    assert_eq!(neutralized_urls, 1);
    assert!(
        markdown_html.contains("href=\"#\"") && !markdown_html.contains("javascript:"),
        "markdown_html must neutralize javascript: URLs to href=\"#\":\n{markdown_html}"
    );
}

#[test]
fn snapshot_update_guard_refuses_ci_environment() {
    assert!(update_snapshots_requested(Some("1"), true).is_err());
    assert_eq!(update_snapshots_requested(Some("1"), false), Ok(true));
    assert_eq!(update_snapshots_requested(None, true), Ok(false));
    assert_eq!(update_snapshots_requested(Some("0"), false), Ok(false));
}

#[test]
fn snapshot_name_validation_accepts_single_component_only() {
    assert!(validate_snapshot_name("dashboard_filtered_markdown").is_ok());
    for invalid in [
        "",
        ".",
        "..",
        "../escape",
        "nested/name",
        "trailing/",
        "/absolute",
        "nested\\name",
        "bad\nname",
    ] {
        assert!(
            validate_snapshot_name(invalid).is_err(),
            "snapshot name {invalid:?} must be rejected"
        );
    }
}

#[test]
fn yaml_quote_escapes_control_characters() {
    assert_eq!(yaml_quote("a\nb\rc\td"), "\"a\\nb\\rc\\td\"");
    assert_eq!(
        yaml_quote("\u{0000}\u{0007}\u{001b}\u{007f}\u{0085}"),
        "\"\\u0000\\u0007\\u001b\\u007f\\u0085\""
    );
    let quoted = yaml_quote("quote \" slash \\ bell \u{0007} nul \u{0000} newline \n tab \t");
    assert!(!quoted.chars().any(|c| c.is_control()));
    assert_eq!(
        quoted,
        "\"quote \\\" slash \\\\ bell \\u0007 nul \\u0000 newline \\n tab \\t\""
    );
}
