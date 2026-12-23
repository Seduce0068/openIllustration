// openIllustration Backend library
mod auth;
mod background;
pub mod cli_args;
mod config;
mod content;
mod db;
mod error;
mod export;
mod http_client;
mod jpki;
mod jwt;
mod middleware;
mod migration;
mod mod_stats;
mod models;
mod moderation;
mod network;
mod oidc;
mod payments;
mod router;
mod startup;
mod state;
mod validation;
mod verified_age;

// 設定診断 CLI（bin/doctor.rs）が決済 xpub の起動時検証を単一情報源で参照するための再エクスポート。
pub use payments::receiving_xpub_startup_error;

// JPKI 信頼アンカーの型は AppState の公開フィールドに現れるため、公開名で再エクスポートする。
pub use jpki::TrustAnchor;

// 設定診断 CLI（bin/doctor.rs）と時刻検証で同じ定数・判定を参照するための再エクスポート。
pub use oidc::{
    CLOCK_SKEW_MAX_SECS, CLOCK_SKEW_MIN_SECS, DEFAULT_CLOCK_SKEW_SECS, MAX_AUTH_AGE_MAX_SECS,
    OidcConfigValidation, is_valid_oidc_endpoint, validate_oidc_config_with,
};

pub(crate) use common::Claims;

// instance.lock の解析・生存判定は common へ集約した単一情報源を再エクスポートする。
// 既存の `crate::parse_instance_lock` 参照と instance_lock_tests (super::) を壊さない。
#[cfg(test)]
pub(crate) use auth::MOCK_SIGNATURE_LEN;
#[cfg(test)]
pub use auth::issue_mock_nonce_for_test;
pub use auth::{auth_login, auth_verify, ensure_user_not_banned, logout, verify_user_signature};
pub(crate) use auth::{
    clear_superseded_revocation, is_mock_signature, is_session_revoked, is_sub_revoked,
    note_revocation_clear_failure, revoke_session,
};
pub use background::finalize_due_reports;
pub(crate) use background::{
    FinalizerCleanupContext, run_moderation_finalizer_with_cleanup, run_rate_limit_sweeper,
    sweep_rate_limiter_keys,
};
#[cfg(test)]
pub(crate) use background::{
    STARTUP_LOCK_WAIT, purge_expired_refresh_tokens, purge_stale_revoked_sessions,
    purge_stale_revoked_sessions_with_cache, purge_stale_revoked_subs, run_moderation_finalizer,
    run_moderation_finalizer_with_startup_wait,
};
pub use common::instance_lock::{
    instance_lock_owner_alive, parse_instance_lock, read_proc_starttime,
};
pub use config::{
    BIND_ADDR_INVALID, DATABASE_SYMLINK_REJECTED, DEFAULT_REQUEST_TIMEOUT_SECS, DatabaseUrlError,
    LOG_FORMAT_INVALID_WARNING, LogFormatState, MODERATION_OPERATORS_NON_UTF8_WARNING,
    PORT_INVALID, REQUEST_TIMEOUT_SECS_BOUNDS, RUST_LOG_INVALID_WARNING, allowed_origins,
    graceful_drain_timeout, ipfs_gateways, ipfs_max_attempts, ipfs_timeout, is_hex_merkle_root,
    is_production_https_origin, jwt_keys_from_env, jwt_require_kid_from_env, log_format_state,
    max_concurrent_requests, mock_auth_with_production_config_error, moderation_finalize_interval,
    moderation_operators, numeric_env_non_utf8_warning, numeric_env_value,
    numeric_env_value_in_range, oidc_http_timeout, pinata_jwt_production_like,
    production_allowed_origins_error, production_audit_expect_root_error, production_config_errors,
    production_database_symlink_error, production_database_url_error, rate_limit_per_min,
    request_timeout_duration, request_timeout_secs, request_timeout_secs_from_env,
    resolve_bind_addr, resolve_database_url, resolve_pinata_jwt, rust_log_filter,
    should_warn_short_jwt_secret, validate_jwt_secret,
};
pub(crate) use config::{
    GRACEFUL_DRAIN_TIMEOUT_BOUNDS, IPFS_MAX_ATTEMPTS_BOUNDS, IPFS_TIMEOUT_BOUNDS,
    MAX_CONCURRENT_REQUESTS_BOUNDS, MODERATION_FINALIZE_INTERVAL_BOUNDS, OIDC_HTTP_TIMEOUT_BOUNDS,
    RATE_LIMIT_PER_MIN_BOUNDS, bool_env_at_startup, database_lock_path, init_tracing,
    is_remote_database_url, load_jpki_trust_anchor,
};
#[cfg(test)]
pub(crate) use config::{pinata_jwt_production_error, redact_origin};
pub use content::{
    ContentFilter, ContentQuery, DEFAULT_CONTENT_LIMIT, FavoriteResponse, MAX_CONTENT_LIMIT,
    add_favorite, build_content_query, escape_like, get_content, is_safe_cid, list_contents,
    parse_content_query, parse_pagination, pin_to_ipfs, remove_favorite, support_creator,
    update_content_status, upload_content,
};
#[cfg(test)]
pub(crate) use content::{cid_from_pinata_response, mock_cid_for_data};
pub use db::{
    DB_BUSY_TIMEOUT, READ_POOL_SIZE, database_token_from_env_value, env_value_for_use,
    foreign_key_doctor_warnings, foreign_key_startup_error, reclaim_db_write_lock, write_lock,
};
pub(crate) use db::{
    acquire_purge_lock, begin_read_tx, begin_write_tx, begin_write_tx_sql_with_guard,
    checkpoint_wal, enable_foreign_keys, enable_wal_and_busy_timeout, find_foreign_key_violations,
    issued_iat_from_db,
};
pub(crate) use error::inject_expose_internal_errors;
pub use error::{AppError, AuthClaims};
#[cfg(test)]
pub(crate) use error::{EXPOSE_INTERNAL_ERRORS, internal_error_body};
pub use http_client::redact_url;
#[cfg(test)]
pub(crate) use http_client::{build_http_client, validate_resolved_addrs};
pub(crate) use http_client::{build_http_client_with_dns_policy, describe_reqwest_error};
pub(crate) use middleware::{
    MAX_BODY_BYTES, REQUEST_ID, observe_metrics, rate_limit_middleware, record_response_status,
    reject_oversized_body, request_id_and_access_log, security_headers,
};
pub use middleware::{
    MAX_RATE_LIMIT_KEYS, Metrics, RATE_LIMIT_SWEEP_INTERVAL, RateLimitState, client_events, metrics,
};
#[cfg(test)]
pub(crate) use middleware::{
    RequestId, is_external_fetch_request, rate_limit_key, rate_limit_key_cap_exceeded,
    rate_limit_key_for_ip,
};
pub use mod_stats::{
    ModAuditCountRow, ModConclusionCountRow, ModGovernanceCountRow, ModStatsMonthly,
    ModStatsResponse, ModStatsTotals, PublicModStatsMonthly, PublicModStatsResponse,
    PublicModStatsTotals, build_mod_stats, build_public_mod_stats, mod_stats, public_mod_stats,
};
pub use models::{
    AuditLogResponse, ContentMeta, Oid4vpRequest, Report, TransactionResponse, VerifyRequest,
    VerifyResponse, Vote,
};
#[allow(deprecated)]
pub use moderation::moderation_vote_message;
pub use moderation::{
    BanRequest, MAX_AUDIT_LIST, MAX_REPORT_LIST, ModerationActionRequest, ReportResponse, ban_user,
    finalize_report, get_content_audit, list_reports, list_transactions, mod_report, mod_vote,
    moderation_vote_message_v2, process_report_conclusion, record_unpin, unban_user,
};
pub(crate) use moderation::{
    QUORUM_VOTES, VOTE_NOT_FROM_BANNED_VOTER_SQL, require_moderation_operator,
};
pub use router::{PublicAgePolicyResponse, build_router, get_age_policy, readiness};
pub use startup::run;
#[cfg(test)]
pub(crate) use startup::{acquire_instance_lock, await_server_with_drain_timeout};
pub(crate) use state::sha256_hex;
pub use state::{AppState, ReadDbPool, ReadDbPoolGuard};
#[cfg(test)]
pub(crate) use validation::validate_age_at;
pub use validation::{
    MAX_CONTENT_DESCRIPTION_BYTES, MAX_CONTENT_TAG_BYTES, MAX_CONTENT_TAGS,
    MAX_CONTENT_TITLE_BYTES, configured_tz, parse_tags_field, policy_fixed_offset,
    policy_utc_offset_hours, today_for_policy, validate_age, validate_content_metadata,
    validate_upload_content, validate_upload_content_type,
};
pub(crate) use validation::{age_validation_error_to_app_error, ensure_age_policy_configured};

#[cfg(test)]
mod fuzz_test;
#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests;
