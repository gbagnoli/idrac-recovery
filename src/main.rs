mod access;
mod lifecycle;
mod provider;
mod runtime;

use std::{env, error::Error, sync::Arc};

use askama::Template;
use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;

use access::Access;
use lifecycle::{ConsoleAction, Lifecycle, Status};

struct App {
    origin: String,
    access: Access,
    console_url: String,
    lifecycle: Option<Arc<Lifecycle>>,
}

#[derive(Template)]
#[template(path = "index.html")]
struct Page<'a> {
    status: Status,
    csrf: &'a str,
    console_url: &'a str,
    bmc_host: std::net::Ipv4Addr,
}

impl Page<'_> {
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn revision(&self) -> &'static str {
        option_env!("IDRAC_SOURCE_REVISION").unwrap_or("unknown")
    }
}

fn routes(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/start", post(start))
        .route("/manual", post(manual))
        .route("/stop", post(stop))
        .route("/reconcile", post(reconcile))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(app)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let origin = https_origin("RECOVERY_ORIGIN")?;
    let issuer = https_origin("ACCESS_ISSUER")?;
    let console_url = https_origin("CONSOLE_ORIGIN")?;
    let app = Arc::new(App {
        origin,
        console_url,
        access: Access::new(
            issuer,
            env::var("ACCESS_AUDIENCE")?,
            env::var("ACCESS_EMAIL")?,
        )?,
        lifecycle: Some(Lifecycle::from_env().await.map_err(std::io::Error::other)?),
    });
    let listen = env::var("RECOVERY_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());
    axum::serve(tokio::net::TcpListener::bind(listen).await?, routes(app)).await?;
    Ok(())
}

fn https_origin(name: &str) -> Result<String, Box<dyn Error>> {
    let value = env::var(name)?;
    let url = reqwest::Url::parse(&value)?;
    if url.scheme() != "https" || url.origin().ascii_serialization() != value {
        return Err(format!("{name} must be an HTTPS origin").into());
    }
    Ok(value)
}

async fn index(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some(csrf) = app.access.authorize(&headers).await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(lifecycle) = &app.lifecycle else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let status = lifecycle.status();
    // no-referrer makes browser form POSTs send Origin: null. Keep the
    // real origin for same-site submissions and omit cross-origin referrers.
    match (Page { status, csrf: &csrf, console_url: &app.console_url, bmc_host: lifecycle.bmc_host() }).render() {
        Ok(html) => ([("cache-control", "no-store"), ("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; form-action 'self'"), ("referrer-policy", "same-origin")], Html(html)).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct Confirmation {
    csrf: String,
}

async fn start(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(form): Form<Confirmation>,
) -> Response {
    mutate(&app, &headers, form, Action::Console(ConsoleAction::Start)).await
}

async fn stop(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(form): Form<Confirmation>,
) -> Response {
    mutate(&app, &headers, form, Action::Console(ConsoleAction::Stop)).await
}

async fn reconcile(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(form): Form<Confirmation>,
) -> Response {
    mutate(&app, &headers, form, Action::Reconcile).await
}

#[derive(Deserialize)]
struct ManualForm {
    csrf: String,
    username: String,
    password: String,
}

async fn manual(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Form(form): Form<ManualForm>,
) -> Response {
    mutate(
        &app,
        &headers,
        Confirmation { csrf: form.csrf },
        Action::Console(ConsoleAction::Manual {
            username: form.username,
            password: form.password,
        }),
    )
    .await
}

enum Action {
    Console(ConsoleAction),
    Reconcile,
}

async fn mutate(app: &App, headers: &HeaderMap, form: Confirmation, action: Action) -> Response {
    if headers.get("origin").and_then(|value| value.to_str().ok()) != Some(&app.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(csrf) = app.access.authorize(headers).await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if csrf != form.csrf {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(lifecycle) = &app.lifecycle else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Action::Console(action) = action else {
        return match lifecycle.reconcile_closed().await {
            Ok(()) => Redirect::to("/").into_response(),
            Err(error) => (StatusCode::CONFLICT, error.to_string()).into_response(),
        };
    };
    if let ConsoleAction::Manual { username, password } = &action
        && [username, password]
            .iter()
            .any(|value| value.is_empty() || value.contains('\0'))
    {
        return (
            StatusCode::BAD_REQUEST,
            "Enter the temporary iDRAC username and password.",
        )
            .into_response();
    }
    if lifecycle.submit(action) {
        Redirect::to("/").into_response()
    } else {
        (
            StatusCode::CONFLICT,
            "Console state changed. Refresh and retry.",
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn anonymous_requests_cannot_reach_the_controller() {
        let app = routes(Arc::new(App {
            origin: "https://recovery.example.net".into(),
            console_url: "https://console.example.net".into(),
            access: Access::new(
                "https://team.example.net".into(),
                "aud".into(),
                "operator@example.net".into(),
            )
            .unwrap(),
            lifecycle: None,
        }));
        for (method, path) in [
            ("GET", "/"),
            ("POST", "/start"),
            ("POST", "/stop"),
            ("POST", "/manual"),
            ("POST", "/reconcile"),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("origin", "https://recovery.example.net")
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from("csrf=forged&username=fixture&password=fixture"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
    }

    #[test]
    fn ready_page_escapes_controller_text_and_exposes_stop() {
        let status = Status {
            phase: lifecycle::Phase::Ready,
            expires_at: Some("<script>".into()),
        };
        let html = Page {
            status,
            csrf: "token",
            console_url: "https://console.example.net",
            bmc_host: "192.0.2.10".parse().unwrap(),
        }
        .render()
        .unwrap();
        assert!(!html.contains("<script>"));
        assert!(html.contains(env!("CARGO_PKG_VERSION")));
        assert!(html.contains(option_env!("IDRAC_SOURCE_REVISION").unwrap_or("unknown")));
        assert!(html.contains("Open console"));
        assert!(html.contains("Stop console"));
        assert!(!html.contains("Start console"));
    }
}
