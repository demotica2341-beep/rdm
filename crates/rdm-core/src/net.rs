//! HTTP client, network policy (SSRF protection), and redirect handling.
//!
//! The policy is checked against *resolved IP addresses*, not host names.
//! Our resolver hands reqwest only the addresses that passed the check, so the
//! connection goes to exactly the address that was validated (no DNS
//! rebinding window). IP-literal hosts never reach a resolver, so they are
//! checked separately, on every redirect hop.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Response, StatusCode};
use url::{Host, Url};

use crate::error::{Error, Result};

/// Which destination addresses the engine may connect to.
#[derive(Clone, Default)]
pub enum NetworkPolicy {
    /// Only globally routable addresses. Default; required for the server.
    #[default]
    PublicOnly,
    /// Anything, including loopback and LAN. Opt-in for a local CLI.
    AllowPrivate,
    /// A caller-supplied rule.
    Custom(Arc<dyn Fn(IpAddr) -> bool + Send + Sync>),
}

impl fmt::Debug for NetworkPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetworkPolicy::PublicOnly => f.write_str("PublicOnly"),
            NetworkPolicy::AllowPrivate => f.write_str("AllowPrivate"),
            NetworkPolicy::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

impl NetworkPolicy {
    pub fn allows(&self, ip: IpAddr) -> bool {
        match self {
            NetworkPolicy::PublicOnly => is_public(ip),
            NetworkPolicy::AllowPrivate => true,
            NetworkPolicy::Custom(f) => f(ip),
        }
    }
}

/// True if `ip` is a globally routable unicast address.
///
/// Rejects loopback, private, link-local (including cloud metadata at
/// 169.254.169.254), CGNAT, multicast, broadcast, documentation and reserved
/// ranges, and IPv6 forms that embed such an IPv4 address (IPv4-mapped,
/// IPv4-compatible, NAT64, 6to4).
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                   // 0.0.0.0/8 "this network"
        || a == 10                             // 10/8 private
        || a == 127                            // loopback
        || (a == 100 && (64..128).contains(&b))  // 100.64/10 CGNAT
        || (a == 169 && b == 254)              // link-local, cloud metadata
        || (a == 172 && (16..32).contains(&b)) // 172.16/12 private
        || (a == 192 && b == 0 && c == 0)      // 192.0.0/24 IETF protocol
        || (a == 192 && b == 0 && c == 2)      // TEST-NET-1
        || (a == 192 && b == 88 && c == 99)    // 6to4 relay anycast
        || (a == 192 && b == 168)              // 192.168/16 private
        || (a == 198 && (b == 18 || b == 19))  // benchmarking
        || (a == 198 && b == 51 && c == 100)   // TEST-NET-2
        || (a == 203 && b == 0 && c == 113)    // TEST-NET-3
        || a >= 224) // multicast, reserved, broadcast
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    // IPv4-mapped ::ffff:a.b.c.d
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    // Deprecated IPv4-compatible ::a.b.c.d
    if seg[..6].iter().all(|&s| s == 0) {
        return is_public_v4(Ipv4Addr::from((u32::from(seg[6]) << 16) | u32::from(seg[7])));
    }
    // NAT64 64:ff9b::/96 and 64:ff9b:1::/48 embed an IPv4 address.
    if seg[0] == 0x64 && seg[1] == 0xff9b {
        return is_public_v4(Ipv4Addr::from((u32::from(seg[6]) << 16) | u32::from(seg[7])));
    }
    // 6to4 2002::/16 embeds an IPv4 address in bits 16..48.
    if seg[0] == 0x2002 {
        return is_public_v4(Ipv4Addr::from((u32::from(seg[1]) << 16) | u32::from(seg[2])));
    }
    let first = seg[0];
    !((first & 0xfe00) == 0xfc00     // fc00::/7 unique local
        || (first & 0xffc0) == 0xfe80 // fe80::/10 link-local
        || (first & 0xffc0) == 0xfec0 // fec0::/10 site-local (deprecated)
        || first == 0x2001 && seg[1] == 0x0db8 // documentation
        || first == 0x0100 && seg[1..4] == [0, 0, 0]) // discard-only 100::/64
}

/// Looks up the addresses for a host name. Replaceable for tests.
pub trait HostResolver: Send + Sync {
    fn lookup(&self, host: &str) -> BoxFuture<'static, std::io::Result<Vec<IpAddr>>>;
}

/// The operating system resolver.
#[derive(Debug, Default)]
pub struct SystemResolver;

impl HostResolver for SystemResolver {
    fn lookup(&self, host: &str) -> BoxFuture<'static, std::io::Result<Vec<IpAddr>>> {
        let host = host.to_owned();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            Ok(addrs.map(|a| a.ip()).collect())
        })
    }
}

/// Raised by the resolver when every address for a host is blocked.
#[derive(Debug)]
pub struct BlockedError(pub String);

impl fmt::Display for BlockedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BlockedError {}

/// Resolver given to reqwest: resolves, then drops every address the policy
/// rejects. reqwest connects only to what we return.
struct PolicyResolver {
    inner: Arc<dyn HostResolver>,
    policy: NetworkPolicy,
}

impl reqwest::dns::Resolve for PolicyResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let fut = self.inner.lookup(&host);
        let policy = self.policy.clone();
        Box::pin(async move {
            let ips = fut.await?;
            let allowed = filter_allowed(&policy, &ips);
            if allowed.is_empty() {
                let msg = if ips.is_empty() {
                    format!("`{host}` did not resolve to any address")
                } else {
                    format!("`{host}` resolves only to non-public addresses")
                };
                return Err(Box::new(BlockedError(msg)) as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: reqwest::dns::Addrs = Box::new(allowed.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// The addresses from `ips` that `policy` allows, in order.
pub fn filter_allowed(policy: &NetworkPolicy, ips: &[IpAddr]) -> Vec<IpAddr> {
    ips.iter().copied().filter(|ip| policy.allows(*ip)).collect()
}

/// Validates scheme and IP-literal host of a URL against the policy.
pub fn check_url(url: &Url, policy: &NetworkPolicy) -> Result<()> {
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(Error::UnsupportedScheme(other.to_owned())),
    }
    let ip = match url.host() {
        None => return Err(Error::InvalidUrl("URL has no host".into())),
        Some(Host::Ipv4(v4)) => IpAddr::V4(v4),
        Some(Host::Ipv6(v6)) => IpAddr::V6(v6),
        Some(Host::Domain(_)) => return Ok(()), // checked after resolution
    };
    if policy.allows(ip) {
        Ok(())
    } else {
        Err(Error::Blocked(format!("address {ip} is not allowed")))
    }
}

/// A URL safe to put in logs: no userinfo, no query, no fragment.
pub fn redact(url: &Url) -> String {
    let mut u = url.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    if u.query().is_some() {
        u.set_query(Some("…"));
    }
    u.set_fragment(None);
    u.to_string()
}

/// Settings for [`HttpClient`].
#[derive(Clone, Debug)]
pub struct NetConfig {
    pub policy: NetworkPolicy,
    pub max_redirects: usize,
    pub connect_timeout: Duration,
    pub user_agent: String,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            policy: NetworkPolicy::PublicOnly,
            max_redirects: 10,
            connect_timeout: Duration::from_secs(15),
            user_agent: concat!("rdm/", env!("CARGO_PKG_VERSION")).to_owned(),
        }
    }
}

/// Headers the engine sets itself. A caller may not supply these.
const RESERVED: &[header::HeaderName] = &[
    header::RANGE,
    header::IF_RANGE,
    header::ACCEPT_ENCODING,
    header::HOST,
    header::CONTENT_LENGTH,
    header::TRANSFER_ENCODING,
    header::CONNECTION,
    header::TE,
    header::UPGRADE,
    header::PROXY_AUTHORIZATION,
];

/// Headers that carry credentials. They go only to the origin of the URL the
/// caller asked for, never to another host a redirect points at.
const CREDENTIALS: &[header::HeaderName] = &[header::COOKIE, header::AUTHORIZATION];

/// Caller-supplied headers for one job (cookies, referer, user agent from a
/// browser hand-off). No `Debug`: the values may be session cookies.
#[derive(Clone, Default)]
pub(crate) struct ExtraHeaders {
    plain: HeaderMap,
    credentials: HeaderMap,
    origin: Option<url::Origin>,
}

impl ExtraHeaders {
    /// Validates `headers` and binds credentials to `origin_of`'s origin.
    pub(crate) fn new(headers: &HeaderMap, origin_of: &Url) -> Result<Self> {
        let mut out = Self {
            origin: Some(origin_of.origin()),
            ..Self::default()
        };
        for (k, v) in headers {
            if RESERVED.contains(k) || k.as_str().starts_with("proxy-") {
                return Err(Error::InvalidHeader(k.as_str().to_owned()));
            }
            if CREDENTIALS.contains(k) {
                out.credentials.append(k, v.clone());
            } else {
                out.plain.append(k, v.clone());
            }
        }
        Ok(out)
    }

    fn apply(&self, url: &Url, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (k, v) in &self.plain {
            req = req.header(k, v);
        }
        if self.origin.as_ref() == Some(&url.origin()) {
            for (k, v) in &self.credentials {
                req = req.header(k, v);
            }
        }
        req
    }
}

/// A reqwest client wrapped with the network policy and manual redirects.
#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
    cfg: NetConfig,
    extra: Arc<ExtraHeaders>,
}

impl HttpClient {
    pub fn new(cfg: NetConfig) -> Result<Self> {
        Self::with_resolver(cfg, Arc::new(SystemResolver))
    }

    pub fn with_resolver(cfg: NetConfig, resolver: Arc<dyn HostResolver>) -> Result<Self> {
        let client = reqwest::Client::builder()
            // We follow redirects ourselves so every hop is validated.
            .redirect(reqwest::redirect::Policy::none())
            // A proxy would make the connection on our behalf to an address
            // we never validated.
            .no_proxy()
            // One TCP connection per segment: HTTP/2 would multiplex them
            // into one connection and lose the parallel speed-up.
            .http1_only()
            .connect_timeout(cfg.connect_timeout)
            .tcp_nodelay(true)
            .user_agent(cfg.user_agent.clone())
            .dns_resolver(Arc::new(PolicyResolver {
                inner: resolver,
                policy: cfg.policy.clone(),
            }))
            .build()
            .map_err(Error::from_reqwest)?;
        Ok(Self {
            client,
            cfg,
            extra: Arc::default(),
        })
    }

    /// The same client (sharing its connection pool) that also sends `extra`.
    pub(crate) fn with_extra(&self, extra: ExtraHeaders) -> Self {
        Self {
            client: self.client.clone(),
            cfg: self.cfg.clone(),
            extra: Arc::new(extra),
        }
    }

    pub fn policy(&self) -> &NetworkPolicy {
        &self.cfg.policy
    }

    /// Sends a GET, following up to `max_redirects` redirects and validating
    /// each hop. Returns the final URL and the (non-redirect) response.
    pub async fn get(&self, url: &Url, headers: &HeaderMap) -> Result<(Url, Response)> {
        let mut current = url.clone();
        for _ in 0..=self.cfg.max_redirects {
            check_url(&current, &self.cfg.policy)?;
            let mut req = self
                .client
                .get(current.clone())
                .header(header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
            // Caller headers first, so the engine's own (`Range`, ...) win.
            req = self.extra.apply(&current, req);
            for (k, v) in headers {
                req = req.header(k, v);
            }
            let resp = req.send().await.map_err(Error::from_reqwest)?;
            if !is_redirect(resp.status()) {
                return Ok((current, resp));
            }
            let location = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(Error::BadRedirect)?;
            let next = current.join(location).map_err(|_| Error::BadRedirect)?;
            tracing::debug!(from = %redact(&current), to = %redact(&next), "redirect");
            current = next;
        }
        Err(Error::TooManyRedirects(self.cfg.max_redirects))
    }
}

fn is_redirect(s: StatusCode) -> bool {
    matches!(s.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// Turns a non-success status into a typed error.
pub fn status_error(resp: &Response) -> Error {
    let status = resp.status().as_u16();
    match status {
        404 | 410 => Error::NotFound(status),
        401 | 403 => Error::LinkExpired(status),
        _ => Error::HttpStatus {
            status,
            retry_after: resp
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| crate::retry::parse_retry_after(v, std::time::SystemTime::now())),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn blocks_non_public_v4() {
        for s in [
            "127.0.0.1",
            "127.255.255.254",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.5",
            "198.18.0.1",
        ] {
            assert!(!is_public(ip(s)), "{s} should be blocked");
        }
        for s in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "172.15.0.1",
            "100.128.0.1",
            "93.184.216.34",
        ] {
            assert!(is_public(ip(s)), "{s} should be allowed");
        }
    }

    #[test]
    fn blocks_non_public_v6_and_embedded_v4() {
        for s in [
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::",
            "2001:db8::1",
        ] {
            assert!(!is_public(ip(s)), "{s} should be blocked");
        }
        for s in ["2606:4700:4700::1111", "::ffff:8.8.8.8", "2002:0808:0808::1"] {
            assert!(is_public(ip(s)), "{s} should be allowed");
        }
    }

    #[test]
    fn check_url_rules() {
        let p = NetworkPolicy::PublicOnly;
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(matches!(
            check_url(&u("ftp://example.com/x"), &p),
            Err(Error::UnsupportedScheme(_))
        ));
        assert!(matches!(
            check_url(&u("file:///etc/passwd"), &p),
            Err(Error::UnsupportedScheme(_))
        ));
        assert!(matches!(
            check_url(&u("http://127.0.0.1/"), &p),
            Err(Error::Blocked(_))
        ));
        // Decimal and hex IPv4 forms are normalized by the URL parser.
        assert!(matches!(
            check_url(&u("http://2130706433/"), &p),
            Err(Error::Blocked(_))
        ));
        assert!(matches!(
            check_url(&u("http://0x7f.1/"), &p),
            Err(Error::Blocked(_))
        ));
        assert!(matches!(
            check_url(&u("http://[::ffff:7f00:1]/"), &p),
            Err(Error::Blocked(_))
        ));
        assert!(check_url(&u("https://example.com/"), &p).is_ok());
        assert!(check_url(&u("http://127.0.0.1/"), &NetworkPolicy::AllowPrivate).is_ok());
    }

    #[test]
    fn redact_strips_secrets() {
        let u = Url::parse("https://user:pw@example.com/a/b?token=secret#frag").unwrap();
        let r = redact(&u);
        assert!(
            !r.contains("user") && !r.contains("pw") && !r.contains("secret"),
            "{r}"
        );
        assert!(r.starts_with("https://example.com/a/b"));
    }

    #[test]
    fn filter_keeps_only_allowed() {
        let ips = [ip("127.0.0.1"), ip("8.8.8.8"), ip("10.0.0.1")];
        assert_eq!(
            filter_allowed(&NetworkPolicy::PublicOnly, &ips),
            vec![ip("8.8.8.8")]
        );
    }
}
