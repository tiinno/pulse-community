use sysinfo::System;

#[cfg(windows)]
const DISK: &str = ".";
#[cfg(not(windows))]
const DISK: &str = "/";

struct Capacity {
    total: u64,
    available: u64,
}

impl Capacity {
    fn valid(&self) -> bool {
        self.total > 0 && self.available <= self.total
    }
}

#[cfg(target_os = "linux")]
mod mounted;

pub fn sampler() -> std::io::Result<Box<dyn FnMut() -> Option<String> + Send>> {
    match crate::setting("PULSE_HOST_MOUNTS")?.as_deref() {
        None => {}
        #[cfg(target_os = "linux")]
        Some("1") => return mounted::sampler(),
        _ => {
            return Err(std::io::Error::other(
                "PULSE_HOST_MOUNTS requires Linux and value 1",
            ));
        }
    }
    let mut system = System::new().map_err(std::io::Error::other)?;
    system.refresh_cpu_usage();
    Ok(Box::new(move || collect(&mut system)))
}
fn collect(system: &mut System) -> Option<String> {
    system.refresh_cpu_usage();
    system.refresh_memory();
    let disk = fs2::statvfs(DISK).ok()?;
    if system.cpus().is_empty() {
        return None;
    }
    render(
        system.global_cpu_usage(),
        Capacity {
            total: system.total_memory(),
            available: system.available_memory(),
        },
        Capacity {
            total: disk.total_space(),
            available: disk.available_space(),
        },
    )
}

fn render(cpu_percent: f32, memory: Capacity, disk: Capacity) -> Option<String> {
    if !(0.0..=100.0).contains(&cpu_percent) || !memory.valid() || !disk.valid() {
        return None;
    }
    let mut body = String::new();
    for (name, value) in [
        ("cpu_usage_ratio", (cpu_percent / 100.0).to_string()),
        ("memory_total_bytes", memory.total.to_string()),
        ("memory_available_bytes", memory.available.to_string()),
        ("disk_total_bytes", disk.total.to_string()),
        ("disk_available_bytes", disk.available.to_string()),
    ] {
        body.push_str(&format!(
            "# TYPE tiinno_pulse_{name} gauge\ntiinno_pulse_{name} {value}\n"
        ));
    }
    #[cfg(target_os = "linux")]
    if std::env::var_os("PULSE_SERVICE_NETWORK").is_none()
        && let Ok(devices) = std::fs::read_to_string("/proc/net/dev")
    {
        append_network(&mut body, &devices);
    }
    Some(body)
}

// Read counters only in the host namespace. Skip malformed rows independently.
#[cfg(target_os = "linux")]
fn append_network(body: &mut String, devices: &str) {
    for line in devices.lines().skip(2) {
        let Some((name, counters)) = line.rsplit_once(':') else {
            continue;
        };
        let mut fields = counters.split_ascii_whitespace();
        let Some(rx) = fields.next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let Some(tx) = fields.nth(7).and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let device = crate::escape(name.trim());
        for (direction, bytes) in [("receive", rx), ("transmit", tx)] {
            body.push_str(&format!(
                r#"tiinno_pulse_network_{direction}_bytes_total{{device="{device}"}} {bytes}
"#
            ));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn network_columns_are_bytes_not_packets() {
    let mut body = String::new();
    append_network(
        &mut body,
        "header\nheader\n bad: x\n eth0: 101 2 3 4 5 6 7 8 202 10",
    );
    assert_eq!(body.lines().count(), 2);
    assert!(body.contains("receive_bytes_total{device=\"eth0\"} 101"));
    assert!(body.contains("transmit_bytes_total{device=\"eth0\"} 202"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capacity() -> Capacity {
        Capacity {
            total: 100,
            available: 40,
        }
    }

    #[test]
    fn reports_ratio_and_bytes() {
        let body = render(
            25.0,
            capacity(),
            Capacity {
                total: 200,
                available: 0,
            },
        )
        .unwrap();
        assert_eq!(body.matches(" gauge\n").count(), 5);
        assert!(body.contains("tiinno_pulse_cpu_usage_ratio 0.25\n"));
        assert!(body.contains("tiinno_pulse_memory_available_bytes 40\n"));
        assert!(body.contains("tiinno_pulse_disk_available_bytes 0\n"));
    }

    #[test]
    fn rejects_invalid_samples() {
        assert!(render(f32::NAN, capacity(), capacity()).is_none());
        assert!(
            render(
                0.0,
                Capacity {
                    total: 2,
                    available: 3
                },
                capacity()
            )
            .is_none()
        );
        assert!(
            render(
                0.0,
                capacity(),
                Capacity {
                    total: 0,
                    available: 0
                }
            )
            .is_none()
        );
    }
}
