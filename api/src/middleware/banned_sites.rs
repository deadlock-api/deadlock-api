use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use reqwest::StatusCode;

use crate::error::APIError;

/// Sites whose pages may not call the API, matched against the `Origin` and `Referer` hosts
/// (the domain itself and its subdomains).
///
/// `deadlockitembuilder.com`: banned 2026-12-14. ~135k requests per 30 min with this referer, from
/// ~1.8k rotating cloud IPs that real users share too, saturated `ClickHouse` and pushed API-wide
/// 5xx to ~9%. A Cloudflare rule on the referer blocks it at the edge; this is the fallback.
const BANNED_SITES: &[&str] = &["deadlockitembuilder.com"];

/// The host of an `Origin` (`scheme://host[:port]`) or `Referer` (absolute URL) header value,
/// lowercased, without userinfo or port.
fn header_host(value: &str) -> Option<String> {
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = host_port.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn is_banned_host(host: &str) -> bool {
    BANNED_SITES.iter().any(|site| {
        host == *site
            || host
                .strip_suffix(site)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn banned_site(headers: &HeaderMap) -> Option<String> {
    [header::ORIGIN, header::REFERER]
        .iter()
        .filter_map(|name| headers.get(name)?.to_str().ok())
        .filter_map(header_host)
        .find(|host| is_banned_host(host))
}

/// Rejects requests sent from a banned site's pages with 403, before any handler runs.
pub(crate) async fn reject_banned_sites(req: Request, next: Next) -> Response {
    if let Some(host) = banned_site(req.headers()) {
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

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::routing::get;
    use rstest::rstest;
    use tower::ServiceExt as _;

    use super::*;

    #[rstest]
    #[case("https://deadlockitembuilder.com", true)]
    #[case("https://deadlockitembuilder.com/", true)]
    #[case("https://www.deadlockitembuilder.com/builds?hero=1", true)]
    #[case("https://DeadlockItemBuilder.com:443/x", true)]
    #[case("http://user@deadlockitembuilder.com/", true)]
    #[case("https://deadlock-api.com/", false)]
    #[case("https://notdeadlockitembuilder.com/", false)]
    #[case("https://deadlockitembuilder.com.evil.com/", false)]
    #[case("https://evil.com/deadlockitembuilder.com", false)]
    #[case("https://evil.com/?r=https://deadlockitembuilder.com", false)]
    #[case("null", false)]
    #[case("", false)]
    fn test_banned_hosts(#[case] value: &str, #[case] banned: bool) {
        assert_eq!(
            header_host(value).is_some_and(|h| is_banned_host(&h)),
            banned
        );
    }

    fn app() -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(reject_banned_sites))
    }

    async fn status(headers: &[(header::HeaderName, &str)]) -> StatusCode {
        let mut req = axum::http::Request::builder().uri("/");
        for (name, value) in headers {
            req = req.header(name, *value);
        }
        app()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn test_middleware() {
        assert_eq!(status(&[]).await, StatusCode::OK);
        assert_eq!(
            status(&[(header::ORIGIN, "https://deadlock-api.com")]).await,
            StatusCode::OK
        );
        assert_eq!(
            status(&[(header::ORIGIN, "https://deadlockitembuilder.com")]).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            status(&[(
                header::REFERER,
                "https://www.deadlockitembuilder.com/heroes/31"
            )])
            .await,
            StatusCode::FORBIDDEN
        );
    }
}
