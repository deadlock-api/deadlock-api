use core::fmt;
use core::net::IpAddr;

/// The network an address belongs to for the watcher: its IPv4 /16 or IPv6 /32.
///
/// That is about the size of one provider's allocation, so the addresses of one pool land in a
/// few networks while real users spread over many.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Net {
    V4([u8; 2]),
    V6([u16; 2]),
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
                let [a, b, ..] = ip.segments();
                Self::V6([a, b])
            }
        }
    }

    #[must_use]
    pub const fn is_v6(self) -> bool {
        matches!(self, Self::V6(_))
    }
}

impl core::str::FromStr for Net {
    type Err = &'static str;

    /// Parses what [`fmt::Display`] writes: `a.b.0.0/16` or `a:b::/32`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(v4) = s.strip_suffix(".0.0/16") {
            let (a, b) = v4.split_once('.').ok_or("bad /16")?;
            return Ok(Self::V4([
                a.parse().ok().ok_or("bad /16")?,
                b.parse().ok().ok_or("bad /16")?,
            ]));
        }
        let v6 = s.strip_suffix("::/32").ok_or("expected a /16 or /32")?;
        let (a, b) = v6.split_once(':').ok_or("bad /32")?;
        Ok(Self::V6([
            u16::from_str_radix(a, 16).ok().ok_or("bad /32")?,
            u16::from_str_radix(b, 16).ok().ok_or("bad /32")?,
        ]))
    }
}

impl fmt::Display for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V4([a, b]) => write!(f, "{a}.{b}.0.0/16"),
            Self::V6([a, b]) => write!(f, "{a:x}:{b:x}::/32"),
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
        assert_eq!(Net::of(v6).to_string(), "2600:1700::/32");
        assert!(Net::of(v6).is_v6());
        assert_eq!(Net::of(v4), Net::of("43.173.1.2".parse().unwrap()));
        for net in [Net::of(v4), Net::of(v6)] {
            assert_eq!(net.to_string().parse::<Net>(), Ok(net));
        }
        "1.2.3.0/24".parse::<Net>().unwrap_err();
    }
}
