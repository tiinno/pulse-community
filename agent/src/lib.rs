#[cfg(target_os = "linux")]
mod broker;
mod checks;
mod databases;
mod docker;
mod host;
mod logs;
#[cfg(target_os = "linux")]
pub mod loki;

use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    routing::get,
};
use std::{
    env, io, thread,
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::watch};

// Mount source is after the variable-length optional fields in mountinfo.
pub fn read_only_mount<'a>(mounts: &'a str, target: &str) -> Option<&'a str> {
    mounts.lines().find_map(|line| {
        let (left, right) = line.split_once(" - ")?;
        let mut fields = left.split_ascii_whitespace();
        if fields.nth(4)? != target || !fields.next()?.split(',').any(|flag| flag == "ro") {
            return None;
        }
        right.split_ascii_whitespace().nth(1)
    })
}

pub fn open_regular(path: impl AsRef<std::path::Path>) -> io::Result<std::fs::File> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    Ok(file)
}

pub fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

pub fn setting(key: &str) -> io::Result<Option<String>> {
    match env::var(key) {
        Ok(value) if !value.is_empty() => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Invalid {key}"),
        )),
    }
}

fn port(key: &str) -> io::Result<Option<u16>> {
    setting(key)?
        .map(|s| {
            s.parse::<std::num::NonZeroU16>()
                .map(|n| n.get())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("Invalid {key}")))
        })
        .transpose()
}

pub type Latest = watch::Receiver<Option<(Instant, String)>>;

#[derive(Clone)]
pub struct Monitors {
    host: Latest,
    collectors: Vec<Collector>,
}

#[derive(Clone)]
pub struct Collector {
    pub name: &'static str,
    pub latest: Latest,
}

impl Collector {
    pub fn start<F>(name: &'static str, seconds: u64, poll: impl Fn() -> F + Send + 'static) -> Self
    where
        F: Future<Output = Option<String>> + Send,
    {
        let (tx, latest) = watch::channel(None);
        tokio::spawn(async move {
            loop {
                let sample = tokio::time::timeout(Duration::from_secs(seconds), poll())
                    .await
                    .ok()
                    .flatten();
                if tx.send(sample.map(|s| (Instant::now(), s))).is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        Self { name, latest }
    }

    fn append(&self, body: &mut String) {
        let snapshot = self.latest.borrow();
        let fresh = snapshot
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(40));
        let metric = format!("tiinno_pulse_{}_up", self.name);
        body.push_str(&format!(
            "# TYPE {metric} gauge\n{metric} {}\n",
            u8::from(fresh.is_some())
        ));
        if let Some((_, text)) = fresh {
            body.push_str(text);
        }
    }
}

fn monitor() -> io::Result<Latest> {
    let mut sample_host = host::sampler()?;
    let (sender, receiver) = watch::channel(None);
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(1));
            let sample = sample_host().map(|body| (Instant::now(), body));
            if sender.send(sample).is_err() {
                break;
            }
        }
    });
    Ok(receiver)
}

pub async fn metrics(
    State(monitors): State<Monitors>,
) -> Result<([(header::HeaderName, &'static str); 1], String), StatusCode> {
    let sample = monitors.host.borrow();
    let Some((at, body)) = sample.as_ref() else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    if at.elapsed() > Duration::from_secs(5) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let mut body = body.clone();
    for collector in &monitors.collectors {
        collector.append(&mut body);
    }
    Ok((
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    ))
}

pub async fn run(
    register: fn(&mut Vec<Collector>) -> io::Result<()>,
    start: impl AsyncFnOnce(Monitors, &mut Servers, &Stopping) -> io::Result<()>,
) -> io::Result<()> {
    // Discard argv[0]. Only literal flags are accepted, never an executable path.
    // nosemgrep: rust.lang.security.args-os.args-os
    let args = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| io::Error::other("Invalid argument"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    #[cfg(target_os = "linux")]
    if matches!(args.as_slice(), [flag] if flag == "--healthcheck") {
        return broker::healthcheck().await;
    }
    #[cfg(target_os = "linux")]
    if !matches!(args.as_slice(), [flag] if flag == "--docker=internal") {
        broker::guard_agent()?;
    }
    let mut collectors = Vec::new();
    match args.as_slice() {
        #[cfg(target_os = "linux")]
        [flag] if flag == "--docker=internal" => return broker::launch(),
        #[cfg(target_os = "linux")]
        [flag] if flag == "--docker=worker" => return broker::run(None).await,
        #[cfg(target_os = "linux")]
        [flag, addr, names] if flag == "--docker=worker" => {
            return broker::run(Some((addr, names))).await;
        }
        #[cfg(target_os = "linux")]
        [flag] if flag == "--docker=receiver" => collectors.push(broker::receiver()?),
        _ => {
            if let Some(engine) = docker::Engine::from_args(&args)? {
                collectors.push(Collector::start("docker", 25, move || engine.snapshot()));
            }
        }
    }
    let network = match setting("PULSE_SERVICE_NETWORK")?.as_deref() {
        None => false,
        Some("1") if setting("PULSE_HOST_MOUNTS")?.as_deref() == Some("1") => true,
        _ => {
            return Err(io::Error::other(
                "Service networking requires mounted Linux host metrics",
            ));
        }
    };
    databases::start(&mut collectors, network)?;
    checks::start(&mut collectors)?;
    register(&mut collectors)?;
    if let Some(path) = setting("PULSE_LOG_FILE")? {
        collectors.push(logs::start(path.into())?);
    }
    #[cfg(target_os = "linux")]
    if !matches!(args.as_slice(),[flag] if flag=="--docker=receiver") {
        loki::start(&mut collectors)?;
    }
    #[cfg(not(target_os = "linux"))]
    if setting("PULSE_LOKI_URL")?.is_some() || setting("PULSE_LOG_CONTAINERS")?.is_some() {
        return Err(io::Error::other("Docker log shipping requires Linux"));
    }
    let listener = TcpListener::bind(if network {
        "0.0.0.0:9817"
    } else {
        "127.0.0.1:9817"
    })
    .await?;
    let monitors = Monitors {
        host: monitor()?,
        collectors,
    };
    let (stop, stopping) = tokio::sync::watch::channel(());
    let mut servers = tokio::task::JoinSet::new();
    start(monitors.clone(), &mut servers, &stopping).await?;
    let app = Router::new()
        .route("/health", get(async || "ok\n"))
        .route("/metrics", get(metrics))
        .with_state(monitors);
    eprintln!(
        "Tiinno Pulse listening on http://{}",
        listener.local_addr()?
    );
    serve(&mut servers, &stopping, listener, app);
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(unix)]
    let terminate = term.recv();
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        result = tokio::signal::ctrl_c() => result?,
        _ = terminate => {},
        _ = servers.join_next() => return Err(io::Error::other("HTTP listener stopped")),
    }
    drop(stop);
    while let Some(result) = servers.join_next().await {
        result??;
    }
    Ok(())
}

pub type Servers = tokio::task::JoinSet<io::Result<()>>;
pub type Stopping = tokio::sync::watch::Receiver<()>;

pub fn serve(servers: &mut Servers, stopping: &Stopping, listener: TcpListener, app: Router) {
    let mut signal = stopping.clone();
    servers.spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = signal.changed().await;
            })
            .await
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_collectors_drop_old_values_and_recover() {
        let (tx, latest) = watch::channel(None);
        let collector = Collector {
            name: "postgres",
            latest,
        };
        let render = || {
            let mut text = String::new();
            collector.append(&mut text);
            text
        };
        let down = "# TYPE tiinno_pulse_postgres_up gauge\ntiinno_pulse_postgres_up 0\n";
        assert_eq!(render(), down);
        tx.send(Some((
            Instant::now() - Duration::from_secs(41),
            "old".into(),
        )))
        .unwrap();
        assert_eq!(render(), down);
        tx.send(Some((Instant::now(), "sample 1\n".into())))
            .unwrap();
        assert!(render().ends_with("postgres_up 1\nsample 1\n"));
        tx.send(None).unwrap();
        assert_eq!(render(), down);
    }
    #[tokio::test]
    async fn refuses_missing_and_stale_samples() {
        let (tx, rx) = watch::channel(None);
        assert_eq!(
            metrics(State(Monitors {
                host: rx.clone(),
                collectors: vec![]
            }))
            .await
            .unwrap_err(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        tx.send(Some((
            Instant::now() - Duration::from_secs(6),
            String::new(),
        )))
        .unwrap();
        assert_eq!(
            metrics(State(Monitors {
                host: rx,
                collectors: vec![]
            }))
            .await
            .unwrap_err(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
