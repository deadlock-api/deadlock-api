use std::sync::Arc;

/// What the watcher groups a request by. Built from the live request in the API and from logged
/// fields in the simulator, so both use [`site_of`] and [`fnv1a`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keys {
    /// Host of the page the call came from (`Referer`, else `Origin`), see [`site_of`].
    pub site: Option<Arc<str>>,
    /// Fingerprint of the request headers that a client sends the same way on every call (which
    /// headers it sends, `Accept`, `Accept-Encoding`, `Accept-Language`, ...), without the user
    /// agent: pools rotate user agents but rarely their HTTP stack.
    pub headers: u64,
    /// The user agent, for the user agent statistics and the ban description.
    pub user_agent: Arc<str>,
    /// The call: method, route template and the sorted names of its query parameters.
    pub shape: u64,
    /// The route template alone.
    pub route: Arc<str>,
    /// The zone of the Cloudflare Worker that sent it: all workers share one address.
    pub worker: Option<Arc<str>>,
}

/// The host of a `Referer` (absolute URL) or, without one, an `Origin` (`scheme://host[:port]`):
/// lowercased, without userinfo, port and a leading `www.`. `None` for neither, `null` and
/// anything without a host.
#[must_use]
pub fn site_of(referer: Option<&str>, origin: Option<&str>) -> Option<Arc<str>> {
    [referer, origin].into_iter().flatten().find_map(host_of)
}

fn host_of(url: &str) -> Option<Arc<str>> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = match host_port.strip_prefix('[') {
        // An IPv6 literal: `[::1]:8080`.
        Some(v6) => v6.split(']').next()?,
        None => host_port.split(':').next()?,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    (!host.is_empty()).then(|| host.into())
}

/// 64-bit FNV-1a over `parts`, each followed by a separator byte, so `["ab", "c"]` and
/// `["a", "bc"]` differ. Stable across builds and processes, unlike `DefaultHasher`.
#[must_use]
pub fn fnv1a(parts: &[&[u8]]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    for part in parts {
        for &byte in part.iter().chain(&[0xff]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        let site = |referer, origin| site_of(referer, origin).map(|s| s.to_string());
        assert_eq!(
            site(Some("https://www.DeadlockItemBuilder.com/heroes?x=1"), None).as_deref(),
            Some("deadlockitembuilder.com")
        );
        assert_eq!(
            site(None, Some("https://0r8nge.github.io")).as_deref(),
            Some("0r8nge.github.io")
        );
        assert_eq!(
            site(Some("http://user@localhost:3000/"), None).as_deref(),
            Some("localhost")
        );
        assert_eq!(
            site(Some("http://[::1]:8080/a"), None).as_deref(),
            Some("::1")
        );
        // The referer wins; a referer without a host falls back to the origin.
        assert_eq!(
            site(Some("https://a.com/"), Some("https://b.com")).as_deref(),
            Some("a.com")
        );
        assert_eq!(
            site(Some("null"), Some("https://b.com")).as_deref(),
            Some("b.com")
        );
        assert_eq!(site(Some(""), Some("null")), None);
        assert_eq!(site(None, None), None);
    }

    #[test]
    fn hashes_keep_part_boundaries() {
        assert_ne!(fnv1a(&[b"ab", b"c"]), fnv1a(&[b"a", b"bc"]));
        assert_eq!(fnv1a(&[b"ab", b"c"]), fnv1a(&[b"ab", b"c"]));
    }
}
