//! Live Wayland integration tests.
//!
//! These are opt-in because they create a real layer-shell surface on the
//! current compositor. Run them from a graphical session with:
//!
//! ```text
//! OSD_LIVE_TESTS=1 cargo test --test live -- --test-threads=1
//! ```
//!
//! Each test uses its own temporary `XDG_RUNTIME_DIR` so it can never talk to
//! the user's real OSD instance, while `WAYLAND_DISPLAY` is passed as an
//! absolute socket path.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = format!(
            "osd-live-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct LiveEnv {
    runtime: PathBuf,
    display: PathBuf,
    home: PathBuf,
}

fn live_env(label: &str) -> Option<(TempDir, LiveEnv)> {
    if std::env::var_os("OSD_LIVE_TESTS").is_none() {
        eprintln!("skipping live test `{label}` (set OSD_LIVE_TESTS=1 to enable)");
        return None;
    }
    let display = std::env::var_os("WAYLAND_DISPLAY")?;
    let display = PathBuf::from(display);
    let display = if display.is_absolute() {
        display
    } else {
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(display)
    };
    if !display.exists() {
        eprintln!("skipping live test `{label}`: Wayland socket does not exist");
        return None;
    }

    let temp = TempDir::new(label);
    let runtime = temp.path().join("runtime");
    let home = temp.path().join("home");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let env = LiveEnv {
        runtime,
        display,
        home,
    };
    Some((temp, env))
}

fn write_config(env: &LiveEnv, timer_ms: u64) -> PathBuf {
    let path = env.home.join("config.yaml");
    std::fs::write(
        &path,
        format!("timer:\n  duration_ms: {timer_ms}\nanimation:\n  kind: none\n  duration_ms: 0\n"),
    )
    .unwrap();
    path
}

fn socket_path(env: &LiveEnv) -> PathBuf {
    env.runtime.join("osd").join("osd.sock")
}

fn base_command(env: &LiveEnv, config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_osd"));
    command
        .env("XDG_RUNTIME_DIR", &env.runtime)
        .env("WAYLAND_DISPLAY", &env.display)
        .env("HOME", &env.home)
        // Keep the piped stderr quiet: debug builds log at `debug` by default.
        .env("RUST_LOG", "error")
        .env_remove("WAYLAND_SOCKET")
        // Keep the OSD hermetic: never read the user's real `config.ui`.
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .arg("--config")
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn spawn_server(env: &LiveEnv, config: &Path) -> ChildGuard {
    let child = base_command(env, config)
        .args(["keyboard-layout", "BR", "Português (Brasil)"])
        .spawn()
        .expect("spawn osd");
    ChildGuard::new(child)
}

fn send_update(
    env: &LiveEnv,
    config: &Path,
    acronym: &str,
    name: &str,
) -> std::process::ExitStatus {
    base_command(env, config)
        .args(["keyboard-layout", acronym, name])
        .status()
        .expect("run osd client")
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn server_is_listening(env: &LiveEnv) -> bool {
    std::os::unix::net::UnixStream::connect(socket_path(env)).is_ok()
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => return Some(status),
            None if Instant::now() >= deadline => return None,
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn osd_layer_count() -> Option<usize> {
    let output = Command::new("niri").args(["msg", "layers"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(text.matches("Namespace: \"osd\"").count())
}

#[test]
fn singleton_resets_timer_and_cleans_up() {
    let Some((_temp, env)) = live_env("singleton") else {
        return;
    };
    let config = write_config(&env, 900);
    let mut server = spawn_server(&env, &config);

    assert!(
        wait_until(Duration::from_secs(3), || server_is_listening(&env)),
        "server did not start listening"
    );
    let mode = std::fs::metadata(socket_path(&env))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "socket must be private");

    std::thread::sleep(Duration::from_millis(500));
    assert!(
        server.child_mut().try_wait().unwrap().is_none(),
        "server exited before its timer"
    );

    let status = send_update(&env, &config, "US", "English (US)");
    assert!(status.success(), "second update failed: {status:?}");
    assert!(
        server.child_mut().try_wait().unwrap().is_none(),
        "update should be delivered to the running server"
    );

    std::thread::sleep(Duration::from_millis(500));
    assert!(
        server.child_mut().try_wait().unwrap().is_none(),
        "the timer should have been reset by the update"
    );

    let status = wait_for_exit(server.child_mut(), Duration::from_secs(4));
    assert_eq!(status.and_then(|s| s.code()), Some(0), "server exit");
    assert!(
        wait_until(Duration::from_secs(2), || !socket_path(&env).exists()),
        "socket was not removed on exit"
    );
}

#[test]
fn stale_socket_is_recovered() {
    let Some((_temp, env)) = live_env("stale") else {
        return;
    };
    std::fs::create_dir_all(env.runtime.join("osd")).unwrap();
    // Bind and drop without unlinking, simulating a killed server.
    let stale = std::os::unix::net::UnixListener::bind(socket_path(&env)).unwrap();
    drop(stale);
    assert!(socket_path(&env).exists());

    let config = write_config(&env, 400);
    let mut server = spawn_server(&env, &config);
    assert!(
        wait_until(Duration::from_secs(3), || server_is_listening(&env)),
        "server did not replace the stale socket"
    );
    let status = send_update(&env, &config, "DE", "German");
    assert!(status.success());
    assert_eq!(
        wait_for_exit(server.child_mut(), Duration::from_secs(4)).and_then(|s| s.code()),
        Some(0)
    );
}

#[test]
fn concurrent_updates_keep_one_surface() {
    let Some((_temp, env)) = live_env("concurrent") else {
        return;
    };
    let config = write_config(&env, 2500);
    let mut server = spawn_server(&env, &config);
    assert!(wait_until(Duration::from_secs(3), || server_is_listening(
        &env
    )));

    let mut clients = Vec::new();
    for index in 0..24 {
        let acronym = format!("L{index}");
        let name = format!("Layout number {index}");
        let child = base_command(&env, &config)
            .args(["keyboard-layout", &acronym, &name])
            .spawn()
            .expect("spawn client");
        clients.push(child);
    }
    for (index, mut client) in clients.into_iter().enumerate() {
        let status = client.wait().expect("wait client");
        assert!(status.success(), "client {index} failed: {status:?}");
    }

    assert!(
        server.child_mut().try_wait().unwrap().is_none(),
        "server should still be running"
    );
    if let Some(count) = osd_layer_count() {
        assert_eq!(count, 1, "expected exactly one osd layer surface");
    }

    assert_eq!(
        wait_for_exit(server.child_mut(), Duration::from_secs(6)).and_then(|s| s.code()),
        Some(0)
    );
    assert!(
        wait_until(Duration::from_secs(2), || !socket_path(&env).exists()),
        "socket was not removed on exit"
    );
}

/// Heavier manual stress test: 200 sequential updates while one surface is
/// alive. Run with:
/// `OSD_LIVE_TESTS=1 cargo test --test live stress_200 -- --ignored --test-threads=1`
#[test]
#[ignore]
fn stress_200_rapid_updates() {
    let Some((_temp, env)) = live_env("stress") else {
        return;
    };
    let config = write_config(&env, 2500);
    let mut server = spawn_server(&env, &config);
    assert!(wait_until(Duration::from_secs(3), || server_is_listening(
        &env
    )));

    let started = Instant::now();
    for index in 0..200 {
        let status = send_update(
            &env,
            &config,
            &format!("S{index}"),
            &format!("Stress layout number {index}"),
        );
        assert!(status.success(), "update {index} failed: {status:?}");
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(10),
        "200 updates took {elapsed:?}"
    );
    assert!(
        server.child_mut().try_wait().unwrap().is_none(),
        "server exited during the burst"
    );
    if let Some(count) = osd_layer_count() {
        assert_eq!(count, 1, "expected exactly one osd layer surface");
    }
    assert_eq!(
        wait_for_exit(server.child_mut(), Duration::from_secs(6)).and_then(|s| s.code()),
        Some(0)
    );
}
