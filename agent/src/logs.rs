use crate::{Collector, setting};
use same_file::Handle;
use std::{
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

pub fn start(path: PathBuf) -> io::Result<Collector> {
    let include = match setting("PULSE_LOG_INCLUDE_MESSAGE")?.as_deref() {
        None | Some("0") => false,
        Some("1") => true,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid PULSE_LOG_INCLUDE_MESSAGE",
            ));
        }
    };
    let (tx, latest) = watch::channel(None);
    thread::spawn(move || {
        let mut tail = Tail::default();
        loop {
            let sample = tail
                .poll(&path, include, &mut io::stdout())
                .ok()
                .map(|text| (Instant::now(), text));
            if tx.send(sample).is_err() {
                break;
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    Ok(Collector {
        name: "log",
        latest,
    })
}

#[derive(Default)]
struct Tail {
    file: Option<Handle>,
    offset: u64,
    pending: Vec<u8>,
    lines: u64,
    dropped: u64,
}

impl Tail {
    fn poll(&mut self, path: &Path, include: bool, out: &mut impl Write) -> io::Result<String> {
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::other("Expected a regular log file"));
        }
        let mut current = Handle::from_file(crate::open_regular(path)?)?;
        let len = current.as_file().metadata()?.len();
        if self.file.is_none() {
            self.offset = len;
        } else if self.file.as_ref() != Some(&current) || len < self.offset {
            self.offset = 0;
            self.pending.clear();
        }
        let file = current.as_file_mut();
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = vec![0; 65536];
        let count = file.read(&mut buf)?;
        self.file = Some(current);
        self.offset += count as u64;
        self.consume(&buf[..count], include, out)?;
        Ok(format!(
            "# TYPE tiinno_pulse_log_lines_total counter\ntiinno_pulse_log_lines_total {}\n\
            # TYPE tiinno_pulse_log_dropped_lines_total counter\ntiinno_pulse_log_dropped_lines_total {}\n",
            self.lines, self.dropped
        ))
    }

    fn consume(&mut self, bytes: &[u8], include: bool, out: &mut impl Write) -> io::Result<()> {
        const MAX: usize = 8192;
        for &byte in bytes {
            if byte != b'\n' {
                if self.pending.len() <= MAX {
                    self.pending.push(byte);
                }
                continue;
            }
            let line = std::mem::take(&mut self.pending);
            if line.len() > MAX {
                self.dropped += 1;
                continue;
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches('\r');
            let level = match text.split([' ', ':', '[', ']']).find(|s| !s.is_empty()) {
                Some("ERROR" | "FATAL") => "error",
                Some("WARN" | "WARNING") => "warn",
                Some("INFO") => "info",
                Some("DEBUG") => "debug",
                _ => "unknown",
            };
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let mut event =
                serde_json::json!({"timestamp_ms":now,"level":level,"bytes":text.len()});
            if include {
                event["message"] = text.into();
            }
            writeln!(out, "{event}")?;
            self.lines += 1;
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "linux")]
    fn refuses_links_and_non_regular_files_at_open() {
        assert!(crate::open_regular("/proc/self/exe").is_err());
        assert!(crate::open_regular("/dev/null").is_err());
    }

    #[test]
    fn partial_and_long_lines_cannot_leak_messages() {
        let mut tail = Tail::default();
        let mut out = Vec::new();
        tail.consume(b"ERROR private", false, &mut out).unwrap();
        assert!(out.is_empty());
        tail.consume(b"\r\n", false, &mut out).unwrap();
        let event: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(event["level"], "error");
        assert!(event.get("message").is_none());
        out.clear();
        tail.consume(&[b'x'; 9000], true, &mut out).unwrap();
        tail.consume(b"\nINFO ok\n", true, &mut out).unwrap();
        assert_eq!(tail.dropped, 1);
        assert_eq!(tail.lines, 2);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out).unwrap()["message"],
            "INFO ok"
        );
    }
}
