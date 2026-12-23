use crate::{Collector, port, setting};
use http_body_util::Empty;
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use std::{io, path::PathBuf, time::Instant};
use tokio::{net::TcpStream, task::JoinSet};

pub fn start(collectors: &mut Vec<Collector>) -> io::Result<()> {
    if let Some(port) = port("PULSE_HEALTH_PORT")? {
        let path = setting("PULSE_HEALTH_PATH")?.unwrap_or_else(|| "/health".into());
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains(['?', '#'])
            || path.parse::<hyper::Uri>().is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid PULSE_HEALTH_PATH",
            ));
        }
        collectors.push(Collector::start("health", 5, move || {
            probe(port, path.clone())
        }));
    }
    if let Some(path) = setting("PULSE_BACKUP_FILE")? {
        let limit = setting("PULSE_BACKUP_MAX_AGE_SECONDS")?
            .unwrap_or_else(|| "86400".into())
            .parse::<std::num::NonZeroU64>()
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid PULSE_BACKUP_MAX_AGE_SECONDS",
                )
            })?;
        collectors.push(Collector::start("backup", 5, move || {
            backup(PathBuf::from(&path), limit.get())
        }));
    }
    Ok(())
}

async fn probe(port: u16, path: String) -> Option<String> {
    let started = Instant::now();
    let status = status_code(port, path).await?;
    let elapsed = started.elapsed().as_secs_f64();
    Some(format!(
        "# TYPE tiinno_pulse_health_status_code gauge\ntiinno_pulse_health_status_code {}\n\
        # TYPE tiinno_pulse_health_success gauge\ntiinno_pulse_health_success {}\n\
        # TYPE tiinno_pulse_health_duration_seconds gauge\ntiinno_pulse_health_duration_seconds {elapsed}\n",
        status.as_u16(),
        u8::from(status.is_success())
    ))
}

pub(crate) async fn status_code(port: u16, path: String) -> Option<hyper::StatusCode> {
    let socket = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .ok()?;
    let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await.ok()?;
    let mut driver = JoinSet::new();
    driver.spawn(connection);
    let request = Request::get(path)
        .header("host", format!("127.0.0.1:{port}"))
        .body(Empty::<Bytes>::new())
        .ok()?;
    Some(client.send_request(request).await.ok()?.status())
}

async fn backup(path: PathBuf, limit: u64) -> Option<String> {
    let metadata = tokio::fs::symlink_metadata(path).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let age = metadata.modified().ok()?.elapsed().ok()?.as_secs();
    let size = metadata.len();
    let fresh = u8::from(size > 0 && age <= limit);
    Some(format!(
        "# TYPE tiinno_pulse_backup_size_bytes gauge\ntiinno_pulse_backup_size_bytes {size}\n\
        # TYPE tiinno_pulse_backup_age_seconds gauge\ntiinno_pulse_backup_age_seconds {age}\n\
        # TYPE tiinno_pulse_backup_fresh gauge\ntiinno_pulse_backup_fresh {fresh}\n"
    ))
}
