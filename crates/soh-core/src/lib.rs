//! Core services for the Stories on Hand Rust backend.
//!
//! Compatibility anchors that must never drift from the Python
//! implementation:
//! * `gather.sqlite3` schema and file headers (`db`)
//! * Fernet store key derivation and token format (`crypto`)
//! * Flask signed `gather_session` cookie (`session`)
//! * Werkzeug password hashes (`password`)

pub mod admin;
pub mod auth;
pub mod backup;
pub mod config;
pub mod crypto;
pub mod db;
pub mod error;
pub mod local_accounts;
pub mod notifications;
pub mod seasons;
pub mod content_policy;
pub mod imported_video_policy;
pub mod request_policy;
pub mod episode_identity;
pub mod season_packs;
pub mod video_editions;
pub mod free_sources;
pub mod movie_availability;
pub mod catalog_tags;
pub mod community;
pub mod profiles;
pub mod naming;
pub mod series_identity;
pub mod episode_numbering;
pub mod request_options;
pub mod chapter_scope;
pub mod history;
pub mod activity;
pub mod client_observation;
pub mod reading_access;
pub mod bibliographies;
pub mod profile_sizes;
pub mod audiobook_order;
pub mod accounts;
pub mod reading_history;
pub mod taste;
pub mod trash_import;
pub mod seerr_migration;
pub mod book_annotations;
pub mod library;
pub mod catalog;
pub mod discover;
pub mod library_setup;
pub mod migration;
pub mod arr_migration;
pub mod engine;
pub mod collections;
pub mod operations;
pub mod inventory;
pub mod recycle_bin;
pub mod bulk_library;
pub mod video_library_actions;
pub mod subtitles;
pub mod bulk_files;
pub mod free_catalog;
pub mod reading_shelves;
pub mod reading_bundle;
pub mod release_feed;
pub mod book_reader;
pub mod native_reading;
pub mod reader_accounts;
pub mod password;
pub mod connections;
pub mod paths;
pub mod arr_identity;
pub mod quality_policy;
pub mod video_revisions;
pub mod languages;
pub mod indexer_flags;
pub mod release_timing;
pub mod release_management;
pub mod reading_identity;
pub mod acquisition;
pub mod acquisition_jobs;
pub mod custom_formats;
pub mod services;
pub mod session;
pub mod web_settings;
pub mod settings_ext;
pub mod diagnostics;
pub mod webpush;
pub mod notification_settings;
pub mod audiobookshelf;
pub mod web_media;
pub mod reading_web;
pub mod video_web_routes;
pub mod onboarding_ext;
pub mod reader_formats;
pub mod audio_subtitle_web;
pub mod provider_integrations;
pub mod import_lists;
pub mod manual_import;
pub mod library_ops_web;
pub mod text_reader_web;
pub mod web_core_misc;
pub mod schema;

pub use config::Config;
pub use db::Db;
pub use error::{Error, Result};