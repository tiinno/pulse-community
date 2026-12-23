use crate::{port, setting};
use percent_encoding::percent_decode_str;
use std::io;

pub(super) struct Endpoint {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
}

#[derive(Clone, Copy)]
enum Service {
    Postgres,
    Redis,
}

impl Endpoint {
    pub fn postgres(network: bool) -> io::Result<Option<Self>> {
        if let Some(url) = setting("PULSE_POSTGRES_URL")? {
            return Service::Postgres.parse(&url, network).map(Some);
        }
        let Some(port) = port("PULSE_PG_PORT")? else {
            return Ok(None);
        };
        Ok(Some(Self {
            host: service_host("PULSE_PG_HOST", network)?,
            port,
            user: setting("PULSE_PG_USER")?,
            password: setting("PULSE_PG_PASSWORD")?,
            database: setting("PULSE_PG_DATABASE")?,
        }))
    }

    pub fn redis(network: bool) -> io::Result<Option<Self>> {
        if let Some(url) = setting("PULSE_REDIS_URL")? {
            return Service::Redis.parse(&url, network).map(Some);
        }
        let Some(port) = port("PULSE_REDIS_PORT")? else {
            return Ok(None);
        };
        let user = setting("PULSE_REDIS_USER")?;
        let password = setting("PULSE_REDIS_PASSWORD")?;
        if user.is_some() && password.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PULSE_REDIS_USER requires PULSE_REDIS_PASSWORD",
            ));
        }
        Ok(Some(Self {
            host: service_host("PULSE_REDIS_HOST", network)?,
            port,
            user,
            password,
            database: None,
        }))
    }
}

impl Service {
    fn parse(self, url: &str, network: bool) -> io::Result<Endpoint> {
        let message = match self {
            Self::Postgres => {
                "Invalid PULSE_POSTGRES_URL (expected postgres or postgresql without TLS)"
            }
            Self::Redis => "Invalid PULSE_REDIS_URL (expected redis without TLS, DB 0)",
        };
        self.endpoint(url, network)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, message))
    }

    // Validate raw components before decoding. Never normalize paths or allow
    // driver query parameters to override the destination or read-only mode.
    fn endpoint(self, url: &str, network: bool) -> Option<Endpoint> {
        let (scheme, rest) = url.split_once("://")?;
        let (rest, default_port) = match (self, scheme) {
            (Self::Postgres, "postgres" | "postgresql") => {
                (rest.strip_suffix("?sslmode=disable").unwrap_or(rest), 5432)
            }
            (Self::Redis, "redis") => (rest, 6379),
            _ => return None,
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let database = match self {
            Self::Postgres if !path.is_empty() => {
                let name = decode(path)?;
                if name == "." || name == ".." {
                    return None;
                }
                Some(name)
            }
            Self::Redis if !matches!(path, "" | "0") => return None,
            _ => None,
        };

        let (credentials, address) = match authority.split_once('@') {
            Some((auth, addr)) if !auth.is_empty() => (Some(auth), addr),
            Some(_) => return None,
            None => (None, authority),
        };
        let (host, port) = match address.split_once(':') {
            Some((host, raw)) if raw.bytes().all(|b| b.is_ascii_digit()) => {
                (host, raw.parse::<std::num::NonZeroU16>().ok()?.get())
            }
            Some(_) => return None,
            None => (address, default_port),
        };
        let host = match (network, host) {
            (false, "localhost" | "127.0.0.1") => "127.0.0.1",
            (true, name) if valid_service(name) => name,
            _ => return None,
        };
        let (user, password) = match credentials {
            None => (None, None),
            Some(auth) => match auth.split_once(':') {
                Some(("", password)) if matches!(self, Self::Redis) => {
                    (None, Some(decode(password)?))
                }
                Some((user, password)) => (Some(decode(user)?), Some(decode(password)?)),
                None if matches!(self, Self::Postgres) => (Some(decode(auth)?), None),
                _ => return None,
            },
        };
        Some(Endpoint {
            host: host.into(),
            port,
            user,
            password,
            database,
        })
    }
}

fn decode(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'%' if bytes.next()?.is_ascii_hexdigit() && bytes.next()?.is_ascii_hexdigit() => (),
            b'-' | b'.' | b'_' | b'~' | b'+' => (),
            _ if b.is_ascii_alphanumeric() => (),
            _ => return None,
        }
    }
    let value = percent_decode_str(raw).decode_utf8().ok()?;
    (!value.is_empty() && !value.contains(char::is_control)).then(|| value.into_owned())
}

fn service_host(key: &str, network: bool) -> io::Result<String> {
    if !network {
        return Ok("127.0.0.1".into());
    }
    setting(key)?
        .filter(|host| valid_service(host))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Expected a Docker service name in {key}"),
            )
        })
}

fn valid_service(host: &str) -> bool {
    // Reject numeric IPv4 literals accepted as a single hex word by some resolvers.
    if let Some(hex) = host.strip_prefix("0x").or_else(|| host.strip_prefix("0X"))
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    !host.is_empty()
        && host.len() <= 63
        && host.bytes().any(|b| b.is_ascii_alphabetic())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_service_names_but_not_urls() {
        assert!(valid_service("db-1"));
        for invalid in [
            "",
            "db:5432",
            "db.example.org",
            "/run/db",
            "user@db",
            "127.0.0.1",
            "0x7f000001",
        ] {
            assert!(!valid_service(invalid));
        }
    }

    #[test]
    fn decoded_once_and_not_form_encoded() {
        let pg = Service::Postgres
            .parse(
                "postgresql://m%40x:p%3A%2F%25+%2540@pg-test:5433/app%20db?sslmode=disable",
                true,
            )
            .unwrap();
        assert_eq!(pg.user.as_deref(), Some("m@x"));
        assert_eq!(pg.password.as_deref(), Some("p:/%+%40"));
        assert_eq!(pg.database.as_deref(), Some("app db"));
        assert_eq!(pg.port, 5433);
        let redis = Service::Redis
            .parse("redis://:p%40ss@localhost/0", false)
            .unwrap();
        assert_eq!(redis.host, "127.0.0.1");
        assert_eq!(redis.port, 6379);
        assert!(redis.user.is_none());
        assert_eq!(redis.password.as_deref(), Some("p@ss"));
        assert_eq!(
            Service::Postgres
                .parse("postgres://127.0.0.1", false)
                .unwrap()
                .port,
            5432
        );
    }

    #[test]
    fn rejects_tls_and_ambiguous_endpoints_without_echoing_input() {
        for (service, scheme) in [(Service::Postgres, "postgres"), (Service::Redis, "redis")] {
            for tail in [
                "",
                "pg",
                "127.0.0.1:0",
                "localhost:65536",
                "localhost:",
                "localhost:+9",
                "localhost/one/two",
                "localhost/%zz",
                "localhost/%FF",
                "localhost/%00",
                "localhost?sslmode=require",
                "localhost?host=other",
                "localhost#secret",
                "localhost/../db",
                "localhost@localhost",
            ] {
                let url = format!("{scheme}://user:secret@{tail}");
                let error = service.parse(&url, false).err().unwrap();
                assert!(!format!("{error:?}").contains("secret"));
            }
        }
        for url in [
            "redis://localhost/1",
            "redis://user@localhost",
            "rediss://localhost",
            "redis://localhost?insecure",
            "postgres://localhost",
        ] {
            assert!(Service::Redis.parse(url, false).is_err());
        }
        for url in [
            "postgresql://localhost/db?sslmode=prefer",
            "postgres://u:p%2@localhost/db",
            "postgres://a:b:c@localhost",
            "redis://localhost",
            "postgres://localhost/db?options=x?sslmode=disable",
        ] {
            assert!(Service::Postgres.parse(url, false).is_err());
        }
        assert!(
            Service::Postgres
                .parse("postgres://127.0.0.1/db", true)
                .is_err()
        );
    }
}
