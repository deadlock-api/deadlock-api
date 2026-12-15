use core::fmt;
use core::net::IpAddr;

/// The network an address belongs to for the watcher: its IPv4 /16 or IPv6 /48.
///
/// An IPv4 /16 is about one provider's allocation, so the addresses of one pool land in a few
/// networks while real users spread over many. An IPv6 /48 is one customer's or server's
/// allocation: an ISP's /32 holds thousands of real users (on 2026-12-15 four residential /32s
/// made a crowd look like a pool), while a pool's addresses sit in a few /48s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Net {
    V4([u8; 2]),
    V6([u16; 3]),
}

impl Net {
    #[must_use]
    pub const fn of(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(ip) => {
                let [a, b, _, _] = ip.octets();
                Self::V4([a, b])
            }
            IpAddr::V6(ip) => {
                let [a, b, c, ..] = ip.segments();
                Self::V6([a, b, c])
            }
        }
    }

    #[must_use]
    pub const fn is_v6(self) -> bool {
        matches!(self, Self::V6(_))
    }
}

/// An address range, `addr/prefix`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32_u32.saturating_sub(u32::from(self.prefix)))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128_u32.saturating_sub(u32::from(self.prefix)))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

impl core::str::FromStr for Cidr {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (addr, prefix) = s.split_once('/').ok_or("expected addr/prefix")?;
        let addr: IpAddr = addr.parse().ok().ok_or("bad address")?;
        let prefix: u8 = prefix.parse().ok().ok_or("bad prefix")?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        if prefix > max {
            return Err("prefix too long");
        }
        Ok(Self { addr, prefix })
    }
}

impl core::str::FromStr for Net {
    type Err = &'static str;

    /// Parses what [`fmt::Display`] writes: `a.b.0.0/16` or `a:b:c::/48`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(v4) = s.strip_suffix(".0.0/16") {
            let (a, b) = v4.split_once('.').ok_or("bad /16")?;
            return Ok(Self::V4([
                a.parse().ok().ok_or("bad /16")?,
                b.parse().ok().ok_or("bad /16")?,
            ]));
        }
        let v6 = s.strip_suffix("::/48").ok_or("expected a /16 or /48")?;
        let mut segments = v6.split(':');
        let mut segment = || {
            segments
                .next()
                .and_then(|s| u16::from_str_radix(s, 16).ok())
                .ok_or("bad /48")
        };
        let parsed = [segment()?, segment()?, segment()?];
        if segments.next().is_some() {
            return Err("bad /48");
        }
        Ok(Self::V6(parsed))
    }
}

impl fmt::Display for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V4([a, b]) => write!(f, "{a}.{b}.0.0/16"),
            Self::V6([a, b, c]) => write!(f, "{a:x}:{b:x}:{c:x}::/48"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks() {
        let v4: IpAddr = "43.173.177.66".parse().unwrap();
        let v6: IpAddr = "2600:1700:51da:be00::1".parse().unwrap();
        assert_eq!(Net::of(v4).to_string(), "43.173.0.0/16");
        assert_eq!(Net::of(v6).to_string(), "2600:1700:51da::/48");
        assert!(Net::of(v6).is_v6());
        assert_eq!(Net::of(v4), Net::of("43.173.1.2".parse().unwrap()));
        // Two customers of one ISP are two networks.
        assert_ne!(Net::of(v6), Net::of("2600:1700:51db::1".parse().unwrap()));
        for net in [Net::of(v4), Net::of(v6)] {
            assert_eq!(net.to_string().parse::<Net>(), Ok(net));
        }
        "1.2.3.0/24".parse::<Net>().unwrap_err();
        let warp: Cidr = "2a09:bac0::/29".parse().unwrap();
        assert!(warp.contains("2a09:bac5:385a::1".parse().unwrap()));
        assert!(!warp.contains("2a09:bac8::1".parse().unwrap()));
        assert!(!warp.contains(v4));
        let v4net: Cidr = "104.28.0.0/16".parse().unwrap();
        assert!(v4net.contains("104.28.200.1".parse().unwrap()));
        assert!(!v4net.contains("104.29.0.1".parse().unwrap()));
        "1.2.3.4/33".parse::<Cidr>().unwrap_err();
        "2600:1700::/32".parse::<Net>().unwrap_err();
    }
}
