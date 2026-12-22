use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use pyxis::api::{router, AppState};
use pyxis::db::store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn token(app: &axum::Router) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/rpc")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "_tag": "auth.device.claim", "payload": { "name": "phone" } })
                        .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("response");
    let body = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let grant: Value = serde_json::from_slice(&body).expect("JSON");
    grant["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("token")
        .into()
}

async fn get(app: &axum::Router, uri: &str, bearer: Option<&str>) -> axum::response::Response {
    let mut request = Request::builder().uri(uri);
    if let Some(bearer) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    app.clone()
        .oneshot(request.body(Body::empty()).expect("request"))
        .await
        .expect("response")
}

#[tokio::test]
async fn artwork_redirects_to_the_asked_size_for_a_signed_in_caller() {
    let dir = tempfile::tempdir().expect("temp dir");
    let app = router(AppState::open(Store::open(dir.path()).expect("store")).expect("state"));
    let bearer = token(&app).await;
    let src = "https%3A%2F%2Flh3.googleusercontent.com%2Fcover%3Ds0";

    let sized = get(&app, &format!("/artwork?src={src}&size=256"), Some(&bearer)).await;
    assert_eq!(sized.status(), StatusCode::FOUND);
    assert_eq!(
        sized.headers()[header::LOCATION],
        "https://lh3.googleusercontent.com/cover=s256"
    );

    let anonymous = get(&app, &format!("/artwork?src={src}&size=256"), None).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let plain = get(
        &app,
        "/artwork?src=http%3A%2F%2Fexample.com%2Fa.jpg",
        Some(&bearer),
    )
    .await;
    assert_eq!(plain.status(), StatusCode::BAD_REQUEST);
}
