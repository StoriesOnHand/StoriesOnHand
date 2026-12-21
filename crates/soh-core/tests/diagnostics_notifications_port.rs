use std::sync::Mutex;

use rusqlite::Connection;
use serde_json::json;
use soh_core::diagnostics::{Diagnostics, ListingFilter, Record};
use soh_core::notification_settings::{
    DeliveryRequest, NotificationSettings, Principal, Transport,
};
use soh_core::webpush::{BrowserPush, PushSubscription};

#[test]
fn diagnostic_records_deduplicate_and_list_python_shape() {
    let conn = Connection::open_in_memory().unwrap();
    let diagnostics = Diagnostics::default();
    let first = diagnostics
        .record(
            &conn,
            Record::new("notification.failed")
                .component("notifications")
                .action("notification")
                .job_id(9)
                .error_type("TimeoutError"),
        )
        .unwrap()
        .unwrap();
    let second = diagnostics
        .record(
            &conn,
            Record::new("notification.failed")
                .component("notifications")
                .action("notification")
                .job_id(9)
                .error_type("TimeoutError"),
        )
        .unwrap()
        .unwrap();
    assert_eq!(first, second);
    let report = diagnostics
        .listing(&conn, ListingFilter::default())
        .unwrap();
    assert_eq!(report["total"], 1);
    assert_eq!(report["items"][0]["reference"], first);
    assert_eq!(report["items"][0]["occurrences"], 2);
    assert_eq!(report["items"][0]["details"]["jobId"], 9);
    assert_eq!(report["redacted"], true);
    diagnostics.review(&conn, first.as_str()).unwrap();
    assert_eq!(
        diagnostics
            .listing(
                &conn,
                ListingFilter {
                    status: "reviewed".into(),
                    ..Default::default()
                }
            )
            .unwrap()["total"],
        1
    );
}

#[test]
fn encrypted_settings_route_only_permitted_events() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = NotificationSettings::load(dir.path(), "secret").unwrap();
    let principal = Principal {
        id: 7,
        is_admin: false,
    };
    let id = settings
        .save_channel(
            &principal,
            &json!({
                "kind":"pushbullet", "name":"Phone", "enabled":true,
                "events":["ready"], "fields":{"token":"private-token"}
            }),
            false,
        )
        .unwrap();
    let described = settings.describe(&principal, false).unwrap();
    assert_eq!(described["channels"][0]["fields"][0]["value"], "");
    assert_eq!(described["channels"][0]["fields"][0]["configured"], true);

    #[derive(Default)]
    struct Fixture(Mutex<Vec<DeliveryRequest>>);
    impl Transport for Fixture {
        fn send(&self, request: &DeliveryRequest) -> Result<u16, String> {
            self.0.lock().unwrap().push(request.clone());
            Ok(202)
        }
    }
    let fixture = Fixture::default();
    settings
        .deliver(
            &id,
            &json!({"id":3,"category":"ready","title":"Dune","message":"Ready"}),
            "https://app.example",
            &fixture,
        )
        .unwrap();
    assert_eq!(
        fixture.0.lock().unwrap()[0].url,
        "https://api.pushbullet.com/v2/pushes"
    );
    assert!(
        settings
            .deliver(
                &id,
                &json!({"id":4,"category":"problem","title":"Dune","message":"No"}),
                "https://app.example",
                &fixture
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn webpush_validates_stores_and_builds_generic_payload() {
    let dir = tempfile::tempdir().unwrap();
    let mut push = BrowserPush::load(dir.path(), "secret").unwrap();
    let public = push.public_key().unwrap();
    assert!(!public.contains('='));
    let subscription = PushSubscription {
        endpoint: "https://fcm.googleapis.com/fcm/send/test-capability".into(),
        keys: soh_core::webpush::PushKeys {
            p256dh: public.clone(),
            auth: "MDEyMzQ1Njc4OWFiY2RlZg".into(),
        },
    };
    let id = push.save(7, "Firefox", subscription).unwrap();
    assert_eq!(push.describe(7).unwrap()["subscriptions"][0]["id"], id);
    assert_eq!(
        push.payload(),
        json!({"title":"Stories on Hand","body":"You have a new private update.","url":"/notifications"})
    );
    assert!(dir.path().join("browser-push.enc").exists());
}
