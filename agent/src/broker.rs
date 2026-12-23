//! Linux container mode. Only the worker can reach the Engine. Its stdout
//! feeds the agent's stdin. No command channel runs in the other direction.
use crate::{Collector, docker::Engine};
use std::{
    fs,
    io::{self, BufRead, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        process::CommandExt,
    },
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio::{sync::watch, time::timeout};

const AGENT: u32 = 65534;
const WORKER: u32 = 65532;
pub(crate) const SOCKET: &str = "/run/pulse-engine/docker.sock";
const FRAME_LIMIT: u64 = 16 * 1024 * 1024;

const SELF: &str = "/proc/self/exe";

pub fn guard_agent() -> io::Result<()> {
    if fs::metadata("/proc/self")?.uid() == 0
        && (std::path::Path::new("/run/pulse-engine").exists()
            || std::env::var_os("PULSE_HOST_MOUNTS").is_some())
    {
        return Err(io::Error::other(
            "Container agent must drop root privileges",
        ));
    }
    Ok(())
}

pub async fn healthcheck() -> io::Result<()> {
    if fs::metadata("/proc/self")?.uid() == 0 {
        return Err(Command::new(SELF)
            .arg("--healthcheck")
            .env_clear()
            .gid(AGENT)
            .uid(AGENT)
            .exec());
    }
    match timeout(
        Duration::from_secs(3),
        crate::checks::status_code(9817, "/health".into()),
    )
    .await
    {
        Ok(Some(hyper::StatusCode::OK)) => Ok(()),
        _ => Err(io::Error::other("Agent is unhealthy")),
    }
}

fn socket_gid() -> io::Result<u32> {
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    let socket = fs::symlink_metadata(SOCKET)?;
    if crate::read_only_mount(&mounts, SOCKET).is_none()
        || !socket.file_type().is_socket()
        || socket.mode() & 0o002 != 0
        || socket.uid() == AGENT
        || socket.gid() == AGENT
    {
        return Err(io::Error::other("Unsafe Docker socket permissions"));
    }
    Ok(socket.gid())
}

pub fn launch() -> io::Result<()> {
    let gid = socket_gid()?;
    let dir = fs::symlink_metadata("/run/pulse-engine")?;
    if !dir.is_dir() || dir.uid() != WORKER || dir.gid() != 0 || dir.mode() & 0o7777 != 0o710 {
        return Err(io::Error::other("Docker socket directory is not isolated"));
    }
    // exec resets the address space. Only the agent keeps the original environment.
    let mut command = Command::new(SELF);
    command.arg("--docker=worker");
    if let Some((addr, selection)) = crate::loki::config()? {
        command.arg(addr).arg(selection);
    }
    let mut worker = command
        .env_clear()
        .gid(gid)
        .uid(WORKER)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let error = Command::new(SELF)
        .arg("--docker=receiver")
        .gid(AGENT)
        .uid(AGENT)
        .stdin(worker.stdout.take().unwrap())
        .exec();
    Err(error)
}

fn check_identity(uid: u32, gid: u32) -> io::Result<()> {
    let status = fs::read_to_string("/proc/self/status")?;
    let field = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
    };
    let matches_id = |key, id: u32| {
        field(key).is_some_and(|s| s.split_whitespace().eq([id.to_string().as_str(); 4]))
    };
    if !matches_id("Uid:", uid)
        || !matches_id("Gid:", gid)
        || field("Groups:") != Some("")
        || field("NoNewPrivs:") != Some("1")
        || ["CapEff:", "CapPrm:", "CapAmb:", "CapInh:"]
            .iter()
            .any(|key| field(key) != Some("0000000000000000"))
    {
        return Err(io::Error::other("Docker broker privilege check failed"));
    }
    Ok(())
}

pub async fn run(log_config: Option<(&str, &str)>) -> io::Result<()> {
    check_identity(WORKER, socket_gid()?)?;
    if std::env::vars_os().next().is_some() {
        return Err(io::Error::other(
            "Docker worker requires an empty environment",
        ));
    }
    let logs = log_config
        .map(|(addr, selection)| crate::loki::internal(addr, selection))
        .transpose()?;
    let engine = Engine::broker();
    loop {
        let mut snapshot = timeout(Duration::from_secs(25), engine.snapshot())
            .await
            .ok()
            .flatten();
        {
            if let (Some(logs), Some(text)) = (&logs, &mut snapshot) {
                logs.append(text);
            }
            let mut output = io::stdout().lock();
            serde_json::to_writer(&mut output, &snapshot)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

fn read_snapshot(input: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut frame = Vec::new();
    input.take(FRAME_LIMIT).read_until(b'\n', &mut frame)?;
    if frame.last() != Some(&b'\n') {
        return Err(io::Error::other("Missing or incomplete Docker snapshot"));
    }
    Ok(serde_json::from_slice(&frame)?)
}

pub fn receiver() -> io::Result<Collector> {
    check_identity(AGENT, AGENT)?;
    if fs::metadata("/var/run/docker.sock").is_ok()
        || !matches!(fs::metadata(SOCKET), Err(e) if e.kind() == io::ErrorKind::PermissionDenied)
        || !fs::metadata("/proc/self/fd/0")?.file_type().is_fifo()
    {
        return Err(io::Error::other(
            "Expected isolated Docker socket and metrics pipe",
        ));
    }
    let (tx, latest) = watch::channel(None);
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(snapshot) = read_snapshot(&mut input) {
            if tx
                .send(snapshot.map(|body| (Instant::now(), body)))
                .is_err()
            {
                return;
            }
        }
        eprintln!("Docker broker disconnected");
        std::process::exit(1);
    });
    Ok(Collector {
        name: "docker",
        latest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_preserve_newlines_and_fail_closed() {
        let mut data = &b"\"metric 1\\n\"\nnull\n\"partial\""[..];
        assert_eq!(
            read_snapshot(&mut data).unwrap().as_deref(),
            Some("metric 1\n")
        );
        assert_eq!(read_snapshot(&mut data).unwrap(), None);
        assert!(read_snapshot(&mut data).is_err());
        assert!(read_snapshot(&mut &b"GET / HTTP/1.1\n"[..]).is_err());
    }
}
