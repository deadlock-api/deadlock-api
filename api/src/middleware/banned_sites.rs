use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use reqwest::StatusCode;

use crate::error::APIError;

/// Sites whose pages may not call the API, matched against the `Origin` and `Referer` hosts
/// (the domain itself and its subdomains).
const BANNED_SITES: &[&str] = &[];

/// The host of an `Origin` (`scheme://host[:port]`) or `Referer` (absolute URL) header value,
/// lowercased, without userinfo or port.
fn header_host(value: &str) -> Option<String> {
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = host_port.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn is_banned_host(host: &str, sites: &[&str]) -> bool {
    sites.iter().any(|site| {
        host == *site
            || host
                .strip_suffix(site)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn banned_site(headers: &HeaderMap, sites: &[&str]) -> Option<String> {
    if sites.is_empty() {
        return None;
    }
    [header::ORIGIN, header::REFERER]
        .iter()
        .filter_map(|name| headers.get(name)?.to_str().ok())
        .filter_map(header_host)
        .find(|host| is_banned_host(host, sites))
}

async fn reject_sites(sites: &'static [&'static str], req: Request, next: Next) -> Response {
    if let Some(host) = banned_site(req.headers(), sites) {
        let mut response = APIError::status_msg(
            StatusCode::FORBIDDEN,
            format!(
                "Requests from {host} are banned because of excessive load on the API. \
                 Contact us on Discord (https://discord.gg/XMF9Xrgfqu) to discuss access."
            ),
        )
        .into_response();
        // The CORS layers sit inside this one; without the header the browser hides the message.
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        return response;
    }
    next.run(req).await
}

/// Rejects requests sent from a banned site's pages with 403, before any handler runs.
pub(crate) async fn reject_banned_sites(req: Request, next: Next) -> Response {
    reject_sites(BANNED_SITES, req, next).await
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::routing::get;
    use rstest::rstest;
    use tower::ServiceExt as _;

    use super::*;

    const TEST_BANNED_SITES: &[&str] = &["banned.example"];

    #[rstest]
    #[case("https://banned.example", true)]
    #[case("https://banned.example/", true)]
    #[case("https://www.banned.example/builds?hero=1", true)]
    #[case("https://Banned.Example:443/x", true)]
    #[case("http://user@banned.example/", true)]
    #[case("https://deadlock-api.com/", false)]
    #[case("https://notbanned.example/", false)]
    #[case("https://banned.example.evil.com/", false)]
    #[case("https://evil.com/banned.example", false)]
    #[case("https://evil.com/?r=https://banned.example", false)]
    #[case("null", false)]
    #[case("", false)]
    fn test_banned_hosts(#[case] value: &str, #[case] banned: bool) {
        assert_eq!(
            header_host(value).is_some_and(|h| is_banned_host(&h, TEST_BANNED_SITES)),
            banned
        );
    }

    fn app(sites: &'static [&'static str]) -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(move |req, next| {
                reject_sites(sites, req, next)
            }))
    }

    async fn status(
        sites: &'static [&'static str],
        headers: &[(header::HeaderName, &str)],
    ) -> StatusCode {
        let mut req = axum::http::Request::builder().uri("/");
        for (name, value) in headers {
            req = req.header(name, *value);
        }
        app(sites)
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn test_middleware() {
        assert_eq!(status(TEST_BANNED_SITES, &[]).await, StatusCode::OK);
        assert_eq!(
            status(
                TEST_BANNED_SITES,
                &[(header::ORIGIN, "https://deadlock-api.com")]
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(
            status(
                TEST_BANNED_SITES,
                &[(header::ORIGIN, "https://banned.example")]
            )
            .await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(
                TEST_BANNED_SITES,
                &[(header::REFERER, "https://www.banned.example/heroes/31")]
            )
            .await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn test_deadlockitembuilder_not_banned() {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(reject_banned_sites));
        for (name, value) in [
            (header::ORIGIN, "https://deadlockitembuilder.com"),
            (
                header::REFERER,
                "https://www.deadlockitembuilder.com/heroes/31",
            ),
        ] {
            let req = axum::http::Request::builder()
                .uri("/")
                .header(name, value)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::OK
            );
        }
    }
}
