use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, de::DeserializeOwned};
use std::{io, time::Duration};
use tokio::{task::JoinSet, time::timeout};

#[derive(Clone, Copy)]
pub struct Engine(&'static str);

fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn allowed_path(path: &str) -> bool {
    path == "json?all=1"
        || path
            .strip_suffix("/stats?stream=false")
            .is_some_and(valid_id)
}

impl Engine {
    #[cfg(target_os = "linux")]
    pub fn broker() -> Self {
        Self(crate::broker::SOCKET)
    }

    pub fn from_args(args: &[String]) -> io::Result<Option<Self>> {
        match args {
            [] => Ok(None),
            #[cfg(target_os = "linux")]
            [flag] if flag == "--docker=proxy" => Ok(Some(Self::broker())),
            #[cfg(unix)]
            [flag] if flag == "--docker" => Ok(Some(Self("/var/run/docker.sock"))),
            #[cfg(windows)]
            [flag] if flag == "--docker" => Ok(Some(Self(r"\\.\pipe\docker_engine"))),
            #[cfg(windows)]
            [flag] if flag == "--docker=kiri" => Ok(Some(Self(r"\\.\pipe\kiri"))),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: tiinno-pulse [--docker] (Windows Kiri: --docker=kiri)",
            )),
        }
    }

    async fn get<T: DeserializeOwned>(
        self,
        path: &str,
    ) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
        if !allowed_path(path) {
            return Err("Unsupported Docker operation".into());
        }
        #[cfg(unix)]
        let socket = tokio::net::UnixStream::connect(self.0).await?;
        #[cfg(windows)]
        // Windows returns ERROR_PIPE_BUSY when all pipe instances are in use.
        let socket = loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(self.0) {
                Ok(pipe) => break pipe,
                Err(err) if err.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(50)).await
                }
                Err(err) => return Err(err.into()),
            }
        };
        let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await?;
        let mut driver = JoinSet::new();
        driver.spawn(connection);
        let request = Request::get(format!("/v1.44/containers/{path}"))
            .header("Host", "localhost")
            .body(Empty::<Bytes>::new())?;
        let response = client.send_request(request).await?;
        if !response.status().is_success() {
            return Err("Docker GET failed".into());
        }
        let body = Limited::new(response.into_body(), 8 * 1024 * 1024)
            .collect()
            .await?
            .to_bytes();
        Ok(serde_json::from_slice(&body)?)
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn log_targets(
        self,
    ) -> Result<Vec<crate::loki::Target>, Box<dyn std::error::Error + Send + Sync>> {
        self.get("json?all=1").await
    }

    pub async fn snapshot(self) -> Option<String> {
        let containers: Vec<Container> = self.get("json?all=1").await.ok()?;
        let mut jobs = JoinSet::new();
        let mut rows = Vec::new();
        for container in containers {
            if !valid_id(&container.id) {
                return None;
            }
            if container.state != "running" {
                rows.push((container, None));
                continue;
            }
            if jobs.len() == 8 {
                rows.push(jobs.join_next().await?.ok()?);
            }
            jobs.spawn(async move {
                let path = format!("{}/stats?stream=false", container.id);
                let stats = timeout(Duration::from_secs(5), self.get::<Stats>(&path))
                    .await
                    .ok()
                    .and_then(Result::ok);
                (container, stats)
            });
        }
        while let Some(result) = jobs.join_next().await {
            rows.push(result.ok()?);
        }
        Some(render(rows))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    id: String,
    names: Vec<String>,
    state: String,
}

#[derive(Deserialize)]
struct Stats {
    cpu_stats: Cpu,
    precpu_stats: Cpu,
    memory_stats: Memory,
}

#[derive(Deserialize)]
struct Cpu {
    cpu_usage: Usage,
    system_cpu_usage: Option<u64>,
    online_cpus: Option<u32>,
}

#[derive(Deserialize)]
struct Usage {
    total_usage: u64,
}

#[derive(Deserialize)]
struct Memory {
    usage: u64,
}

impl Stats {
    fn cores(&self) -> Option<f64> {
        let now = &self.cpu_stats;
        let prev = &self.precpu_stats;
        let used = now
            .cpu_usage
            .total_usage
            .checked_sub(prev.cpu_usage.total_usage)?;
        let elapsed = now.system_cpu_usage?.checked_sub(prev.system_cpu_usage?)?;
        let count = now.online_cpus?;
        if elapsed == 0 || count == 0 {
            return None;
        }
        Some(used as f64 / elapsed as f64 * f64::from(count))
    }
}

use crate::escape;

fn render(rows: Vec<(Container, Option<Stats>)>) -> String {
    let mut body = String::new();
    let mut states = String::new();
    let mut cpu = String::new();
    let mut ram = String::new();
    let mut availability = String::new();
    for (container, stats) in rows {
        let name = container
            .names
            .first()
            .map_or("", |n| n.trim_start_matches('/'));
        let labels = format!("id=\"{}\",name=\"{}\"", &container.id[..12], escape(name));
        states.push_str(&format!(
            "tiinno_pulse_container_state{{{labels},state=\"{}\"}} 1\n",
            escape(&container.state)
        ));
        if container.state != "running" {
            continue;
        }
        let cores = stats.as_ref().and_then(Stats::cores);
        availability.push_str(&format!(
            "tiinno_pulse_container_stats_up{{{labels}}} {}\n",
            u8::from(cores.is_some())
        ));
        if let Some(value) = cores {
            cpu.push_str(&format!(
                "tiinno_pulse_container_cpu_usage_cores{{{labels}}} {value}\n"
            ));
        }
        if let Some(stats) = stats {
            ram.push_str(&format!(
                "tiinno_pulse_container_memory_usage_bytes{{{labels}}} {}\n",
                stats.memory_stats.usage
            ));
        }
    }
    for (name, lines) in [
        ("state", states),
        ("stats_up", availability),
        ("cpu_usage_cores", cpu),
        ("memory_usage_bytes", ram),
    ] {
        if !lines.is_empty() {
            body.push_str(&format!(
                "# TYPE tiinno_pulse_container_{name} gauge\n{lines}"
            ));
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(state: &str) -> Container {
        Container {
            id: "a".repeat(64),
            names: vec!["/demo".into()],
            state: state.into(),
        }
    }

    #[test]
    fn defaults_to_host_only_and_rejects_remote_endpoints() {
        assert!(Engine::from_args(&[]).unwrap().is_none());
        assert!(Engine::from_args(&["--docker=tcp://example.org".into()]).is_err());
    }

    #[test]
    fn only_fixed_list_and_one_shot_stats_paths_are_allowed() {
        let id = "a".repeat(64);
        assert!(allowed_path("json?all=1"));
        assert!(allowed_path(&format!("{id}/stats?stream=false")));
        for path in [
            "json",
            "json?all=1&extra=1",
            "../info",
            "abc/stats?stream=false",
            &format!("{id}/logs"),
            &format!("{id}/stats?stream=true"),
        ] {
            assert!(!allowed_path(path));
        }
    }

    #[test]
    fn cpu_in_cores_and_raw_memory() {
        let mut stats: Stats = serde_json::from_str(
            r#"{
            "cpu_stats":{"cpu_usage":{"total_usage":600},"system_cpu_usage":2000,"online_cpus":4},
            "precpu_stats":{"cpu_usage":{"total_usage":100},"system_cpu_usage":1000},
            "memory_stats":{"usage":4096}
        }"#,
        )
        .unwrap();
        assert_eq!(stats.cores(), Some(2.0));
        stats.precpu_stats.system_cpu_usage = Some(2000);
        assert_eq!(stats.cores(), None);
        stats.precpu_stats.system_cpu_usage = Some(1000);
        stats.precpu_stats.cpu_usage.total_usage = 700;
        assert_eq!(stats.cores(), None);
        let text = render(vec![(container("running"), Some(stats))]);
        assert!(text.contains("memory_usage_bytes{id=\"aaaaaaaaaaaa\",name=\"demo\"} 4096\n"));
        assert!(!text.contains("cpu_usage_cores"));
    }

    #[test]
    fn stopped_or_missing_stats_never_report_fake_usage() {
        let stopped = render(vec![(container("exited"), None)]);
        assert!(stopped.contains("state=\"exited\"} 1\n"));
        assert!(!stopped.contains("stats_up"));
        let missing = render(vec![(container("running"), None)]);
        assert!(missing.contains("stats_up{id=\"aaaaaaaaaaaa\",name=\"demo\"} 0\n"));
        assert!(!missing.contains("usage"));
        assert!(render(vec![]).is_empty());
        assert_eq!(escape("a\"b\nc\\d"), "a\\\"b\\nc\\\\d");
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn local_engine_only_gets_list_and_running_stats() {
        use std::os::linux::net::SocketAddrExt;
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::net::UnixListener,
        };
        let path = format!("\0pulse-{}", std::process::id());
        let address =
            std::os::unix::net::SocketAddr::from_abstract_name(&path.as_bytes()[1..]).unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let server = std::thread::spawn(move || {
            let id = "a".repeat(64);
            let list = serde_json::json!([
                {"Id":id,"Names":["/one"],"State":"running"},
                {"Id":"b".repeat(64),"Names":["/two"],"State":"exited"}
            ])
            .to_string();
            for (endpoint, code, body) in [
                ("json?all=1".to_owned(), "200 OK", list),
                (
                    format!("{id}/stats?stream=false"),
                    "404 Not Found",
                    "{}".to_owned(),
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines();
                assert_eq!(
                    lines.next().unwrap().unwrap(),
                    format!("GET /v1.44/containers/{endpoint} HTTP/1.1")
                );
                while !lines.next().unwrap().unwrap().is_empty() {}
                write!(
                    stream,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let engine = Engine(path.leak());
        let text = timeout(Duration::from_secs(3), engine.snapshot())
            .await
            .unwrap()
            .unwrap();
        server.join().unwrap();

        assert!(text.contains("name=\"two\",state=\"exited\""));
        assert!(text.contains("name=\"one\"} 0\n"));
        assert!(engine.snapshot().await.is_none());
    }
}
