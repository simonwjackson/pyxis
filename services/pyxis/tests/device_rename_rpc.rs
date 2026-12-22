use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use pyxis::api::{router, AppState};
use pyxis::db::schema;
use pyxis::db::store::{AccountId, Store};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn rpc(app: &axum::Router, request: Value, bearer: Option<&str>) -> Value {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-pyxis-contract", pyxis::rpc::contract::CONTRACT_ID);
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let response = app
        .clone()
        .oneshot(
            builder
                .body(Body::from(request.to_string()))
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&body).expect("JSON")
}

fn rename(name: &str) -> Value {
    json!({ "_tag": "auth.device.rename", "payload": { "name": name } })
}

#[tokio::test]
async fn a_device_renames_itself_and_the_name_is_stored() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let rows = store.clone();
    let app = router(AppState::open(store).expect("state"));
    let grant = rpc(
        &app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "Pyxis player (asama)" } }),
        None,
    )
    .await;
    let token = grant["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("token");
    let device = grant["outcome"]["value"]["device"]["id"]
        .as_str()
        .expect("id");

    let renamed = rpc(&app, rename("  Kitchen phone "), Some(token)).await;
    assert_eq!(renamed["_tag"], "auth.device.rename");
    assert_eq!(renamed["outcome"]["status"], "ready", "{renamed}");
    assert_eq!(renamed["outcome"]["value"]["id"], device);
    assert_eq!(renamed["outcome"]["value"]["name"], "Kitchen phone");
    let row: Value = rows
        .get(schema::DEVICES, &AccountId::new("default"), device)
        .expect("read")
        .expect("device row");
    assert_eq!(row["name"], "Kitchen phone");

    let long = "x".repeat(81);
    for bad in ["   ", long.as_str()] {
        let refused = rpc(&app, rename(bad), Some(token)).await;
        assert_eq!(refused["outcome"]["status"], "invalid", "{refused}");
        assert_eq!(refused["outcome"]["value"]["code"], "device.invalidName");
    }
    let row: Value = rows
        .get(schema::DEVICES, &AccountId::new("default"), device)
        .expect("read")
        .expect("device row");
    assert_eq!(
        row["name"], "Kitchen phone",
        "a refused name changes nothing"
    );
}

#[tokio::test]
async fn an_api_token_is_not_a_device_and_cannot_rename() {
    let dir = tempfile::tempdir().expect("temp dir");
    let app = router(AppState::open(Store::open(dir.path()).expect("store")).expect("state"));
    let grant = rpc(
        &app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "phone" } }),
        None,
    )
    .await;
    let device = grant["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("token");
    let created = rpc(
        &app,
        json!({ "_tag": "auth.token.create",
                "payload": { "name": "script", "scopes": ["account:admin"] } }),
        Some(device),
    )
    .await;
    let api = created["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("api token");
    let refused = rpc(&app, rename("script"), Some(api)).await;
    assert_eq!(refused["outcome"]["status"], "notDevice", "{refused}");
}
