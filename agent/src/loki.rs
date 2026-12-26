//! Opt-in Linux log shipping. Docker names select targets, full IDs pin internal reads.
mod boundary;
mod positions;
use crate::{Collector, setting};
use http_body_util::{BodyExt, Empty, Full, Limited};
use hyper::{Request, Uri, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::fs::FileTypeExt,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    net::{TcpStream, UnixStream},
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

const SOCKET: &str = "/run/pulse-logs.sock";
const STATE: &str = "/var/lib/pulse/logs";
const PUSH: &str = "/loki/api/v1/push";
pub type Labels = BTreeMap<&'static str, String>;
type Error = Box<dyn std::error::Error + Send + Sync>;

fn valid_name(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn endpoint(s: &str) -> Option<String> {
    let uri = s.parse::<Uri>().ok()?;
    let host = uri.host()?;
    let port = uri.port_u16().filter(|p| *p != 0)?;
    if !valid_name(host)
        || uri.scheme_str() != Some("http")
        || uri.path() != PUSH
        || s != format!("http://{host}:{port}{PUSH}")
    {
        return None;
    }
    Some(format!("{host}:{port}"))
}

const INTERNAL: &str = "/var/lib/pulse/broker";
const IMPORT: &str = "/run/alloy-positions";
pub type Projected = (Labels, String, Option<OffsetDateTime>);

/// Optional application-specific projection. Install before starting the agent.
pub struct Policy {
    pub auto: Option<&'static str>,
    pub groups: &'static [&'static str],
    pub classify: fn(&str) -> Pipeline,
    pub project: fn(&str, &str, Pipeline) -> Option<Projected>,
}
static POLICY: std::sync::OnceLock<Policy> = std::sync::OnceLock::new();

pub fn install(policy: Policy) {
    assert!(POLICY.set(policy).is_ok(), "log policy already initialized");
}

fn policy() -> &'static Policy {
    POLICY.get_or_init(|| Policy {
        auto: None,
        groups: &[],
        classify: |_| Pipeline::Generic,
        project: |name, line, pipeline| {
            if !safe_line(line) {
                return None;
            }
            let labels = Labels::from([("container", name.into())]);
            let record = serde_json::from_str::<Value>(line).unwrap_or(Value::Null);
            format_line(labels, line, pipeline, &record)
        },
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Target {
    pub id: String,
    pub names: Vec<String>,
    pub state: String,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub created: i64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pipeline {
    Generic,
    Standard,
    Worker,
}

impl Target {
    pub fn selected(&self, selection: &str) -> Option<(&str, Pipeline)> {
        let name = self.names.first()?.strip_prefix('/')?;
        if !valid_name(name)
            || !matches!(
                self.state.as_str(),
                "running" | "exited" | "restarting" | "paused"
            )
        {
            return None;
        }
        let pipeline = (policy().classify)(name);
        if Some(selection) == policy().auto {
            if pipeline == Pipeline::Generic
                && !self.labels.get("logging").is_some_and(|v| v == "promtail")
            {
                return None;
            }
        } else if !selection.split(',').any(|s| s == name) {
            return None;
        }
        Some((name, pipeline))
    }
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub fn config() -> io::Result<Option<(String, String)>> {
    let url = setting("PULSE_LOKI_URL")?;
    let names = setting("PULSE_LOG_CONTAINERS")?;
    if url.is_none() && names.is_none() {
        return Ok(None);
    }
    let addr = url
        .as_deref()
        .and_then(endpoint)
        .ok_or_else(|| io::Error::other("Invalid PULSE_LOKI_URL"))?;
    let selection = names.unwrap_or_default();
    if Some(selection.as_str()) != policy().auto {
        let mut seen = std::collections::BTreeSet::new();
        for name in selection.split(',') {
            if !valid_name(name) || !seen.insert(name) || seen.len() > 64 {
                return Err(io::Error::other("Invalid PULSE_LOG_CONTAINERS"));
            }
        }
    }
    Ok(Some((addr, selection)))
}

const MAX_WINDOW: i64 = 3600;

struct Source {
    window: i64,
    name: String,
    id: String,
    since: i64,
    imported: bool,
    pipeline: Pipeline,
}

impl Source {
    fn open(name: &str, id: &str, pipeline: Pipeline, initial: i64) -> io::Result<Self> {
        let mut source = Self {
            window: 1,
            name: name.into(),
            id: id.into(),
            pipeline,
            since: initial,
            imported: false,
        };
        match fs::read_to_string(source.path()) {
            Ok(raw) => {
                source.since = raw
                    .parse::<i64>()
                    .ok()
                    .filter(|x| *x > 0 && *x <= now())
                    .ok_or_else(|| io::Error::other("Invalid log checkpoint"))?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => source.save(initial)?,
            Err(e) => return Err(e),
        }
        Ok(source)
    }
    fn path(&self) -> String {
        if self.id.is_empty() {
            format!("{STATE}/{}.offset", self.name)
        } else {
            format!("{INTERNAL}/{}.offset", self.id)
        }
    }
    fn save(&self, ts: i64) -> io::Result<()> {
        let path = self.path();
        let tmp = format!("{path}.tmp");
        fs::write(&tmp, ts.to_string())?;
        fs::rename(tmp, path)
    }
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

pub fn start(collectors: &mut Vec<Collector>) -> io::Result<()> {
    let Some((addr, names)) = config()? else {
        return Ok(());
    };
    if Some(names.as_str()) == policy().auto
        || !fs::symlink_metadata(SOCKET)?.file_type().is_socket()
        || crate::read_only_mount(&fs::read_to_string("/proc/self/mountinfo")?, SOCKET).is_none()
    {
        return Err(io::Error::other(
            "Expected explicit names and read-only log socket mount",
        ));
    }
    let sources = names
        .split(',')
        .map(|name| Source::open(name, "", Pipeline::Generic, now()))
        .collect::<io::Result<Vec<_>>>()?;
    collectors.push(poll_logs(addr, sources, None));
    Ok(())
}

struct Discovery {
    selection: String,
    imports: BTreeMap<String, (String, i64)>,
    started: i64,
}

impl Discovery {
    fn migrating(&self) -> bool {
        policy().groups.is_empty() && !self.imports.is_empty()
    }

    fn cursor(&self, id: &str, name: &str, created: i64) -> Result<i64, Error> {
        match self.imports.get(id) {
            Some((saved_name, stamp)) if saved_name == name && *stamp >= created => Ok(*stamp),
            Some(_) => Err("Alloy identity or creation time mismatch".into()),
            None if self.migrating() => Err("Missing Alloy cursor".into()),
            None => Ok(self.started.max(created).min(now())),
        }
    }

    async fn refresh(&self, sources: &mut Vec<Source>) -> Result<(), Error> {
        let targets = crate::docker::Engine::broker().log_targets().await?;
        let mut next = Vec::new();
        for target in targets {
            let Some((name, pipeline)) = target.selected(&self.selection) else {
                continue;
            };
            if !valid_id(&target.id) || next.len() >= 64 {
                return Err("Invalid Docker log inventory".into());
            }
            if let Some(index) = sources
                .iter()
                .position(|s| s.id == target.id && s.name == name)
            {
                next.push(sources.swap_remove(index));
                continue;
            }
            let since = self.cursor(&target.id, name, target.created)?;
            let mut source = Source::open(name, &target.id, pipeline, since)?;
            if self.migrating() && source.since < since {
                return Err("Offset predates Alloy snapshot".into());
            }
            source.imported = source.since == since && self.imports.contains_key(&target.id);
            next.push(source);
        }
        if self.migrating() && next.len() != self.selection.split(',').count() {
            return Err("Incomplete Alloy migration inventory".into());
        }
        *sources = next;
        Ok(())
    }
}

pub fn internal(addr: &str, selection: &str) -> io::Result<Collector> {
    let imports = positions::load()?;
    Ok(poll_logs(
        addr.into(),
        Vec::new(),
        Some(Discovery {
            selection: selection.into(),
            imports,
            started: now(),
        }),
    ))
}

fn poll_logs(addr: String, mut sources: Vec<Source>, discovery: Option<Discovery>) -> Collector {
    let (tx, latest) = watch::channel(None);
    tokio::spawn(async move {
        let mut refresh = Instant::now();
        let (mut sent, mut dropped) = (0u64, 0u64);
        let mut inventory_ok = discovery.is_none();
        loop {
            if let Some(d) = &discovery
                && Instant::now() >= refresh
            {
                inventory_ok = matches!(
                    timeout(Duration::from_secs(5), d.refresh(&mut sources)).await,
                    Ok(Ok(()))
                );
                refresh = Instant::now() + Duration::from_secs(5);
            }
            let mut healthy = inventory_ok && !sources.is_empty();
            let mut behind = false;
            if inventory_ok {
                for source in &mut sources {
                    match timeout(Duration::from_secs(8), source.poll(&addr)).await {
                        Ok(Ok((count, drops))) => {
                            sent += count;
                            dropped += drops;
                            behind |= source.since < now() - 1;
                        }
                        _ => healthy = false,
                    }
                }
            }
            let body = format!(
                "tiinno_pulse_loki_sent_total {sent}\ntiinno_pulse_loki_dropped_total {dropped}\ntiinno_pulse_loki_sources {}\n",
                sources.len()
            );
            if tx.send(healthy.then(|| (Instant::now(), body))).is_err() {
                break;
            }
            sleep(Duration::from_millis(if behind && healthy {
                10
            } else {
                500
            }))
            .await;
        }
    });
    Collector {
        name: "loki",
        latest,
    }
}

fn framed(headers: &hyper::HeaderMap) -> bool {
    let mut encodings = headers.get_all("transfer-encoding").iter();
    match encodings.next() {
        Some(value) => {
            encodings.next().is_none() && value.as_bytes().eq_ignore_ascii_case(b"chunked")
        }
        None => headers.contains_key("content-length"),
    }
}

impl Source {
    async fn poll(&mut self, addr: &str) -> Result<(u64, u64), Error> {
        let until = (now() - 1).min(self.since + self.window);
        if until <= self.since {
            return Ok((0, 0));
        }
        // On timeout or error retry a smaller range from the same checkpoint.
        let width = until - self.since;
        self.window = (width / 2).max(1);
        let (socket_path, target) = if self.id.is_empty() {
            (SOCKET, &self.name)
        } else {
            (crate::broker::SOCKET, &self.id)
        };
        let path = format!(
            "/v1.44/containers/{}/logs?stdout=1&stderr=1&timestamps=1&follow=0&since={}&until={until}",
            target, self.since
        );
        let socket = UnixStream::connect(socket_path).await?;
        let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await?;
        let mut drivers = JoinSet::new();
        drivers.spawn(connection);
        let response = client
            .send_request(
                Request::get(path)
                    .header("host", "localhost")
                    .body(Empty::<Bytes>::new())?,
            )
            .await?;
        if response.status() != 200 {
            return Err("Docker logs unavailable".into());
        }
        // A connection close alone cannot distinguish an empty range from
        // an interrupted response. Require explicit HTTP message framing.
        if !framed(response.headers()) {
            return Err("Unframed Docker log response".into());
        }
        // Accept sparse data directly. Split a burst without committing the
        // range or growing the normal one-second memory budget.
        let limit = if width > 1 {
            256 * 1024
        } else {
            8 * 1024 * 1024
        };
        let data = match Limited::new(response.into_body(), limit).collect().await {
            Ok(body) => body.to_bytes(),
            Err(e) if width > 1 && e.is::<http_body_util::LengthLimitError>() => return Ok((0, 0)),
            Err(e) => return Err(e),
        };
        let (mut streams, mut count, drops) =
            decode(&self.name, &data, self.since, until, self.pipeline)?;
        if self.imported && count > 0 {
            count = boundary::remaining(addr, &self.name, &mut streams).await?;
        }
        if count > 0 {
            let socket = TcpStream::connect(addr).await?;
            let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await?;
            drivers.spawn(connection);
            let body = serde_json::to_vec(&json!({"streams":streams}))?;
            let req = Request::post(PUSH)
                .header("host", addr)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(body)))?;
            if client.send_request(req).await?.status() != 204 {
                return Err("Loki rejected batch".into());
            }
        }
        self.save(until)?;
        self.imported = false;
        self.since = until;
        self.window = if data.is_empty() {
            (width * 2).min(MAX_WINDOW)
        } else {
            1
        };
        Ok((count, drops))
    }
}

fn decode(
    name: &str,
    mut data: &[u8],
    since: i64,
    until: i64,
    pipeline: Pipeline,
) -> Result<(Vec<Value>, u64, u64), Error> {
    let mut streams: BTreeMap<Labels, Vec<[String; 2]>> = BTreeMap::new();
    let (mut sent, mut dropped) = (0, 0);
    while !data.is_empty() {
        let header = data.get(..8).ok_or("Short frame")?;
        if !matches!(header[0], 1 | 2) || header[1..4] != [0; 3] {
            return Err("Expected non-TTY Docker logs".into());
        }
        let size = u32::from_be_bytes(header[4..].try_into()?) as usize;
        let frame = data.get(8..8 + size).ok_or("Short payload")?;
        data = &data[8 + size..];
        let Some((stamp, line)) = std::str::from_utf8(frame)
            .ok()
            .and_then(|s| s.split_once(' '))
        else {
            dropped += 1;
            continue;
        };
        let stamp = OffsetDateTime::parse(stamp, &Rfc3339)?;
        if !(since..until).contains(&stamp.unix_timestamp()) {
            continue;
        }
        if frame.len() > 8192 || !line.ends_with('\n') {
            dropped += 1;
            continue;
        }
        let Some((labels, message, override_time)) =
            (policy().project)(name, line.trim_end(), pipeline)
        else {
            dropped += 1;
            continue;
        };
        if sent >= 32768 {
            return Err("Log batch limit".into());
        }
        streams.entry(labels).or_default().push([
            override_time
                .unwrap_or(stamp)
                .unix_timestamp_nanos()
                .to_string(),
            message,
        ]);
        sent += 1;
    }
    Ok((
        streams
            .into_iter()
            .map(|(labels, values)| json!({"stream":labels,"values":values}))
            .collect(),
        sent,
        dropped,
    ))
}

pub fn safe_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    !(line.is_empty()
        || [
            "password",
            "passwd",
            "secret",
            "token",
            "authorization",
            "bearer",
            "cookie",
            "api-key",
            "api_key",
            "apikey",
            "private key",
            "private_key",
            "private-key",
            "privatekey",
        ]
        .iter()
        .any(|key| lower.contains(key))
        || (line.contains("://") && line.contains('@')))
}
pub fn format_line(
    mut labels: Labels,
    line: &str,
    pipeline: Pipeline,
    record: &Value,
) -> Option<Projected> {
    if pipeline == Pipeline::Standard {
        return Some((labels, line.into(), None));
    }
    for key in ["level", "method", "status", "service"] {
        let value = &record[key];
        if let Some(s) = value.as_str().filter(|s| s.len() <= 64 && valid_name(s)) {
            labels.insert(key, s.into());
        } else if key == "status"
            && let Some(n @ 100..=599) = value.as_u64()
        {
            labels.insert(key, n.to_string());
        }
    }
    if !labels.contains_key("level")
        && let Some(level) = ["ERROR", "WARN", "INFO", "DEBUG"]
            .iter()
            .find(|l| line.contains(**l))
    {
        labels.insert("level", (*level).into());
    }
    Some((
        labels,
        line.into(),
        record["timestamp"]
            .as_str()
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_requires_exact_identity_and_a_live_cursor() {
        let entries = BTreeMap::from([("a".repeat(64), ("api".into(), 101))]);
        let source = Discovery {
            selection: "api".into(),
            imports: entries,
            started: 200,
        };
        assert_eq!(source.cursor(&"a".repeat(64), "api", 1).unwrap(), 101);
        assert!(source.cursor(&"a".repeat(64), "other", 1).is_err());
        assert!(source.cursor(&"b".repeat(64), "api", 1).is_err());
        assert!(source.cursor(&"a".repeat(64), "api", 102).is_err());
        let fresh = Discovery {
            imports: BTreeMap::new(),
            ..source
        };
        assert_eq!(fresh.cursor(&"b".repeat(64), "api", 1).unwrap(), 200);
    }

    #[test]
    fn explicit_selection_and_filtering() {
        let t: Target =
            serde_json::from_str(r#"{"Id":"abc","Names":["/api"],"State":"running","Created":1}"#)
                .unwrap();
        assert_eq!(t.selected("db,api"), Some(("api", Pipeline::Generic)));
        assert!(t.selected("api2").is_none());
        assert!(t.selected("@all").is_none());
        for line in ["Bearer abc", "password=x", "http://user@example.com", ""] {
            assert!((policy().project)("api", line, Pipeline::Generic).is_none());
        }
        let (labels, _, _) = (policy().project)("api", "INFO ready", Pipeline::Generic).unwrap();
        assert_eq!(labels["level"], "INFO");
        assert_eq!(labels["container"], "api");
    }
    #[test]
    fn reject_ambiguous_log_framing() {
        let mut headers = hyper::HeaderMap::new();
        assert!(!framed(&headers));
        headers.insert("content-length", "0".parse().unwrap());
        assert!(framed(&headers));
        headers.clear();
        headers.insert("transfer-encoding", "Chunked".parse().unwrap());
        assert!(framed(&headers));
        headers.append("transfer-encoding", "gzip".parse().unwrap());
        assert!(!framed(&headers));
    }

    #[test]
    fn adjacent_windows_own_a_boundary_once() {
        let payload = b"2026-01-01T00:00:01.000000000Z INFO test\n";
        let mut frame = vec![2, 0, 0, 0];
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        let t = 1767225600;
        assert_eq!(
            decode("demo", &frame, t, t + 1, Pipeline::Generic)
                .unwrap()
                .1,
            0
        );
        let (streams, sent, dropped) =
            decode("demo", &frame, t + 1, t + 2, Pipeline::Generic).unwrap();
        assert_eq!((sent, dropped), (1, 0));
        assert_eq!(streams[0]["values"][0][0], "1767225601000000000");
        frame.pop();
        assert!(decode("demo", &frame, t, t + 2, Pipeline::Generic).is_err());
    }

    #[test]
    fn reject_bad_targets_and_frames() {
        assert!(endpoint("https://loki:3100/loki/api/v1/push").is_none());
        assert!(endpoint("http://user@loki:3100/loki/api/v1/push").is_none());
        assert!(!valid_name("api/../logs"));
        assert!(decode("demo", b"tty data", 0, 1, Pipeline::Generic).is_err());
    }
}
