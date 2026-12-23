use std::process::Command;

#[test]
fn invalid_urls_fail_before_startup_and_never_echo_credentials() {
    for (key, value) in [
        (
            "PULSE_POSTGRES_URL",
            "postgres://monitor:secret%40marker@localhost/db?sslmode=require",
        ),
        (
            "PULSE_POSTGRES_URL",
            "postgres://monitor:secret%40marker@localhost:99999/db",
        ),
        (
            "PULSE_REDIS_URL",
            "rediss://monitor:secret%40marker@localhost/0",
        ),
        (
            "PULSE_REDIS_URL",
            "redis://monitor:secret%40marker@localhost/2",
        ),
        ("PULSE_REDIS_URL", ""),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tiinno-pulse"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("PULSE_") {
                cmd.env_remove(name);
            }
        }
        let output = cmd
            .env(key, value)
            .env(
                "PULSE_PG_PORT",
                if key == "PULSE_POSTGRES_URL" {
                    "bad"
                } else {
                    "5432"
                },
            )
            .env("PULSE_REDIS_PORT", "bad")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(key));
        assert!(
            !stderr.contains("secret") && !stderr.contains("marker") && !stderr.contains("://")
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn argv_zero_is_ignored_and_non_utf8_arguments_are_rejected() {
    use std::os::unix::{ffi::OsStrExt, process::CommandExt};
    let output = Command::new(env!("CARGO_BIN_EXE_tiinno-pulse"))
        .arg0("--docker=worker")
        .arg(std::ffi::OsStr::from_bytes(&[0xff]))
        .env_clear()
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("Invalid argument")
    );
}
