//! HTTP layer: routing, session handling, CSRF/Origin enforcement, trusted-host
//! checks and security headers, mirroring `storiesonhand_web/app.py`.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use percent_encoding::percent_decode_str;
use rusqlite::params;
use serde_json::{Map, Value, json};
use soh_core::Db;
use soh_core::config::{Config, hostname_only};
use soh_core::password::constant_time_eq;
use soh_core::session::{COOKIE_NAME, SessionCodec};
use tower_http::services::ServeDir;

pub const MAX_BODY_BYTES: usize = 65536;
const GENERIC_ERROR: &str = "The requested page or operation is unavailable.";

/// Per-request session context, parsed once by the guard middleware.
#[derive(Debug, Clone, Default)]
pub struct SessionCtx {
    pub data: Map<String, Value>,
    /// A cookie was present but failed verification/expiry.
    pub invalid_cookie: bool,
}

impl SessionCtx {
    pub fn str_value(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Value::as_str)
    }
}

/// Demo mode is deliberately opt-in and stored only in the dedicated demo
/// settings document. It never enables a session for a normal installation.
pub fn demo_enabled(state: &AppState) -> bool {
    state
        .config
        .raw
        .get("demo")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The session shape consumed by the live frontend. The synthetic administrator
/// is used only for read routes; the guard rejects every mutating method before
/// this identity can reach a handler.
pub fn demo_session(state: &AppState) -> Value {
    let capabilities = soh_core::auth::CAPABILITIES
        .iter()
        .map(|(name, _)| {
            (
                ((*name).to_string()),
                json!(matches!(*name, "requests.view" | "issues.view")),
            )
        })
        .collect::<Map<String, Value>>();
    let kinds = soh_core::catalog::ALL_KINDS
        .iter()
        .map(|kind| json!(kind))
        .collect::<Vec<Value>>();
    json!({
        "user": {
            "id": 1,
            "name": "Demo Visitor",
            "username": "demo",
            "admin": false,
            "capabilities": capabilities,
        },
        "providers": [],
        "csrf": "demo-no-mutations",
        "demo": true,
        "testing": false,
        "downloadsEnabled": false,
        "setupRequired": false,
        "sharedLibrary": false,
        "readingLibraries": soh_core::auth::public_readers(&state.config),
        "nativeReadingSources": [],
        "contentPolicy": {
            "age": Value::Null,
            "allowedKinds": kinds,
            "movieRating": Value::Null,
            "tvRating": Value::Null,
            "matureSources": false,
        },
        "visibleMediaKinds": kinds,
        "instance": soh_core::auth::instance_public(&state.config),
        "authMethods": {
            "singleSignOn": false,
            "reverseProxy": false,
        },
    })
}

pub struct AppState {
    pub config: Arc<Config>,
    pub db: Arc<Db>,
    pub codec: Arc<SessionCodec>,
    pub assets_dir: PathBuf,
    pub attempts: tokio::sync::Mutex<crate::auth_routes::Attempts>,
    pub connections: tokio::sync::Mutex<soh_core::connections::ConnectionSettings>,
    pub health_cache: tokio::sync::Mutex<Option<(std::time::Instant, Vec<serde_json::Value>)>>,
    pub reader_transport: Arc<dyn soh_core::reader_accounts::ReaderTransport>,
    pub audience_transport: Arc<dyn crate::reader_routes::AudienceTransport>,
    pub plex_pins: tokio::sync::Mutex<std::collections::HashMap<String, (i64, std::time::Instant)>>,
    pub oidc_flows: tokio::sync::Mutex<std::collections::HashMap<String, crate::oidc_routes::OidcFlow>>,
    pub search_sessions: tokio::sync::Mutex<std::collections::HashMap<String, crate::search_routes::SearchSession>>,
    pub restart_notify: Arc<tokio::sync::Notify>,
    /// Live-event feed (SignalR analogue for Bazarr library sync, parity row 151).
    pub library_events: tokio::sync::broadcast::Sender<serde_json::Value>,
    owner_override: std::sync::RwLock<soh_core::config::Owner>,
    setup_required_flag: std::sync::atomic::AtomicBool,
}

impl AppState {
    pub fn new(config: Config, db: Db, assets_dir: PathBuf) -> Arc<AppState> {
        Self::new_with_transports(
            config,
            db,
            assets_dir,
            Arc::new(crate::reader_routes::UreqReaderTransport),
            Arc::new(crate::reader_routes::UreqAudienceTransport),
        )
    }

    pub fn new_with_transports(
        config: Config,
        db: Db,
        assets_dir: PathBuf,
        reader_transport: Arc<dyn soh_core::reader_accounts::ReaderTransport>,
        audience_transport: Arc<dyn crate::reader_routes::AudienceTransport>,
    ) -> Arc<AppState> {
        let codec = SessionCodec::new(&config.session_secret);
        // Apply the stored (and environment-overlaid) transport settings to
        // every outbound HTTP client before any request is served.
        soh_core::outbound::install_from_instance(&soh_core::auth::instance_document(&config));
        if !config.owner.username.trim().is_empty() {
            let owner = config
                .raw
                .get("owner")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if let Err(error) = db.write(|conn| {
                soh_core::schema::seed_owner(conn, &owner).map_err(soh_core::Error::from)
            }) {
                eprintln!("owner bootstrap unavailable: {error}");
            }
        }
        let owner_override = config.owner.clone();
        let setup_required_flag = std::sync::atomic::AtomicBool::new(
            config
                .raw
                .get("setup_required")
                .and_then(Value::as_bool)
                == Some(true),
        );
        let connections =
            soh_core::connections::ConnectionSettings::load(&config.raw, &config.data_dir)
                .unwrap_or_else(|error| {
                    eprintln!("connections settings unavailable: {error}");
                    soh_core::connections::ConnectionSettings::empty(&config.raw)
                });
        if let Err(error) = db.write(|conn| soh_core::oidc::ensure_schema(conn)) {
            eprintln!("authentication tables unavailable: {error}");
        }
        Arc::new(AppState {
            config: Arc::new(config),
            db: Arc::new(db),
            codec: Arc::new(codec),
            assets_dir,
            attempts: tokio::sync::Mutex::new(crate::auth_routes::Attempts::default()),
            connections: tokio::sync::Mutex::new(connections),
            health_cache: tokio::sync::Mutex::new(None),
            reader_transport,
            audience_transport,
            plex_pins: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            oidc_flows: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            search_sessions: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            restart_notify: Arc::new(tokio::sync::Notify::new()),
            library_events: tokio::sync::broadcast::channel(64).0,
            owner_override: std::sync::RwLock::new(owner_override),
            setup_required_flag,
        })
    }

    /// Effective owner credentials (updated immediately after first-run setup).
    pub fn owner(&self) -> soh_core::config::Owner {
        self.owner_override
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether the server is still waiting for first-run administrator setup.
    pub fn setup_required(&self) -> bool {
        self.setup_required_flag.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Apply a completed first-run administrator without restarting the process.
    pub fn complete_setup(&self, owner: soh_core::config::Owner) {
        *self.owner_override.write().unwrap_or_else(|e| e.into_inner()) = owner;
        self.setup_required_flag
            .store(false, std::sync::atomic::Ordering::Release);
    }

    /// Encode the session map into the signed `gather_session` cookie.
    pub fn session_cookie(&self, data: &Map<String, Value>) -> HeaderValue {
        let encoded = self.codec.encode(data, now_unix());
        build_session_cookie(self, &encoded, soh_core::session::SESSION_MAX_AGE_SECS)
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Build the complete application router.
pub fn router(state: Arc<AppState>) -> Router {
    let assets = ServeDir::new(state.assets_dir.clone());
    let inner = Router::new()
        .route("/health", get(health))
        .route("/robots.txt", get(crate::site_extra_routes::robots))
        .route("/compose.yaml", get(crate::site_extra_routes::compose))
        .route(
            "/compose.starter.yaml",
            get(crate::site_extra_routes::compose_starter),
        )
        .route("/source", get(crate::site_extra_routes::source))
        .route("/updates.json", get(crate::site_extra_routes::updates))
        .route(
            "/site-assets/{name}",
            get(crate::site_extra_routes::site_asset),
        )
        .route(
            "/ai-disclosure",
            get(crate::site_extra_routes::ai_disclosure),
        )
        .route("/disclaimer", get(crate::site_extra_routes::disclaimer))
        .route("/license", get(crate::site_extra_routes::license))
        .route("/help", get(crate::site_extra_routes::help))
        .route("/help/", get(crate::site_extra_routes::help))
        .route(
            "/help/guide.md",
            get(crate::site_extra_routes::help_markdown),
        )
        .route(
            "/help-assets/{name}",
            get(crate::site_extra_routes::help_asset),
        )
        .route(
            "/offline-audiobooks/",
            get(crate::site_extra_routes::offline),
        )
        .route(
            "/offline-audiobooks/worker.js",
            get(crate::site_extra_routes::offline_worker),
        )
        .route("/api/session", get(crate::auth_routes::get_session))
        .route("/api/login", axum::routing::post(crate::auth_routes::login))
        .route(
            "/api/logout",
            axum::routing::post(crate::auth_routes::logout),
        )
        .route(
            "/api/preferences",
            get(crate::admin_routes::get_preferences).post(crate::admin_routes::save_preferences),
        )
        .route(
            "/api/media-types",
            get(crate::admin_routes::get_media_types),
        )
        .route(
            "/api/admin/media-types",
            axum::routing::put(crate::admin_routes::save_media_types),
        )
        .route(
            "/api/admin/instance",
            get(crate::admin_routes::get_instance).post(crate::admin_routes::save_instance),
        )
        .route("/api/search", get(crate::search_routes::search))
        .route(
            "/api/search/id",
            get(crate::catalog_routes::typed_search)
                .post(crate::catalog_routes::typed_search),
        )
        .route(
            "/api/catalog/lookup",
            get(crate::catalog_routes::lookup).post(crate::catalog_routes::lookup),
        )
        .route(
            "/api/v1/catalog/lookup",
            get(crate::catalog_routes::lookup).post(crate::catalog_routes::lookup),
        )
        .route(
            "/api/metadata-profiles",
            get(crate::metadata_profile_routes::list),
        )
        .route(
            "/api/admin/metadata-profiles",
            get(crate::metadata_profile_routes::list)
                .post(crate::metadata_profile_routes::create),
        )
        .route(
            "/api/admin/metadata-profiles/{identity}",
            axum::routing::put(crate::metadata_profile_routes::update)
                .delete(crate::metadata_profile_routes::delete),
        )
        .route(
            "/api/admin/metadata-refresh",
            get(crate::metadata_routes::refresh_status),
        )
        .route(
            "/api/admin/calibre/write-back",
            axum::routing::post(crate::metadata_routes::calibre_write_back),
        )
        .route(
            "/api/admin/ebooks/metadata",
            axum::routing::post(crate::metadata_routes::ebook_metadata_write),
        )
        .route(
            "/api/admin/media/sidecars",
            axum::routing::post(crate::metadata_routes::media_sidecars_write),
        )
        .route(
            "/api/admin/import-metadata",
            get(crate::metadata_routes::import_metadata_settings)
                .post(crate::metadata_routes::save_import_metadata_settings),
        )
        .route(
            "/api/admin/updates/install",
            axum::routing::post(crate::update_routes::install),
        )
        .route(
            "/api/admin/updates/restart",
            axum::routing::post(crate::update_routes::restart),
        )
        .route(
            "/api/admin/readers",
            get(crate::reader_routes::admin_readers),
        )
        .route(
            "/api/admin/readers/{provider}/defaults",
            axum::routing::post(crate::reader_routes::reader_defaults),
        )
        .route(
            "/api/admin/users/{identity}/readers",
            get(crate::reader_routes::user_readers),
        )
        .route(
            "/api/admin/users/{identity}/readers/{provider}",
            axum::routing::post(crate::reader_routes::user_reader_grant),
        )
        .route(
            "/api/account/readers",
            get(crate::reader_routes::own_readers),
        )
        .route(
            "/api/account/readers/{provider}/create",
            axum::routing::post(crate::reader_routes::create_reader),
        )
        .route(
            "/api/account/readers/{provider}/credentials",
            axum::routing::post(crate::reader_routes::reader_credentials),
        )
        .route(
            "/api/account/readers/{provider}/link",
            axum::routing::post(crate::reader_routes::link_reader),
        )
        .route(
            "/api/admin/users/{identity}/audience/sync/{provider}",
            get(crate::reader_routes::sync_member_audience)
                .post(crate::reader_routes::sync_member_audience),
        )
        .route(
            "/api/admin/backups",
            get(crate::admin_service_routes::backups)
                .post(crate::admin_service_routes::create_backup),
        )
        .route(
            "/api/admin/backups/settings",
            get(crate::admin_service_routes::backup_settings)
                .post(crate::admin_service_routes::save_backup_settings),
        )
        .route(
            "/api/admin/backups/{name}/restore",
            axum::routing::post(crate::admin_service_routes::restore_backup),
        )
        .route(
            "/api/admin/backups/{name}",
            get(crate::admin_service_routes::download_backup),
        )
        .route(
            "/api/admin/lists",
            get(crate::admin_service_routes::lists).post(crate::admin_service_routes::create_list),
        )
        .route(
            "/api/admin/lists/settings",
            get(crate::admin_service_routes::list_settings)
                .post(crate::admin_service_routes::save_list_settings),
        )
        .route(
            "/api/admin/lists/{identity}",
            get(crate::admin_service_routes::list_detail)
                .post(crate::admin_service_routes::update_list)
                .delete(crate::admin_service_routes::delete_list),
        )
        .route(
            "/api/admin/lists/{identity}/sync",
            axum::routing::post(crate::admin_service_routes::sync_list),
        )
        .route(
            "/api/webpush/test",
            axum::routing::post(crate::admin_service_routes::webpush_test),
        )
        .route(
            "/api/admin/notification-settings/smtp",
            axum::routing::post(crate::admin_service_routes::save_smtp),
        )
        .route(
            "/api/admin/notification-settings/servers/{identity}",
            axum::routing::delete(crate::admin_service_routes::delete_notification_server),
        )
        .route(
            "/api/admin/notification-settings/channels/{identity}/{action}",
            axum::routing::post(crate::admin_service_routes::admin_channel_action),
        )
        .route(
            "/api/notification-settings/channels/{identity}/{action}",
            axum::routing::post(crate::admin_service_routes::user_channel_action),
        )
        .route(
            "/api/admin/subtitles/translation",
            get(crate::admin_service_routes::translation_languages)
                .post(crate::admin_service_routes::translate_subtitles),
        )
        .route(
            "/api/admin/subtitles/translation/provider/{provider}",
            axum::routing::post(crate::admin_service_routes::save_translation_provider),
        )
        .route(
            "/api/auth/media/{provider}",
            axum::routing::post(crate::auth_extra_routes::media_login),
        )
        .route(
            "/api/auth/plex/start",
            axum::routing::post(crate::auth_extra_routes::plex_start),
        )
        .route(
            "/api/auth/plex/complete",
            axum::routing::post(crate::auth_extra_routes::plex_complete),
        )
        .route("/api/auth/oidc/start", get(crate::oidc_routes::start))
        .route(
            "/api/auth/oidc/callback",
            get(crate::oidc_routes::callback),
        )
        .route(
            "/api/setup/session",
            get(crate::auth_extra_routes::setup_session)
                .post(crate::auth_extra_routes::setup_session),
        )
        .route(
            "/api/setup/claim",
            axum::routing::post(crate::auth_extra_routes::setup_claim),
        )
        .route(
            "/api/admin/migration/seerr/preview",
            axum::routing::post(crate::auth_extra_routes::seerr_preview),
        )
        .route(
            "/api/admin/migration/seerr/{identity}/start",
            axum::routing::post(crate::auth_extra_routes::seerr_start),
        )
        .route(
            "/api/admin/native-reading/{identity}/migration/preview",
            axum::routing::post(crate::auth_extra_routes::native_preview),
        )
        .route(
            "/api/admin/catalog/{identity}/adoption-preview",
            axum::routing::post(crate::catalog_actions_routes::adoption_preview),
        )
        .route(
            "/api/admin/catalog/{identity}/adoption-apply",
            axum::routing::post(crate::catalog_actions_routes::adoption_apply),
        )
        .route(
            "/api/admin/catalog/{identity}/organize-preview",
            axum::routing::post(crate::catalog_actions_routes::organize_preview),
        )
        .route(
            "/api/admin/catalog/{identity}/organize-apply",
            axum::routing::post(crate::catalog_actions_routes::organize_apply),
        )
        .route(
            "/api/admin/catalog/{identity}/removal-preview",
            axum::routing::post(crate::catalog_actions_routes::removal_preview),
        )
        .route(
            "/api/admin/catalog/{identity}/remove-library",
            axum::routing::post(crate::catalog_actions_routes::remove_library),
        )
        .route(
            "/api/admin/catalog/{identity}/request-for",
            axum::routing::post(crate::catalog_actions_routes::request_for),
        )
        .route(
            "/api/admin/catalog/{identity}/numbering/preview",
            axum::routing::post(crate::catalog_actions_routes::numbering_preview),
        )
        .route(
            "/api/admin/catalog/{identity}/numbering",
            get(crate::catalog_actions_routes::numbering_get)
                .post(crate::catalog_actions_routes::numbering_save),
        )
        .route(
            "/api/admin/catalog/{identity}/numbering/groups",
            get(crate::catalog_actions_routes::numbering_groups),
        )
        .route(
            "/api/admin/catalog/{identity}/audience/sync/{provider}",
            get(crate::catalog_actions_routes::unavailable_sync_get)
                .post(crate::catalog_actions_routes::unavailable_sync_post),
        )
        .route(
            "/api/admin/catalog/{identity}/audience/nfo",
            get(crate::catalog_actions_routes::audience_nfo),
        )
        .route(
            "/api/admin/catalog/{identity}/subtitles/embedded",
            get(crate::catalog_actions_routes::embedded_subtitles)
                .post(crate::catalog_actions_routes::embedded_subtitles_post),
        )
        .route(
            "/api/admin/catalog/{identity}/subtitles/local",
            get(crate::catalog_actions_routes::local_subtitles)
                .post(crate::catalog_actions_routes::local_subtitles_post),
        )
        .route(
            "/api/admin/catalog/{identity}/subtitles/speech",
            axum::routing::post(crate::catalog_actions_routes::speech_subtitles),
        )
        .route(
            "/api/admin/library/setup/preview",
            axum::routing::post(crate::library_setup_routes::setup_preview),
        )
        .route(
            "/api/admin/library/setup/apply",
            axum::routing::post(crate::library_setup_routes::setup_apply),
        )
        .route(
            "/api/admin/library/storage",
            axum::routing::put(crate::library_setup_routes::storage),
        )
        .route(
            "/api/admin/library/move/preview",
            axum::routing::post(crate::library_setup_routes::move_preview),
        )
        .route(
            "/api/admin/library/move/execute",
            axum::routing::post(crate::library_setup_routes::move_execute),
        )
        .route(
            "/api/admin/library/move/{identity}",
            get(crate::library_setup_routes::move_status),
        )
        .route(
            "/api/admin/library/bulk-import/preview",
            axum::routing::post(crate::library_setup_routes::bulk_import_preview),
        )
        .route(
            "/api/admin/library/bulk-import/execute",
            axum::routing::post(crate::library_setup_routes::bulk_import_execute),
        )
        .route(
            "/api/admin/library/bulk-import/{batch}/{ordinal}/choices",
            get(crate::library_setup_routes::bulk_import_choices),
        )
        .route(
            "/api/admin/library/bulk-import/{batch}/{ordinal}/match",
            axum::routing::post(crate::library_setup_routes::bulk_import_match),
        )
        .route(
            "/api/admin/manual-import",
            get(crate::library_setup_routes::manual_import)
                .post(crate::library_setup_routes::manual_import_run),
        )
        .route(
            "/api/admin/collection-requests/{identity}/decision",
            axum::routing::post(crate::library_setup_routes::collection_decision),
        )
        .route(
            "/api/catalog/{identity}/cover",
            get(crate::media_routes::cover),
        )
        .route(
            "/api/catalog/{identity}/readers",
            get(crate::media_routes::readers),
        )
        .route(
            "/api/catalog/{identity}/providers",
            get(crate::media_routes::catalog_providers),
        )
        .route(
            "/api/catalog/{identity}/episodes",
            get(crate::media_routes::catalog_episodes),
        )
        .route(
            "/api/catalog/{identity}/episodes/unmonitor",
            axum::routing::post(crate::media_routes::unmonitor_episode),
        )
        .route(
            "/api/catalog/{identity}/book/{edition}/{chapter}",
            get(crate::media_routes::book).post(crate::media_routes::save_book_position),
        )
        .route(
            "/api/catalog/{identity}/book/{edition}/position-transfer",
            get(crate::media_routes::book_position_transfer)
                .post(crate::media_routes::book_position_transfer),
        )
        .route(
            "/api/catalog/{identity}/book/{edition}/image/{asset}",
            get(crate::media_routes::book_image),
        )
        .route(
            "/api/catalog/{identity}/comic/{edition}",
            get(crate::media_routes::comic),
        )
        .route(
            "/api/catalog/{identity}/comic/{edition}/page/{number}",
            get(crate::media_routes::comic_page),
        )
        .route(
            "/api/catalog/{identity}/pdf/{edition}",
            get(crate::media_routes::pdf),
        )
        .route(
            "/api/catalog/{identity}/audiobookshelf/{edition}/progress",
            get(crate::media_routes::audiobook_progress)
                .post(crate::media_routes::audiobook_progress),
        )
        .route(
            "/api/catalog/{identity}/audiobookshelf/{edition}/progress/native-transfer",
            axum::routing::post(crate::media_routes::audiobook_native_transfer),
        )
        .route(
            "/api/requests/{identity}/files/{job_id}/{position}",
            get(crate::media_routes::request_file),
        )
        .route(
            "/api/requests/{identity}/history-files/{fingerprint}",
            get(crate::media_routes::history_file),
        )
        .route(
            "/api/requests/{identity}/reading-edition",
            get(crate::media_routes::reading_edition_get)
                .post(crate::media_routes::reading_edition_post),
        )
        .route("/api/opds", get(crate::media_routes::opds))
        .route(
            "/api/opds/{identity}/{file}",
            get(crate::media_routes::opds_download),
        )
        .route("/api/help", get(crate::media_routes::help))
        .route(
            "/api/reading-shelves/{identity}/cbl",
            axum::routing::post(crate::media_routes::shelf_cbl),
        )
        .route(
            "/api/reading-shelves/{identity}/source-matches",
            axum::routing::post(crate::media_routes::shelf_source_matches),
        )
        .route(
            "/api/reading-source/resolve",
            axum::routing::post(crate::media_routes::reading_source_resolve),
        )
        .route(
            "/api/reading/edition-transfer/match",
            axum::routing::post(crate::media_routes::edition_transfer_match),
        )
        .route(
            "/api/reading/edition-transfer/batch",
            axum::routing::post(crate::media_routes::edition_transfer_batch),
        )
        .route(
            "/api/admin/guides",
            get(crate::misc_routes::guides),
        )
        .route(
            "/api/admin/guides/preview",
            axum::routing::post(crate::misc_routes::guide_preview),
        )
        .route(
            "/api/admin/profiles/import",
            axum::routing::post(crate::misc_routes::import_profile),
        )
        .route(
            "/api/admin/migration/arr/preview",
            axum::routing::post(crate::misc_routes::arr_preview),
        )
        .route(
            "/api/admin/native-reading/{identity}/migration/apply",
            axum::routing::post(crate::misc_routes::apply_native_migration),
        )
        .route(
            "/api/admin/releases/block",
            axum::routing::post(crate::misc_routes::block_release),
        )
        .route("/api/discover", get(crate::discover_routes::discover))
        .route("/api/explore", get(crate::discover_routes::explore))
        .route(
            "/api/explore/options",
            get(crate::discover_routes::explore_options),
        )
        .route("/api/charts", get(crate::discover_routes::charts))
        .route(
            "/api/charts/regions",
            get(crate::discover_routes::chart_regions),
        )
        .route("/api/calendar", get(crate::discover_routes::calendar))
        .route("/api/calendar.ics", get(crate::discover_routes::calendar_ics))
        .route("/calendar.ics", get(crate::discover_routes::calendar_ics))
        .route("/api/updates", get(crate::discover_routes::updates))
        .route(
            "/api/free-catalog",
            get(crate::discover_routes::free_catalog),
        )
        .route("/api/free-cover", get(crate::discover_routes::free_cover))
        .route(
            "/api/free-catalog/request",
            axum::routing::post(crate::discover_routes::free_catalog_request),
        )
        .route(
            "/api/plex-watchlist",
            get(crate::discover_routes::plex_watchlist)
                .post(crate::discover_routes::configure_plex_watchlist),
        )
        .route(
            "/api/people/{identity}",
            get(crate::discover_routes::people),
        )
        .route(
            "/api/catalog/person/{identity}/credits",
            get(crate::discover_routes::people),
        )
        .route(
            "/api/feedback",
            axum::routing::post(crate::discover_routes::feedback),
        )
        .route("/api/source", get(crate::discover_routes::source))
        .route(
            "/api/requests/shared",
            get(crate::discover_routes::shared_requests),
        )
        .route(
            "/api/request-options",
            get(crate::request_detail_routes::request_choices),
        )
        .route(
            "/api/requests/{identity}/options",
            get(crate::request_detail_routes::request_options)
                .post(crate::request_detail_routes::save_request_options),
        )
        .route(
            "/api/requests/{identity}/files",
            get(crate::request_detail_routes::files),
        )
        .route(
            "/api/requests/{identity}/releases",
            get(crate::request_detail_routes::releases),
        )
        .route(
            "/api/requests/{identity}/start",
            axum::routing::post(crate::request_detail_routes::start),
        )
        .route(
            "/api/requests/{identity}/remediate",
            axum::routing::post(crate::request_detail_routes::remediate),
        )
        .route(
            "/api/admin/library/inventory/refresh",
            axum::routing::post(crate::library_action_routes::inventory_refresh),
        )
        .route(
            "/api/admin/library/mappings",
            get(crate::library_action_routes::mappings_get)
                .post(crate::library_action_routes::mappings_save),
        )
        .route(
            "/api/admin/folders/profiles/preview",
            axum::routing::post(crate::library_action_routes::folder_profiles_preview),
        )
        .route(
            "/api/admin/folders/profiles/apply",
            axum::routing::post(crate::library_action_routes::folder_profiles_apply),
        )
        .route(
            "/api/admin/release-feed",
            axum::routing::post(crate::integration_routes::release_feed),
        )
        .route(
            "/api/admin/profiles/reading",
            axum::routing::post(crate::integration_routes::save_reading_profile),
        )
        .route(
            "/api/admin/audiobookshelf",
            get(crate::integration_routes::audiobookshelf_status),
        )
        .route(
            "/api/admin/audiobookshelf/books",
            get(crate::integration_routes::audiobookshelf_books),
        )
        .route(
            "/api/admin/audiobookshelf/settings",
            axum::routing::post(crate::audiobookshelf_routes::settings),
        )
        .route(
            "/api/admin/audiobookshelf/books/{identity}/metadata",
            get(crate::audiobookshelf_routes::metadata)
                .post(crate::audiobookshelf_routes::metadata),
        )
        .route(
            "/api/admin/audiobookshelf/{action}",
            axum::routing::post(crate::audiobookshelf_routes::action),
        )
        .route(
            "/api/account/reading-devices",
            get(crate::integration_routes::reading_devices)
                .post(crate::integration_routes::reading_devices)
                .delete(crate::integration_routes::reading_devices),
        )
        .route(
            "/api/webpush/remove",
            axum::routing::post(crate::integration_routes::webpush_remove),
        )
        .route("/api/admin/settings", get(crate::account_routes::settings))
        .route(
            "/api/admin/settings/overview",
            get(crate::account_routes::settings_overview),
        )
        .route("/api/admin/setup", get(crate::account_routes::setup_status))
        .route(
            "/api/admin/setup/progress",
            axum::routing::post(crate::account_routes::setup_progress),
        )
        .route(
            "/api/admin/setup/finish",
            axum::routing::post(crate::account_routes::setup_finish),
        )
        .route(
            "/api/admin/request-members",
            get(crate::account_routes::request_members),
        )
        .route(
            "/api/admin/download-preference",
            axum::routing::post(crate::account_routes::download_preference),
        )
        .route(
            "/api/admin/users/sync",
            axum::routing::post(crate::site_extra_routes::sync_users),
        )
        .route(
            "/api/admin/users/merge",
            axum::routing::post(crate::account_routes::merge_users),
        )
        .route(
            "/api/account/sign-ins",
            get(crate::account_routes::account_signins),
        )
        .route(
            "/api/notification-settings",
            get(crate::account_routes::notification_settings),
        )
        .route(
            "/api/admin/notification-settings",
            get(crate::account_routes::admin_notification_settings),
        )
        .route(
            "/api/notification-settings/channels",
            axum::routing::post(crate::account_routes::notification_save),
        )
        .route(
            "/api/admin/notification-settings/channels",
            axum::routing::post(crate::account_routes::admin_notification_save),
        )
        .route(
            "/api/notification-settings/channels/{identity}",
            axum::routing::delete(crate::account_routes::notification_delete),
        )
        .route(
            "/api/admin/notification-settings/channels/{identity}",
            axum::routing::delete(crate::account_routes::admin_notification_delete),
        )
        .route(
            "/api/admin/notification-settings/servers",
            axum::routing::post(crate::reading_routes::save_notification_server),
        )
        .route(
            "/api/webpush",
            get(crate::reading_routes::webpush_settings).post(crate::reading_routes::save_webpush),
        )
        .route(
            "/api/webpush/{identity}",
            axum::routing::delete(crate::reading_routes::delete_webpush),
        )
        .route(
            "/api/admin/reading-access",
            get(crate::reading_routes::reading_access_overview),
        )
        .route(
            "/api/admin/reading-access/grants",
            axum::routing::post(crate::reading_routes::grant_reading_access),
        )
        .route(
            "/api/admin/reading-access/grants/{identity}",
            axum::routing::delete(crate::reading_routes::revoke_reading_access),
        )
        .route(
            "/api/admin/reading-access/exceptions",
            axum::routing::post(crate::reading_routes::save_reading_exception),
        )
        .route(
            "/api/admin/reading-access/exceptions/{identity}",
            axum::routing::delete(crate::reading_routes::revoke_reading_exception),
        )
        .route(
            "/api/reading-shelves",
            get(crate::reading_routes::list_shelves).post(crate::reading_routes::create_shelf),
        )
        .route(
            "/api/reading-shelves/{identity}",
            get(crate::reading_routes::shelf_items),
        )
        .route(
            "/api/reading-shelves/{identity}/remove",
            axum::routing::post(crate::reading_routes::remove_shelf),
        )
        .route(
            "/api/reading-shelves/{identity}/titles",
            axum::routing::post(crate::reading_routes::set_shelf_title),
        )
        .route(
            "/api/reading-shelves/{identity}/export",
            get(crate::reading_routes::export_shelf),
        )
        .route(
            "/api/reading-shelves/{identity}/import",
            axum::routing::post(crate::reading_routes::import_shelf),
        )
        .route(
            "/api/catalog/{identity}/seasons",
            get(crate::catalog_admin_routes::seasons),
        )
        .route(
            "/api/catalog/{identity}/chapters",
            get(crate::catalog_admin_routes::chapters),
        )
        .route(
            "/api/admin/catalog/{identity}/audience",
            get(crate::catalog_admin_routes::audience_get)
                .post(crate::catalog_admin_routes::audience_save),
        )
        .route(
            "/api/admin/catalog/{identity}/managed-copy-requests",
            get(crate::catalog_admin_routes::managed_copy_requests),
        )
        .route(
            "/api/admin/catalog/{identity}/resume-acquisition",
            axum::routing::post(crate::catalog_admin_routes::resume_acquisition),
        )
        .route(
            "/api/admin/catalog/{identity}/release-override",
            axum::routing::post(crate::catalog_admin_routes::release_override),
        )
        .route(
            "/api/admin/releases/audit",
            get(crate::catalog_admin_routes::release_audit),
        )
        .route(
            "/api/admin/releases/sync",
            axum::routing::post(crate::catalog_admin_routes::release_sync),
        )
        .route(
            "/api/admin/library/video-policy",
            get(crate::catalog_admin_routes::video_policy_get)
                .post(crate::catalog_admin_routes::video_policy_save),
        )
        .route(
            "/api/admin/library/setup",
            get(crate::catalog_admin_routes::library_setup),
        )
        .route(
            "/api/admin/library/duplicates",
            get(crate::catalog_admin_routes::duplicates),
        )
        .route(
            "/api/admin/library/operations/{identity}",
            get(crate::catalog_admin_routes::operation_status),
        )
        .route(
            "/api/admin/migration/arr",
            get(crate::admin_tools_routes::arr_history),
        )
        .route(
            "/api/admin/migration/arr/{plan}/{action}",
            axum::routing::post(crate::admin_tools_routes::arr_transition),
        )
        .route(
            "/api/admin/migration/seerr",
            get(crate::admin_tools_routes::seerr_history),
        )
        .route(
            "/api/admin/migration/seerr/{plan}",
            get(crate::admin_tools_routes::seerr_status),
        )
        .route(
            "/api/admin/native-reading",
            get(crate::admin_tools_routes::native_reading)
                .post(crate::admin_tools_routes::save_native_reading),
        )
        .route(
            "/api/admin/problems",
            get(crate::admin_tools_routes::problems),
        )
        .route(
            "/api/admin/problems/{reference}/review",
            axum::routing::post(crate::admin_tools_routes::review_problem),
        )
        .route(
            "/api/admin/releases",
            get(crate::admin_tools_routes::releases),
        )
        .route(
            "/api/admin/releases/block/{key}",
            axum::routing::delete(crate::admin_tools_routes::unblock_release),
        )
        .route(
            "/api/admin/release-delays",
            axum::routing::post(crate::admin_tools_routes::release_delays),
        )
        .route(
            "/api/admin/release-grace-hours",
            get(crate::decisioning_routes::release_grace_hours)
                .post(crate::decisioning_routes::release_grace_hours_save),
        )
        .route(
            "/api/admin/release-profiles",
            get(crate::decisioning_routes::release_profiles)
                .post(crate::decisioning_routes::release_profile_create),
        )
        .route(
            "/api/admin/release-profiles/{id}",
            axum::routing::put(crate::decisioning_routes::release_profile_update)
                .patch(crate::decisioning_routes::release_profile_update)
                .delete(crate::decisioning_routes::release_profile_delete),
        )
        .route(
            "/api/admin/quality-definitions",
            get(crate::decisioning_routes::quality_definitions)
                .post(crate::decisioning_routes::quality_definitions_save)
                .put(crate::decisioning_routes::quality_definitions_save),
        )
        .route(
            "/api/admin/quality-definitions/{quality}",
            axum::routing::delete(crate::decisioning_routes::quality_definition_delete),
        )
        .route(
            "/api/admin/cache/clear",
            axum::routing::post(crate::admin_tools_routes::cache_clear),
        )
        .route("/api/library", get(crate::library_routes::browse))
        .route(
            "/api/library/filters",
            get(crate::library_filter_routes::list).post(crate::library_filter_routes::create),
        )
        .route(
            "/api/library/filters/{identity}",
            axum::routing::put(crate::library_filter_routes::update)
                .delete(crate::library_filter_routes::delete),
        )
        .route(
            "/api/library/view",
            get(crate::library_filter_routes::view_get).post(crate::library_filter_routes::view_set),
        )
        .route(
            "/api/v1/library/filters",
            get(crate::library_filter_routes::list).post(crate::library_filter_routes::create),
        )
        .route(
            "/api/v1/library/filters/{identity}",
            axum::routing::put(crate::library_filter_routes::update)
                .delete(crate::library_filter_routes::delete),
        )
        .route(
            "/api/v1/library/view",
            get(crate::library_filter_routes::view_get).post(crate::library_filter_routes::view_set),
        )
        .route(
            "/api/catalog/{identity}",
            get(crate::library_routes::detail),
        )
        .route(
            "/api/catalog/{identity}/breakdown",
            get(crate::library_routes::catalog_breakdown),
        )
        .route(
            "/api/admin/subtitles/settings",
            get(crate::subtitle_routes::settings).post(crate::subtitle_routes::save_settings),
        )
        .route(
            "/api/admin/subtitles/providers/{key}",
            axum::routing::post(crate::subtitle_routes::save_provider),
        )
        .route(
            "/api/admin/subtitles/provider-accounts",
            axum::routing::post(crate::subtitle_routes::save_provider_account),
        )
        .route(
            "/api/admin/subtitles/provider-accounts/{account_id}",
            axum::routing::post(crate::subtitle_routes::update_provider_account)
                .delete(crate::subtitle_routes::delete_provider_account),
        )
        .route(
            "/api/admin/catalog/{identity}/subtitles/preferences",
            get(crate::subtitle_routes::title_preferences)
                .post(crate::subtitle_routes::save_title_preferences),
        )
        .route(
            "/api/admin/subtitles/folders/{folder_id}",
            axum::routing::post(crate::subtitle_routes::save_folder),
        )
        .route(
            "/api/admin/subtitles/tag-profiles",
            get(crate::subtitle_routes::tag_profiles_list)
                .post(crate::subtitle_routes::save_tag_profile),
        )
        .route(
            "/api/admin/subtitles/tag-profiles/{tag_id}",
            axum::routing::delete(crate::subtitle_routes::delete_tag_profile),
        )
        .route(
            "/api/admin/subtitles/hook",
            get(crate::subtitle_routes::hook_settings_get)
                .post(crate::subtitle_routes::save_hook_settings),
        )
        .route(
            "/api/admin/subtitles/blacklist",
            get(crate::subtitle_routes::blacklist_get).post(crate::subtitle_routes::blacklist_add),
        )
        .route(
            "/api/admin/subtitles/blacklist/{id}",
            axum::routing::delete(crate::subtitle_routes::blacklist_remove),
        )
        .route(
            "/api/admin/subtitles/language-mappings",
            get(crate::subtitle_routes::language_mappings_get)
                .post(crate::subtitle_routes::language_mappings_save),
        )
        .route(
            "/api/admin/subtitles/processing",
            get(crate::subtitle_routes::processing_get)
                .post(crate::subtitle_routes::processing_save),
        )
        .route(
            "/api/admin/subtitles/anti-captcha",
            get(crate::subtitle_routes::anti_captcha_get)
                .post(crate::subtitle_routes::anti_captcha_save),
        )
        .route(
            "/api/admin/subtitles/wanted",
            get(crate::subtitle_routes::wanted),
        )
        .route("/api/admin/subtitles", get(crate::subtitle_routes::jobs))
        .route(
            "/api/admin/catalog/{identity}/subtitles/scan",
            axum::routing::post(crate::subtitle_routes::scan),
        )
        .route(
            "/api/admin/media-servers/libraries",
            axum::routing::get(crate::subtitle_routes::media_server_libraries_route),
        )
        .route(
            "/api/admin/catalog/{identity}/subtitles/queue",
            axum::routing::post(crate::subtitle_routes::queue_title_subtitles),
        )
        .route(
            "/api/admin/subtitles/{identity}/{action}",
            axum::routing::post(crate::subtitle_routes::action),
        )
        .route(
            "/api/wanted/missing",
            get(crate::operations_routes::wanted_missing),
        )
        .route(
            "/api/wanted/cutoff",
            get(crate::operations_routes::wanted_cutoff),
        )
        .route(
            "/api/wanted/search",
            axum::routing::post(crate::operations_routes::wanted_search),
        )
        .route(
            "/api/admin/jobs/{identity}/{operation}",
            axum::routing::post(crate::library_setup_routes::job_control),
        )
        .route(
            "/api/admin/library/inventory",
            get(crate::operations_routes::inventory_status),
        )
        .route(
            "/api/admin/library/recycle-bin",
            get(crate::operations_routes::recycle_list),
        )
        .route(
            "/api/admin/library/recycle-bin/policy",
            axum::routing::post(crate::operations_routes::recycle_policy),
        )
        .route(
            "/api/admin/library/recycle-bin/{identity}/{operation}",
            axum::routing::post(crate::operations_routes::recycle_operation),
        )
        .route(
            "/api/catalog/{identity}/collections",
            get(crate::collection_routes::options),
        )
        .route(
            "/api/catalog/{identity}/collections/preview",
            get(crate::collection_routes::preview),
        )
        .route(
            "/api/catalog/{identity}/collections/request",
            axum::routing::post(crate::collection_routes::request),
        )
        .route(
            "/api/admin/collections/auto-add",
            get(crate::collection_routes::auto_add_settings)
                .post(crate::collection_routes::save_auto_add_settings),
        )
        .route(
            "/api/v1/collections/auto-add",
            get(crate::collection_routes::auto_add_settings)
                .post(crate::collection_routes::save_auto_add_settings),
        )
        .route(
            "/api/collection-requests/{identity}",
            axum::routing::delete(crate::collection_routes::delete_request),
        )
        .route(
            "/api/collection-requests/{identity}/monitor",
            axum::routing::post(crate::collection_routes::monitor),
        )
        .route(
            "/api/requests",
            get(crate::request_routes::list).post(crate::request_routes::create),
        )
        .route(
            "/api/requests/{identity}",
            get(crate::request_routes::detail).delete(crate::request_routes::cancel),
        )
        .route("/api/notifications", get(crate::notification_routes::list))
        .route(
            "/api/notifications/read",
            axum::routing::post(crate::notification_routes::mark_read),
        )
        .route("/api/watchlist", get(crate::community_routes::watchlist))
        .route(
            "/api/catalog/{identity}/watchlist",
            axum::routing::post(crate::community_routes::update_watchlist),
        )
        .route(
            "/api/admin/blocklist",
            get(crate::community_routes::blocklist),
        )
        .route(
            "/api/admin/catalog/{identity}/block",
            axum::routing::post(crate::community_routes::update_block),
        )
        .route(
            "/api/issues",
            get(crate::community_routes::issues).post(crate::community_routes::create_issue),
        )
        .route(
            "/api/issues/{identity}",
            get(crate::community_routes::issue_detail),
        )
        .route(
            "/api/issues/{identity}/comments",
            axum::routing::post(crate::community_routes::add_comment),
        )
        .route(
            "/api/issues/{identity}/state",
            axum::routing::post(crate::community_routes::update_issue_state),
        )
        .route("/api/free-sources", get(crate::policy_routes::free_sources))
        .route(
            "/api/request-policy",
            get(crate::policy_routes::own_request_policy),
        )
        .route(
            "/api/admin/request-policy",
            get(crate::policy_routes::admin_request_policy)
                .post(crate::policy_routes::save_request_policy),
        )
        .route(
            "/api/admin/movie-window",
            axum::routing::post(crate::policy_routes::save_movie_window),
        )
        .route(
            "/api/admin/users/{identity}/content-policy",
            axum::routing::post(crate::policy_routes::save_content_policy),
        )
        .route(
            "/api/admin/naming",
            get(crate::policy_routes::admin_naming).post(crate::policy_routes::save_naming),
        )
        .route(
            "/api/admin/naming/preview",
            axum::routing::post(crate::policy_routes::preview_naming),
        )
        .route(
            "/api/admin/profiles/{identity}",
            axum::routing::post(crate::policy_routes::save_profile_full),
        )
        .route(
            "/api/admin/profiles/{identity}/video-policy",
            axum::routing::post(crate::policy_routes::save_video_policy),
        )
        .route(
            "/api/admin/profiles/{identity}/delays",
            axum::routing::post(crate::policy_routes::save_profile_delays),
        )
        .route(
            "/api/admin/custom-formats",
            get(crate::custom_format_routes::list).post(crate::custom_format_routes::create),
        )
        .route(
            "/api/admin/custom-formats/{identity}",
            axum::routing::put(crate::custom_format_routes::update)
                .delete(crate::custom_format_routes::delete),
        )
        .route(
            "/api/admin/profiles/{identity}/formats",
            axum::routing::post(crate::custom_format_routes::save_profile_formats),
        )
        .route(
            "/api/admin/profilarr/status",
            get(crate::profilarr_routes::status),
        )
        .route(
            "/api/admin/profilarr/import",
            axum::routing::post(crate::profilarr_routes::import_now),
        )
        .route(
            "/api/admin/profilarr/import/preview",
            axum::routing::post(crate::profilarr_routes::import_preview),
        )
        .route(
            "/api/admin/profilarr/regexes",
            get(crate::profilarr_routes::list_regexes).post(crate::profilarr_routes::create_regex),
        )
        .route(
            "/api/admin/profilarr/regexes/{identity}",
            axum::routing::put(crate::profilarr_routes::update_regex)
                .delete(crate::profilarr_routes::delete_regex),
        )
        .route(
            "/api/admin/profilarr/validate-regex",
            axum::routing::post(crate::profilarr_routes::validate_regex),
        )
        .route(
            "/api/admin/profilarr/formats",
            get(crate::profilarr_routes::list_formats).post(crate::profilarr_routes::create_format),
        )
        .route(
            "/api/admin/profilarr/formats/test",
            axum::routing::post(crate::profilarr_routes::test_format),
        )
        .route(
            "/api/admin/profilarr/formats/{identity}",
            get(crate::profilarr_routes::get_format)
                .put(crate::profilarr_routes::update_format)
                .delete(crate::profilarr_routes::delete_format),
        )
        .route(
            "/api/admin/profilarr/profiles",
            get(crate::profilarr_routes::list_profiles).post(crate::profilarr_routes::create_profile),
        )
        .route(
            "/api/admin/profilarr/profiles/{identity}",
            get(crate::profilarr_routes::get_profile)
                .put(crate::profilarr_routes::update_profile)
                .delete(crate::profilarr_routes::delete_profile),
        )
        .route(
            "/api/admin/profilarr/profiles/{identity}/test",
            axum::routing::post(crate::profilarr_routes::test_profile),
        )
        .route(
            "/api/admin/profilarr/simulate",
            axum::routing::post(crate::profilarr_routes::simulate),
        )
        .route(
            "/api/admin/profilarr/releases",
            get(crate::profilarr_routes::recent_releases),
        )
        .route(
            "/api/admin/profilarr/changes",
            get(crate::profilarr_routes::list_changes),
        )
        .route(
            "/api/admin/profilarr/changes/{identity}/apply",
            axum::routing::post(crate::profilarr_routes::apply_change),
        )
        .route(
            "/api/admin/profilarr/changes/{identity}/dismiss",
            axum::routing::post(crate::profilarr_routes::dismiss_change),
        )
        .route(
            "/api/admin/profilarr/changes/resolve",
            axum::routing::post(crate::profilarr_routes::resolve_changes),
        )
        .route(
            "/api/admin/profilarr/settings",
            get(crate::profilarr_routes::get_settings)
                .put(crate::profilarr_routes::save_settings),
        )
        .route(
            "/api/admin/profilarr/runs",
            get(crate::profilarr_routes::list_runs),
        )
        .route(
            "/api/admin/profilarr/runs/{identity}/rollback",
            axum::routing::post(crate::profilarr_routes::rollback_run),
        )
        .route(
            "/api/admin/profilarr/history",
            get(crate::profilarr_routes::list_history),
        )
        .route(
            "/api/admin/profilarr/diagnostics",
            get(crate::profilarr_routes::diagnostics),
        )
        .route(
            "/api/admin/profilarr/repair",
            axum::routing::post(crate::profilarr_routes::repair),
        )
        .route(
            "/api/admin/profilarr/mappings",
            get(crate::profilarr_routes::mappings),
        )
        .route(
            "/api/tags",
            get(crate::tag_routes::list_tags),
        )
        .route(
            "/api/admin/tags",
            get(crate::tag_routes::admin_list).post(crate::tag_routes::admin_create),
        )
        .route(
            "/api/admin/tags/{identity}",
            axum::routing::put(crate::tag_routes::admin_update)
                .delete(crate::tag_routes::admin_delete),
        )
        .route(
            "/api/requests/{identity}/tags",
            axum::routing::post(crate::tag_routes::set_request_tags),
        )
        .route(
            "/api/admin/tag-scopes",
            get(crate::tag_routes::admin_tag_scopes)
                .post(crate::tag_routes::admin_tag_scopes_save),
        )
        .route(
            "/api/admin/titles/{catalog_id}/monitor",
            get(crate::tag_routes::admin_monitor_get)
                .post(crate::tag_routes::admin_monitor_set),
        )
        .route(
            "/api/admin/monitor/refresh",
            axum::routing::post(crate::tag_routes::admin_monitor_refresh),
        )
        .route(
            "/api/admin/api-keys",
            get(crate::api_key_routes::list).post(crate::api_key_routes::create),
        )
        .route(
            "/api/admin/api-keys/{identity}/rotate",
            axum::routing::post(crate::api_key_routes::rotate),
        )
        .route(
            "/api/admin/api-keys/{identity}",
            axum::routing::delete(crate::api_key_routes::revoke),
        )
        .route(
            "/api/admin/webhooks",
            get(crate::webhook_routes::list).post(crate::webhook_routes::create),
        )
        .route(
            "/api/admin/webhooks/{identity}",
            axum::routing::delete(crate::webhook_routes::delete),
        )
        .route(
            "/api/admin/webhooks/{identity}/rotate",
            axum::routing::post(crate::webhook_routes::rotate),
        )
        .route(
            "/api/admin/webhooks/{identity}/events",
            get(crate::webhook_routes::events),
        )
        .route(
            "/api/webhooks/inbound/{identity}",
            axum::routing::post(crate::webhook_routes::inbound),
        )
        // Versioned, key-authenticated API (X-Api-Key header or ?apikey=).
        // Each route reuses the session handler; the guard turns a valid key
        // into the owning administrator's identity.
        .route("/api/v1/library", get(crate::library_routes::browse))
        .route(
            "/api/v1/requests",
            get(crate::request_routes::list).post(crate::request_routes::create),
        )
        .route(
            "/api/v1/requests/{identity}",
            get(crate::request_routes::detail).delete(crate::request_routes::cancel),
        )
        .route(
            "/api/v1/wanted/missing",
            get(crate::operations_routes::wanted_missing),
        )
        .route(
            "/api/v1/wanted/cutoff",
            get(crate::operations_routes::wanted_cutoff),
        )
        .route(
            "/api/v1/wanted/search",
            axum::routing::post(crate::operations_routes::wanted_search),
        )
        .route("/api/v1/search/id", get(crate::catalog_routes::typed_search).post(crate::catalog_routes::typed_search))
        .route(
            "/api/admin/releases/bulk-grab",
            axum::routing::post(crate::library_setup_routes::bulk_grab),
        )
        .route(
            "/api/v1/releases/bulk-grab",
            axum::routing::post(crate::library_setup_routes::bulk_grab),
        )
        .route(
            "/api/admin/indexers/health",
            get(crate::indexer_routes::health),
        )
        .route(
            "/api/admin/indexers",
            get(crate::native_indexer_routes::list)
                .post(crate::native_indexer_routes::save),
        )
        .route(
            "/api/admin/indexers/test",
            axum::routing::post(crate::native_indexer_routes::test),
        )
        .route(
            "/api/admin/indexer-profiles",
            get(crate::indexer_extra_routes::profiles_list).post(crate::indexer_extra_routes::profile_save),
        )
        .route(
            "/api/admin/indexer-profiles/{name}",
            axum::routing::delete(crate::indexer_extra_routes::profile_remove),
        )
        .route(
            "/api/admin/indexer-apps",
            get(crate::indexer_extra_routes::apps_list).post(crate::indexer_extra_routes::app_save),
        )
        .route(
            "/api/admin/indexer-apps/sync",
            axum::routing::post(crate::indexer_extra_routes::apps_sync),
        )
        .route(
            "/api/admin/indexer-apps/{identity}",
            axum::routing::delete(crate::indexer_extra_routes::app_remove),
        )
        .route(
            "/api/admin/indexer-apps/{identity}/test",
            axum::routing::post(crate::indexer_extra_routes::app_test),
        )
        .route(
            "/api/admin/indexer-usage",
            get(crate::indexer_extra_routes::usage).post(crate::indexer_extra_routes::usage_reset),
        )
        .route(
            "/api/admin/analytics",
            get(crate::indexer_extra_routes::analytics_get)
                .post(crate::indexer_extra_routes::analytics_set)
                .delete(crate::indexer_extra_routes::analytics_reset),
        )
        .route(
            "/api/admin/tvdb-feed",
            get(crate::indexer_extra_routes::tvdb_get).post(crate::indexer_extra_routes::tvdb_set_key),
        )
        .route(
            "/api/admin/tvdb-feed/sync",
            axum::routing::post(crate::indexer_extra_routes::tvdb_sync),
        )
        .route("/indexers/aggregate/api", get(crate::indexer_extra_routes::newznab_all))
        .route("/indexers/{identity}/api", get(crate::indexer_extra_routes::newznab_one))
        .merge(crate::arr_v3_routes::routes())
        // Live-event feed analogue for Bazarr's library sync (parity row 151).
        .route(
            "/signalr/messages/negotiate",
            axum::routing::post(crate::arr_v3_signalr::negotiate),
        )
        .route("/signalr/messages", get(crate::arr_v3_signalr::hub))
        .route(
            "/signalr/negotiate",
            get(crate::arr_v3_signalr::legacy_negotiate).post(crate::arr_v3_signalr::negotiate),
        )
        .route("/signalr/connect", get(crate::arr_v3_signalr::legacy_connect))
        .route("/signalr/start", get(crate::arr_v3_signalr::legacy_start))
        .route(
            "/api/admin/indexers/{identity}",
            axum::routing::delete(crate::native_indexer_routes::remove),
        )
        .route(
            "/api/v1/indexers/health",
            get(crate::indexer_routes::health),
        )
        .route("/api/v1/calendar", get(crate::discover_routes::calendar))
        .route("/api/v1/tags", get(crate::tag_routes::list_tags))
        .route(
            "/api/v1/queue",
            get(crate::download_routes::queue),
        )
        .route(
            "/api/v1/queue/action",
            axum::routing::post(crate::download_routes::queue_action),
        )
        .route(
            "/api/v1/jobs/{identity}/{operation}",
            axum::routing::post(crate::library_setup_routes::job_control),
        )
        .route(
            "/api/v1/backups",
            get(crate::admin_service_routes::backups)
                .post(crate::admin_service_routes::create_backup),
        )
        .route(
            "/api/v1/backups/{name}/restore",
            axum::routing::post(crate::admin_service_routes::restore_backup),
        )
        // Profiles, history and organise/rename aliases: same handlers and
        // payload shapes as the session routes (/api/admin/profiles,
        // /api/admin/activity, /api/admin/catalog/{id}/organize-*).
        .route(
            "/api/v1/profiles",
            get(crate::policy_routes::admin_profiles),
        )
        .route(
            "/api/v1/profiles/defaults",
            axum::routing::post(crate::policy_routes::save_profile_default),
        )
        .route(
            "/api/v1/profiles/import",
            axum::routing::post(crate::misc_routes::import_profile),
        )
        .route(
            "/api/v1/profiles/reading",
            axum::routing::post(crate::integration_routes::save_reading_profile),
        )
        .route(
            "/api/v1/profiles/{identity}/video-policy",
            axum::routing::post(crate::policy_routes::save_video_policy),
        )
        .route(
            "/api/v1/profiles/{identity}/delays",
            axum::routing::post(crate::policy_routes::save_profile_delays),
        )
        .route(
            "/api/v1/profiles/{identity}/formats",
            axum::routing::post(crate::custom_format_routes::save_profile_formats),
        )
        .route(
            "/api/v1/history",
            get(crate::policy_routes::admin_activity),
        )
        .route(
            "/api/v1/history/{catalog_id}",
            get(crate::policy_routes::admin_activity_detail),
        )
        .route(
            "/api/v1/organise/{identity}/preview",
            axum::routing::post(crate::catalog_actions_routes::organize_preview),
        )
        .route(
            "/api/v1/organise/{identity}/apply",
            axum::routing::post(crate::catalog_actions_routes::organize_apply),
        )
        .route(
            "/api/v1/rename/{identity}/preview",
            axum::routing::post(crate::catalog_actions_routes::organize_preview),
        )
        .route(
            "/api/v1/rename/{identity}/apply",
            axum::routing::post(crate::catalog_actions_routes::organize_apply),
        )
        .route(
            "/api/v1/library/inventory/refresh",
            axum::routing::post(crate::library_action_routes::inventory_refresh),
        )
        .route(
            "/api/v1/lists/{identity}/sync",
            axum::routing::post(crate::admin_service_routes::sync_list),
        )
        // OpenAPI document. Deliberately readable without a key, like the
        // repository copy in docs/openapi.json (route names only, no data).
        .route("/api/v1/openapi.json", get(openapi_document))
        .route(
            "/api/admin/download-controls",
            get(crate::download_routes::get_controls).post(crate::download_routes::save_controls),
        )
        .route(
            "/api/admin/downloads/queue",
            get(crate::download_routes::queue),
        )
        .route(
            "/api/admin/downloads/queue/action",
            axum::routing::post(crate::download_routes::queue_action),
        )
        .route(
            "/api/admin/requests/{identity}/decision",
            axum::routing::post(crate::policy_routes::decide_request),
        )
        .route(
            "/api/admin/folders",
            axum::routing::post(crate::policy_routes::create_folder),
        )
        .route(
            "/api/admin/folders/{identity}",
            axum::routing::put(crate::policy_routes::update_folder),
        )
        .route(
            "/api/admin/activity",
            get(crate::policy_routes::admin_activity),
        )
        .route(
            "/api/admin/activity/{catalog_id}",
            get(crate::policy_routes::admin_activity_detail),
        )
        .route(
            "/api/admin/profiles",
            get(crate::policy_routes::admin_profiles),
        )
        .route(
            "/api/admin/profiles/defaults",
            axum::routing::post(crate::policy_routes::save_profile_default),
        )
        .route("/api/version", get(crate::admin_routes::get_version))
        .route(
            "/api/admin/diagnostics",
            get(crate::admin_routes::get_diagnostics),
        )
        .route("/api/admin/logs", get(crate::admin_routes::logs))
        .route(
            "/api/admin/library/rename/preview",
            axum::routing::post(crate::admin_routes::rename_preview),
        )
        .route(
            "/api/admin/library/rename/apply",
            axum::routing::post(crate::admin_routes::rename_apply),
        )
        .route(
            "/api/admin/library/placement/repair",
            get(crate::admin_routes::placement_repair_preview)
                .post(crate::admin_routes::placement_repair_apply),
        )
        .route(
            "/api/admin/library/unmapped",
            get(crate::admin_routes::library_unmapped),
        )
        .route(
            "/api/admin/library/unmapped/match",
            axum::routing::post(crate::admin_routes::library_unmapped_match),
        )
        .route(
            "/api/admin/library/unmapped/delete",
            axum::routing::post(crate::admin_routes::library_unmapped_delete),
        )
        .route(
            "/api/admin/library/unmapped/add-missing",
            axum::routing::post(crate::library_parity_routes::unmapped_add_missing),
        )
        .route(
            "/api/admin/library/mass-edit/preview",
            axum::routing::post(crate::library_parity_routes::mass_edit_preview),
        )
        .route(
            "/api/admin/library/mass-edit/apply",
            axum::routing::post(crate::library_parity_routes::mass_edit_apply),
        )
        .route(
            "/api/admin/library/mass-edit/journal",
            get(crate::library_parity_routes::mass_edit_journal),
        )
        .route(
            "/api/admin/lists/exclusions",
            get(crate::admin_service_routes::list_exclusions)
                .post(crate::admin_service_routes::add_list_exclusion),
        )
        .route(
            "/api/admin/lists/exclusions/{identity}",
            axum::routing::delete(crate::admin_service_routes::delete_list_exclusion),
        )
        .route(
            "/api/admin/lists/{identity}/exclusions",
            axum::routing::post(crate::admin_service_routes::add_scoped_list_exclusion),
        )
        .route(
            "/api/v1/lists/exclusions",
            get(crate::admin_service_routes::list_exclusions)
                .post(crate::admin_service_routes::add_list_exclusion),
        )
        .route(
            "/api/v1/lists/exclusions/{identity}",
            axum::routing::delete(crate::admin_service_routes::delete_list_exclusion),
        )
        .route(
            "/api/v1/lists/{identity}/exclusions",
            axum::routing::post(crate::admin_service_routes::add_scoped_list_exclusion),
        )
        .route("/api/admin/users", get(crate::admin_routes::admin_users))
        .route(
            "/api/admin/users/{identity}/access",
            axum::routing::post(crate::admin_routes::update_access),
        )
        .route(
            "/api/admin/users/{identity}/privileges",
            axum::routing::post(crate::admin_routes::delegated_access),
        )
        .route(
            "/api/admin/privileges",
            get(crate::admin_routes::privilege_directory),
        )
        .route(
            "/api/admin/privileges/bulk",
            axum::routing::post(crate::admin_routes::bulk_delegated_access),
        )
        .route(
            "/api/admin/engine",
            get(crate::admin_routes::get_engine)
                .post(crate::admin_routes::set_engine),
        )
        .route(
            "/api/admin/connections",
            get(crate::connections_routes::health),
        )
        .route(
            "/api/admin/connections/configuration",
            get(crate::connections_routes::configuration),
        )
        .route(
            "/api/admin/connections/{key}/test",
            axum::routing::post(crate::connections_routes::test),
        )
        .route(
            "/api/admin/connections/{key}",
            axum::routing::post(crate::connections_routes::save),
        )
        .route(
            "/api/admin/connections/legacy-import",
            get(crate::connections_routes::legacy_import_preview)
                .post(crate::connections_routes::legacy_import_apply),
        )
        .route(
            "/api/admin/local-invitations",
            get(crate::local_invitation_routes::list).post(crate::local_invitation_routes::invite),
        )
        .route(
            "/api/admin/local-invitations/revoke",
            axum::routing::post(crate::local_invitation_routes::revoke),
        )
        .route(
            "/api/auth/local-invitation",
            axum::routing::post(crate::local_invitation_routes::accept),
        )
        .nest_service("/assets", assets)
        .route("/brand-assets/{name}", get(brand_asset))
        .route("/service-worker.js", get(service_worker))
        .fallback(fallback)
        .with_state(state.clone());
    // Guard runs before routing so URL-base prefixes can be stripped before
    // the router sees the request. Wrapping the inner router in a fallback
    // service keeps `axum::Router`'s public type while moving the middleware
    // ahead of route matching.
    let guarded = tower::ServiceBuilder::new()
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .service(inner);
    Router::new()
        .fallback_service(guarded)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers,
        ))
        .layer(tower_http::compression::CompressionLayer::new())
        .with_state(state)
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Value> {
    let healthy = state.db.read().is_ok();
    let current = if healthy { "ok" } else { "degraded" };
    let previous: Option<String> = state
        .db
        .read()
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT value FROM engine_setting WHERE key='health-state'",
                [],
                |row| row.get(0),
            )
            .ok()
        });
    if previous.as_deref() != Some(current) {
        // Record the transition so health_issue / health_restored automation
        // events fire once per state change, not on every poll.
        let _ = state.db.write(|conn| {
            let category = if healthy { "health_restored" } else { "health_issue" };
            let message = if healthy {
                "Stories on Hand health checks are passing."
            } else {
                "Stories on Hand health checks are failing."
            };
            let _ = soh_core::notifications::automation_event(
                conn,
                category,
                "Health check",
                message,
                None,
                &format!("health:{current}:{}", now_unix()),
            );
            let _ = conn.execute(
                "INSERT INTO engine_setting(key,value) VALUES('health-state',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [current],
            );
            Ok(())
        });
    }
    let memory = soh_core::memory::stats();
    Json(json!({
        "ok": healthy,
        "mode": state.config.health_mode(),
        "memory": {
            "rssMb": memory.rss_mb(),
            "peakRssMb": memory.peak_rss_mb(),
            "threads": memory.threads,
        }
    }))
}

/// OpenAPI 3.1 document for every `/api/v1` route, embedded at build time so
/// the served copy and `docs/openapi.json` can never drift apart.
const OPENAPI_DOCUMENT: &str = include_str!("../../../docs/openapi.json");

async fn openapi_document() -> Response {
    (
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        OPENAPI_DOCUMENT,
    )
        .into_response()
}

async fn brand_asset(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    const BRAND_ASSETS: &[&str] = &[
        "brand.css",
        "stories-mark.png",
        "stories-wordmark.png",
        "stories-icon.png",
    ];
    if !BRAND_ASSETS.contains(&name.as_str()) {
        return json_error(StatusCode::NOT_FOUND, GENERIC_ERROR);
    }
    serve_file(&state.assets_dir.join(&name), Some("public, max-age=300")).await
}

async fn service_worker(State(state): State<Arc<AppState>>) -> Response {
    let mut response = serve_file(&state.assets_dir.join("service-worker.js"), None).await;
    if response.status().is_success() {
        response
            .headers_mut()
            .insert("service-worker-allowed", HeaderValue::from_static("/"));
    }
    response
}

async fn serve_file(path: &std::path::Path, cache_control: Option<&'static str>) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let mut response = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime.as_ref())
                .body(Body::from(bytes))
                .unwrap();
            if let Some(cache) = cache_control {
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            }
            response
        }
        Err(_) => json_error(StatusCode::NOT_FOUND, GENERIC_ERROR),
    }
}

/// SPA fallback mirroring the Flask routes: the known page paths serve
/// `index.html`; unknown API/asset paths return JSON 404; unknown HTML
/// navigation redirects to `/`; everything else is a JSON 404.
async fn fallback(State(state): State<Arc<AppState>>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let accept = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let method = request.method().clone();
    if is_api_path(&path) || path.starts_with("/assets") {
        return json_error(StatusCode::NOT_FOUND, GENERIC_ERROR);
    }
    if (method == Method::GET || method == Method::HEAD) && state.setup_required() {
        if path == "/setup" || path == "/" {
            return serve_first_run(&state).await;
        }
        if is_page_route(&path) || accept.contains("text/html") {
            return Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, "/setup")
                .body(Body::empty())
                .unwrap();
        }
    }
    if (method == Method::GET || method == Method::HEAD) && is_page_route(&path) {
        let signed_in = request.extensions().get::<SessionCtx>()
            .is_some_and(|session| session.data.contains_key("user_id"));
        let hub_page = matches!(path.as_str(),
            "/" | "/login" | "/discover" | "/search" | "/library" | "/requests" | "/watchlist"
            | "/wanted" | "/calendar" | "/issues" | "/settings" | "/releases");
        // The compiled document contains no private data. All records and
        // mutations still go through the authenticated, CSRF-checked API.
        return serve_index(&state, signed_in && hub_page && !demo_enabled(&state)).await;
    }
    if (method == Method::GET || method == Method::HEAD) && accept.contains("text/html") {
        return Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, "/")
            .body(Body::empty())
            .unwrap();
    }
    json_error(StatusCode::NOT_FOUND, GENERIC_ERROR)
}

/// Page routes served by the Python `index` view (see `docs/routes.json`).
fn is_page_route(path: &str) -> bool {
    const PAGES: &[&str] = &[
        "/",
        "/login",
        "/discover",
        "/search",
        "/free",
        "/charts",
        "/explore",
        "/requests",
        "/library",
        "/watchlist",
        "/releases",
        "/notifications",
        "/activity",
        "/issues",
        "/calendar",
        "/wanted",
        "/backups",
        "/lists",
        "/library-tools",
        "/setup",
        "/settings",
        "/settings/account",
        "/settings/backups",
        "/settings/lists",
        "/settings/updates",
        "/settings/profiles",
        "/settings/server",
        "/settings/downloads",
        "/settings/policies",
        "/settings/notification-settings",
        "/settings/notifications-admin",
        "/settings/setup",
        "/settings/libraries",
        "/settings/recycle-bin",
        "/settings/subtitles",
        "/settings/audiobooks",
        "/settings/users",
        "/settings/migration",
        "/settings/arr-migration",
        "/settings/activity",
        "/settings/blocklist",
        "/settings/instance",
        "/settings/metadata-profiles",
        "/settings/metadata-tools",
        "/settings/webhooks",
        "/settings/indexers",
        "/settings/subtitle-tools",
        "/settings/library-maintenance",
        "/settings/automation",
        "/settings/tags",
        "/settings/api-keys",
        "/offline-audiobooks/",
    ];
    let trimmed = path.trim_end_matches('/');
    let trimmed = if trimmed.is_empty() { "/" } else { trimmed };
    if PAGES.contains(&trimmed) {
        return true;
    }
    for prefix in ["/login/", "/discover/", "/library/", "/browse/"] {
        if path.starts_with(prefix) {
            return true;
        }
    }
    // Legacy per-kind browse URLs (for example /movie) resolve to /browse/<kind> in the app.
    const KINDS: &[&str] = &[
        "movie", "tv", "anime", "book", "audiobook", "manga", "manhwa", "comic", "webtoon",
    ];
    if KINDS.contains(&trimmed.trim_start_matches('/')) && !trimmed[1..].contains('/') {
        return true;
    }
    false
}

async fn serve_first_run(state: &AppState) -> Response {
    let mut response = serve_file(&state.assets_dir.join("first-run.html"), None).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn serve_index(state: &AppState, hub: bool) -> Response {
    let document = state.assets_dir.join("hub/index.html");
    let path = if hub && document.is_file() { document } else { state.assets_dir.join("index.html") };
    let mut response = serve_file(&path, None).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub fn json_error(status: StatusCode, message: &str) -> Response {
    let body = json!({ "message": message }).to_string();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body))
        .unwrap()
}

/// Idempotent synthetic catalog used only by the dedicated demo bootstrap.
/// No personal rows, connected accounts, or external media are copied.
pub fn seed_demo_data(db: &Db) -> Result<(), String> {
    db.write(|conn| {
        conn.execute(
            "INSERT OR IGNORE INTO engine_setting(key,value) VALUES('visible-media-types',?)",
            [json!(soh_core::catalog::VIDEO_KINDS).to_string()],
        )?;
        let rows = [
            (9001, "movie", "Demo Movie"),
            (9002, "tv", "Demo Series"),
            // Leave older demo databases' catalog and request IDs intact.
            (9005, "anime", "Demo Anime"),
        ];
        for (id, kind, title) in rows {
            let metadata = json!({
                "kind": kind,
                "title": title,
                "ref": format!("fixture:{kind}:{id}"),
                "provider": "fixture",
                "providerId": id.to_string(),
                "overview": "Synthetic preview data. No personal or live catalog information is used.",
            });
            conn.execute(
                "INSERT OR IGNORE INTO catalog(id,kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?,?)",
                params![id, kind, title, "fixture", id.to_string(), metadata.to_string()],
            )?;
            conn.execute(
                "INSERT OR IGNORE INTO request(id,owner_id,catalog_id,created_at) VALUES(?,1,?,?)",
                params![id, id, "2026-01-01T00:00:00Z"],
            )?;
            conn.execute(
                "INSERT OR IGNORE INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,message,progress,imported,updated,detached,scope_key,language_key) VALUES(?,?,?,'title','title','available','Synthetic sample',1.0,NULL,?,0,'','')",
                params![id, id, id, "2026-01-01T00:00:00Z"],
            )?;
            conn.execute(
                "INSERT OR IGNORE INTO job_subscription(request_id,job_id) VALUES(?,?)",
                params![id, id],
            )?;
            conn.execute(
                "INSERT OR IGNORE INTO inventory_item(source,identity,payload) VALUES('demo',?,?)",
                params![id.to_string(), json!({"refs":[format!("fixture:{kind}:{id}")],"paths":[]}).to_string()],
            )?;
        }
        for (id, name, path, kind) in [
            (9001, "Movies", "/demo/movies", "movie"),
            (9002, "TV Shows", "/demo/tv", "tv"),
            (9005, "Anime", "/demo/anime", "anime"),
        ] {
            conn.execute(
                "INSERT OR IGNORE INTO library_folder(id,name,path,kind) VALUES(?,?,?,?)",
                params![id, name, path, kind],
            )?;
        }
        Ok(())
    })
    .map_err(|error| error.to_string())
}

// Client bases carry API credentials too. Never redirect them as browser pages.
fn is_api_path(path: &str) -> bool {
    path.starts_with("/api") || path.starts_with("/sonarr/api/") || path.starts_with("/radarr/api/")
}

/// Request guard: trusted host, alias redirect, session parse, Origin + CSRF
/// + JSON body enforcement for mutating requests.
async fn guard(State(state): State<Arc<AppState>>, mut request: Request, next: Next) -> Response {
    let access = soh_core::admin::access_policy(&state.config);
    // URL base: mount the whole application under a path prefix (for example
    // `/soh`). Requests under the prefix are rewritten for the router; browser
    // requests outside it redirect to it, and API calls outside it are 404.
    if !access.url_base.is_empty() {
        let original_path = request.uri().path().to_string();
        let prefix = access.url_base.as_str();
        let under = original_path == prefix || original_path.starts_with(&format!("{prefix}/"));
        let query = request.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
        if !under {
            if matches!(*request.method(), Method::GET | Method::HEAD)
                && !is_api_path(&original_path)
                && original_path != "/health"
            {
                let target = format!(
                    "{}{prefix}{}{}",
                    state.config.public_url.trim_end_matches('/'),
                    original_path,
                    query
                );
                return Response::builder()
                    .status(StatusCode::PERMANENT_REDIRECT)
                    .header(header::LOCATION, target)
                    .body(Body::empty())
                    .unwrap();
            }
            return json_error(StatusCode::NOT_FOUND, "Not found.");
        }
        let stripped = if original_path == prefix {
            "/".to_string()
        } else {
            original_path[prefix.len()..].to_string()
        };
        let target = format!("{stripped}{query}");
        if let Ok(uri) = target.parse() {
            *request.uri_mut() = uri;
        }
    }

    // Trusted host check (Flask TRUSTED_HOSTS plus allowed hosts from instance
    // settings).
    let host_header = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| request.uri().authority().map(|a| a.to_string()));
    let host = host_header
        .as_deref()
        .map(hostname_only)
        .unwrap_or_default();
    let mut allowed_hosts = state.config.trusted_hostnames();
    allowed_hosts.extend(access.allowed_hosts.iter().cloned());
    if !allowed_hosts.contains(&host) {
        return json_error(StatusCode::BAD_REQUEST, GENERIC_ERROR);
    }

    // Before dispatch (including compatibility APIs), permit only browsing and
    // session establishment during a trial. No persisted client/queue changes.
    if crate::workers::ui_trial() {
        let path = request.uri().path();
        let session = request.method() == Method::POST
            && (matches!(path, "/api/login" | "/api/logout" | "/api/auth/plex/start" | "/api/auth/plex/complete")
                || path.starts_with("/api/auth/media/"));
        if !session && !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
            return json_error(StatusCode::LOCKED, "UI trial: actions are paused.");
        }
    }

    // Alias hosts are redirected to the canonical public URL.
    if matches!(*request.method(), Method::GET | Method::HEAD)
        && host != state.config.public_origin_parts().1
        && state.config.alias_hostnames().contains(&host)
    {
        let path = request.uri().path();
        if !is_api_path(path) && path != "/health" {
            let query = request
                .uri()
                .query()
                .map(|q| format!("?{q}"))
                .unwrap_or_default();
            let target = format!(
                "{}{}{}{}",
                state.config.public_url.trim_end_matches('/'),
                access.url_base,
                path,
                query
            );
            return Response::builder()
                .status(StatusCode::PERMANENT_REDIRECT)
                .header(header::LOCATION, target)
                .body(Body::empty())
                .unwrap();
        }
    }

    let demo = demo_enabled(&state);
    if demo
        && (request.headers().contains_key("x-api-key")
            || request.headers().contains_key("apikey")
            || request.uri().query().is_some_and(|query| {
                query.contains("apikey=") || query.contains("api_key=")
            }))
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "API keys are disabled in the read-only demo.",
        );
    }
    if demo
        && request.method() != Method::GET
        && request.method() != Method::HEAD
        && request.method() != Method::OPTIONS
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "This is a read-only demo. Changes are disabled.",
        );
    }

    // Parse the Flask-compatible session cookie. Demo mode deliberately ignores
    // any cookie presented by a browser or another installation.
    let mut ctx = SessionCtx::default();
    let raw_cookie = if demo {
        None
    } else {
        request
            .headers()
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|cookies| parse_cookie(cookies, COOKIE_NAME))
    };
    if let Some(raw) = raw_cookie {
        match state.codec.decode(&raw, now_unix()) {
            Some(data) => ctx.data = data,
            None => ctx.invalid_cookie = true,
        }
    }
    if demo {
        ctx.data.insert("user_id".into(), json!(1));
        ctx.data.insert("csrf".into(), json!("demo-no-mutations"));
        ctx.data.insert("demo".into(), json!(true));
    }

    // API key authentication: `X-Api-Key: soh_...` or `?apikey=soh_...`.
    // A presented key replaces session/CSRF auth for this request; an invalid
    // or revoked key is rejected outright rather than falling back to a cookie.
    let presented_key = request
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| {
            request.uri().query().and_then(|query| {
                query.split('&').find_map(|pair| {
                    let (name, value) = pair.split_once('=')?;
                    (name == "apikey" && !value.is_empty()).then(|| value.to_string())
                })
            })
        });
    let request_path = request.uri().path().to_string();
    // SignalR endpoints authenticate with an SOH API key inside the handler
    // (`access_token`, `apikey` or `X-Api-Key`). The negotiate POST is part of
    // the read-only handshake, so these paths are exempt from CSRF/JSON
    // mutation enforcement and the read-only-key mutation refusal.
    let signalr_request = request_path == "/signalr" || request_path.starts_with("/signalr/");
    let mut api_key_scope: Option<String> = None;
    // Newznab-compatible `/indexers/...` feeds authenticate with their own
    // indexer key inside the handler; every other path keeps SOH API-key auth.
    let presented_key = if request_path.starts_with("/indexers/") { None } else { presented_key };
    if let Some(token) = presented_key {
        let db = state.db.clone();
        let verified = tokio::task::spawn_blocking(move || {
            // Verification also writes the key usage timestamp.
            let conn = db.lock_writer().map_err(|_| ())?;
            soh_core::api_keys::verify(&conn, &token).map_err(|_| ())
        })
        .await;
        match verified {
            Ok(Ok(Some(key))) => {
                let mut data = Map::new();
                data.insert("user_id".into(), json!(key.user_id));
                data.insert("api_key_id".into(), json!(key.id));
                ctx = SessionCtx {
                    data,
                    invalid_cookie: false,
                };
                api_key_scope = Some(key.scope.clone());
                request.extensions_mut().insert(key);
            }
            Ok(Ok(None)) => return json_error(StatusCode::UNAUTHORIZED, "Invalid API key."),
            _ => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC_ERROR),
        }
    }
    let key_authenticated = api_key_scope.is_some();
    if key_authenticated
        && is_mutating(request.method())
        && api_key_scope.as_deref() != Some("admin")
        && !signalr_request
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "This API key is read-only.",
        );
    }

    // Optional local-address authentication bypass (off by default). Only
    // direct/trusted-proxy private or loopback clients qualify and the first
    // active administrator is assumed.
    let mut local_bypass = false;
    if access.local_address_auth
        && !key_authenticated
        && ctx.data.get("user_id").is_none()
    {
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        let address = crate::auth_routes::client_address(&state, request.headers(), peer);
        let local = address
            .parse::<IpAddr>()
            .map(|ip| match ip {
                IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
                IpAddr::V6(v6) => {
                    v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
                }
            })
            .unwrap_or(false);
        if local {
            let db = state.db.clone();
            let admin = tokio::task::spawn_blocking(move || -> Option<i64> {
                let conn = db.read().ok()?;
                conn.query_row(
                    "SELECT id FROM gather_user WHERE disabled=0 AND merged_into IS NULL AND is_admin=1 ORDER BY id LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .ok()
            })
            .await
            .ok()
            .flatten();
            if let Some(admin) = admin {
                ctx.data.insert("user_id".into(), json!(admin));
                ctx.data.insert("local_bypass".into(), json!(true));
                local_bypass = true;
            }
        }
    }

    // Trusted reverse-proxy header delegation (disabled by default). Only a
    // request whose immediate peer matches the explicit proxy allowlist may
    // assert the configured identity header; the flag is per-request and is
    // never written into the session cookie.
    if !key_authenticated && ctx.data.get("user_id").is_none() {
        if let Some(policy) = &access.proxy_auth {
            let peer = request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0.ip());
            let trusted = peer.is_some_and(|ip| {
                policy
                    .trusted_proxies
                    .iter()
                    .any(|cidr| crate::auth_routes::ip_in_cidr(ip, cidr))
            });
            if trusted {
                let asserted = request
                    .headers()
                    .get(policy.header.as_str())
                    .and_then(|value| value.to_str().ok())
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && value.len() <= 200)
                    .map(str::to_string);
                if let Some(identity) = asserted {
                    let db = state.db.clone();
                    let auto_create = policy.auto_create;
                    let resolved = tokio::task::spawn_blocking(move || {
                        soh_core::oidc::resolve_proxy_identity(&db, &identity, auto_create)
                    })
                    .await;
                    if let Ok(Ok(Some(user_id))) = resolved {
                        ctx.data.insert("user_id".into(), json!(user_id));
                        ctx.data.insert("proxy_bypass".into(), json!(true));
                    }
                }
            }
        }
    }

    // The versioned API requires an API key (or an existing session); an
    // anonymous call must be 401 rather than a CSRF 403. The OpenAPI document
    // is deliberately public.
    let req_path = request.uri().path().to_string();
    // External inbound webhooks authenticate with a per-webhook secret inside
    // the handler instead of a session cookie, API key or CSRF token.
    let inbound_webhook = req_path.starts_with("/api/webhooks/inbound/");
    if req_path.starts_with("/api/")
        && req_path.split('/').nth(2) == Some("v1")
        && req_path != "/api/v1/openapi.json"
        && !key_authenticated
        && ctx.data.get("user_id").is_none()
    {
        return json_error(StatusCode::UNAUTHORIZED, "API key required.");
    }
    let mut response = if is_mutating(request.method()) && !inbound_webhook && !signalr_request {
        match enforce_mutation(&state, &ctx, &mut request, key_authenticated, local_bypass).await {
            Ok(()) => {
                request.extensions_mut().insert(ctx.clone());
                next.run(request).await
            }
            Err(response) => response,
        }
    } else {
        request.extensions_mut().insert(ctx.clone());
        next.run(request).await
    };

    // Browser clients cache API responses poorly; never let them.
    if is_api_path(&req_path) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if ctx.invalid_cookie && is_api_path(&req_path) {
        let cookie = clear_cookie_header(&state);
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

fn is_mutating(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

async fn enforce_mutation(
    state: &Arc<AppState>,
    ctx: &SessionCtx,
    request: &mut Request,
    via_api_key: bool,
    local_bypass: bool,
) -> std::result::Result<(), Response> {
    // API-key callers have no browser Origin and no CSRF token; the key itself
    // is the credential, and the JSON content-type/body checks below still run.
    if !via_api_key {
    // Origin check (when the browser sent one).
    if let Some(origin) = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
    {
        let origin = origin.trim_end_matches('/');
        let allowed = state
            .config
            .public_origins()
            .iter()
            .any(|o| constant_time_eq(o, origin));
        if !allowed {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "Please refresh Stories on Hand and try again.",
            ));
        }
    }

    // CSRF token check against the signed session.
    let provided = request
        .headers()
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let expected = ctx.str_value("csrf").unwrap_or("");
    if !local_bypass && (expected.is_empty() || !constant_time_eq(expected, provided)) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "Please refresh Stories on Hand and try again.",
        ));
    }
    }

    // JSON content type.
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_json_content_type(content_type) {
        return Err(json_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "A JSON request is required.",
        ));
    }

    // Size-limited body read and JSON object validation.
    let (parts, body) = std::mem::replace(request, Request::new(Body::empty())).into_parts();
    let bytes = match to_bytes(body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            *request = Request::from_parts(parts, Body::empty());
            return Err(json_error(StatusCode::PAYLOAD_TOO_LARGE, GENERIC_ERROR));
        }
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(_)) => {
            *request = Request::from_parts(parts, Body::from(bytes));
            Ok(())
        }
        _ => Err(json_error(
            StatusCode::BAD_REQUEST,
            "A JSON object is required.",
        )),
    }
}

fn is_json_content_type(value: &str) -> bool {
    let mime = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    mime == "application/json" || (mime.starts_with("application/") && mime.ends_with("+json"))
}

fn parse_cookie(header_value: &str, name: &str) -> Option<String> {
    for part in header_value.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == name {
                return Some(
                    percent_decode_str(value.trim())
                        .decode_utf8_lossy()
                        .into_owned(),
                );
            }
        }
    }
    None
}

pub fn clear_cookie_header(state: &AppState) -> HeaderValue {
    build_session_cookie(state, "", -1)
}

fn build_session_cookie(state: &AppState, value: &str, max_age: i64) -> HeaderValue {
    let base = soh_core::admin::access_policy(&state.config).url_base;
    let path = if base.is_empty() { "/" } else { base.as_str() };
    let mut cookie = format!("{COOKIE_NAME}={value}; HttpOnly; SameSite=Lax; Path={path}");
    if state.config.cookie_secure() {
        cookie.push_str("; Secure");
    }
    if max_age >= 0 {
        cookie.push_str(&format!("; Max-Age={max_age}"));
    } else {
        cookie.push_str("; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
    }
    HeaderValue::from_str(&cookie).unwrap()
}

/// Security headers mirroring the Python `after_request` hook.
async fn security_headers(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    if !response.headers().contains_key(header::CACHE_CONTROL) {
        let cache = if path.starts_with("/assets/") {
            // Revalidate scripts and styles after each deployment so stale UI
            // bundles never leave buttons wired to retired handlers.
            "no-cache"
        } else {
            "no-store"
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data: blob: https:; media-src 'self' blob:; frame-src 'self' blob:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self' https:; worker-src 'self' blob:; manifest-src 'self'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=(), usb=()"),
    );
    if state.config.public_origin_parts().0 == "https" {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=15552000; includeSubDomains"),
        );
    }
    response
}
