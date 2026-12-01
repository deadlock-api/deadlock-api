use core::fmt;

use crate::Error;

/// A UTC day as `YYYY-MM-DD`, checked so it can go into SQL as a literal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Day(String);

impl Day {
    pub(crate) fn parse(s: &str) -> Result<Self, Error> {
        let ok = s.len() == 10
            && s.char_indices().all(|(i, c)| match i {
                4 | 7 => c == '-',
                _ => c.is_ascii_digit(),
            });
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(Error::BadDay(s.to_owned()))
        }
    }

    /// The days from `end - (n - 1)` to `end`, oldest first, computed by the server.
    pub(crate) async fn range(
        ch: &clickhouse::Client,
        end: &Self,
        n: u32,
    ) -> Result<Vec<Self>, Error> {
        let days: Vec<String> = ch
            .query_raw(&format!(
                "SELECT toString(toDate('{end}') - number) AS d FROM numbers({n}) ORDER BY d"
            ))
            .fetch_all()
            .await?;
        days.iter().map(|d| Self::parse(d)).collect()
    }

    /// `today() - offset` on the server.
    pub(crate) async fn server_today_minus(
        ch: &clickhouse::Client,
        offset: u32,
    ) -> Result<Self, Error> {
        let d: String = ch
            .query_raw(&format!("SELECT toString(today() - {offset})"))
            .fetch_one()
            .await?;
        Self::parse(&d)
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_checked() {
        assert_eq!(Day::parse("2026-11-03").unwrap().to_string(), "2026-11-03");
        for bad in ["2026-11-3", "2026/11/03", "2026-11-03'", "x026-11-03", ""] {
            assert!(matches!(Day::parse(bad), Err(Error::BadDay(_))), "{bad}");
        }
    }
}
