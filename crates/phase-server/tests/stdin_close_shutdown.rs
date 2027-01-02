use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().expect("read ephemeral port").port()
}

fn health_ok(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = String::new();
    stream.read_to_string(&mut response).is_ok() && response.ends_with("\r\n\r\nok")
}

fn wait_for_health(child: &mut Child, port: u16) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("poll server") {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            panic!("phase-server exited before becoming healthy ({status}): {stderr}");
        }
        if health_ok(port) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    panic!("phase-server did not answer /health within 20s");
}

#[test]
fn exit_on_stdin_close_exits_when_all_standard_streams_are_dead_pipes() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json");
    let temp = tempfile::tempdir().expect("create temp data dir");
    let fixture_dir = temp.path().join("mtgjson");
    std::fs::create_dir_all(&fixture_dir).expect("create fixture dir");
    std::fs::copy(&fixture, fixture_dir.join("test_fixture.json"))
        .unwrap_or_else(|error| panic!("copy fixture {}: {error}", fixture.display()));

    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_phase-server"))
        .args([
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--data-dir",
            temp.path().to_str().expect("utf-8 temp path"),
            "--games-db",
            temp.path()
                .join("games.db")
                .to_str()
                .expect("utf-8 db path"),
            "--exit-on-stdin-close",
            "--no-data-download",
        ])
        .env("PHASE_DEV_FIXTURE", "1")
        .env_remove("PHASE_LOG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn phase-server");

    wait_for_health(&mut child, port);

    // Closing our ends simulates the parent process dying: the server reads
    // EOF on stdin and sees a broken pipe if it writes to stdout or stderr.
    drop(child.stdin.take());
    drop(child.stdout.take());
    drop(child.stderr.take());

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll server") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("phase-server did not exit after stdin closed and its output pipes were closed");
        }
        thread::sleep(Duration::from_millis(50));
    };
    assert!(
        status.success(),
        "phase-server must shut down cleanly, not exit via panic: {status}"
    );
}
