//! Calls between two terminals, end to end: the meet library's room
//! server (tests/meet-server.mjs, in Node) and the moqqy crate's relay
//! (examples/test_relay.rs) on this machine, and two `moqqy-meet` clients
//! with test devices. Skipped when Node is missing.

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Kill(Vec<Child>);

impl Drop for Kill {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_moqqy-meet"))
}

fn example(name: &str) -> PathBuf {
    bin().parent().unwrap().join("examples").join(name)
}

fn have_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A relay and a meet server; returns the server's address and the relay's CA.
fn setup(dir: &std::path::Path, kill: &mut Kill) -> (String, PathBuf) {
    let port = free_port();
    let ca = dir.join("ca.pem");
    kill.0.push(
        Command::new(example("test_relay"))
            .args([format!("127.0.0.1:{port}"), ca.display().to_string(), "120".into()])
            .stderr(Stdio::null())
            .spawn()
            .expect("the test relay (cargo test builds it as an example)"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ca.exists() {
        assert!(Instant::now() < deadline, "the relay did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/meet-server.mjs");
    let mut server = Command::new("node")
        .args([
            script.display().to_string(),
            "0".into(),
            format!("https://localhost:{port}/"),
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    kill.0.push(server);
    let server_port: u16 = first
        .trim()
        .strip_prefix("listening ")
        .expect("the meet server's port")
        .parse()
        .unwrap();
    (format!("http://127.0.0.1:{server_port}"), ca)
}

fn client(server: &str, ca: &PathBuf, args: &[&str]) -> Child {
    Command::new(bin())
        .args(args)
        .args(["--server", server, "--test-devices", "--no-ui", "--relay-ca"])
        .arg(ca)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn events(child: Child) -> Vec<Value> {
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[test]
fn two_terminals_see_hear_and_chat() {
    if !have_node() {
        eprintln!("skipped: no node");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut kill = Kill(Vec::new());
    let (server, ca) = setup(dir.path(), &mut kill);

    // Ada starts the call sending 1080p, and Bo joins by its link sending
    // the default, 480p.
    let mut ada = client(
        &server,
        &ca,
        &[
            "new",
            "--name",
            "Ada",
            "--seconds",
            "14",
            "--say",
            "hello from Ada",
            "--resolution",
            "1080",
        ],
    );
    let mut line = String::new();
    let mut ada_out = BufReader::new(ada.stdout.take().unwrap());
    ada_out.read_line(&mut line).unwrap();
    let created: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(created["event"], "created");
    let link = created["link"].as_str().unwrap().to_string();
    assert!(link.starts_with(&format!("{server}/join/")));
    std::thread::sleep(Duration::from_millis(500));
    let bo = client(
        &server,
        &ca,
        &[
            "join",
            &link,
            "--name",
            "Bo",
            "--seconds",
            "10",
            "--say",
            "hello from Bo",
        ],
    );
    let bo = events(bo);
    let ada_rest: Vec<Value> = ada_out
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect();
    let _ = ada.wait();

    let summary = bo.iter().find(|e| e["event"] == "summary").expect("Bo's summary");
    let people = summary["people"].as_array().unwrap();
    let ada_seen = people.iter().find(|p| p["name"] == "Ada").expect("Bo sees Ada");
    assert_eq!(ada_seen["video"], true, "Bo decodes Ada's video: {summary}");
    assert_eq!(ada_seen["codec"], "vp8");
    assert_eq!(ada_seen["heard"], true, "Bo hears Ada: {summary}");
    let chat: Vec<&str> = summary["chat"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(chat.contains(&"Ada: hello from Ada"), "{chat:?}");
    assert!(chat.contains(&"Bo: hello from Bo"), "{chat:?}");
    assert!(summary["sent"].as_u64().unwrap() > 50, "Bo sent video: {summary}");
    let size_of = |events: &[Value], name: &str| {
        events
            .iter()
            .filter(|e| e["event"] == "person" && e["name"] == name)
            .filter_map(|e| e["size"].as_array().cloned())
            .next_back()
    };
    assert_eq!(
        size_of(&bo, "Ada"),
        Some(vec![1920.into(), 1080.into()]),
        "Ada's 1080p reaches Bo"
    );
    assert_eq!(
        size_of(&ada_rest, "Bo"),
        Some(vec![854.into(), 480.into()]),
        "Bo's 480p reaches Ada"
    );

    // The stats view's numbers: the relay connection, what Bo sends and
    // what arrives from Ada.
    let stats = &summary["stats"];
    let relay = &stats["relay"];
    assert_eq!(relay["transport"], "WebTransport", "{stats}");
    assert!(
        relay["software"].as_str().is_some_and(|s| s.starts_with("moqqy")),
        "{stats}"
    );
    assert!(relay["rtt_ms"].is_u64(), "{stats}");
    assert!(relay["sent_packets"].as_u64().unwrap() > 50, "{stats}");
    assert!(relay["connected_ms"].as_u64().unwrap() > 1000, "{stats}");
    assert_eq!(relay["reconnects"], 0, "{stats}");
    assert!(relay["location"].is_null(), "a local relay has no data center: {stats}");
    let sent = &stats["send"]["video"];
    assert_eq!(sent["codec"], "vp8", "{stats}");
    assert!(
        sent["fps"].as_f64().unwrap() > 5.0 && sent["bitrate"].as_f64().unwrap() > 10_000.0,
        "{stats}"
    );
    assert!(
        stats["send"]["audio"]["bitrate"].as_f64().unwrap() > 10_000.0,
        "{stats}"
    );
    let from_ada = stats["receive"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Ada")
        .expect("stats for Ada");
    let video = &from_ada["video"];
    assert!(video["fps"].as_f64().unwrap() > 5.0, "{stats}");
    assert!(video["bitrate"].as_f64().unwrap() > 10_000.0, "{stats}");
    assert!(video["width"].as_u64().unwrap() > 0, "{stats}");
    assert!(
        video["delay_ms"].as_i64().unwrap() < 5000,
        "same machine, same clock: {stats}"
    );
    assert!(from_ada["audio"]["frames"].as_u64().unwrap() > 50, "{stats}");

    // Ada saw Bo, with pictures, while he was there.
    assert!(
        ada_rest
            .iter()
            .any(|e| e["event"] == "person" && e["name"] == "Bo" && e["video"] == true),
        "Ada never saw Bo's video: {ada_rest:?}"
    );
}

#[test]
fn a_call_that_does_not_exist_ends_at_once() {
    if !have_node() {
        eprintln!("skipped: no node");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut kill = Kill(Vec::new());
    let (server, ca) = setup(dir.path(), &mut kill);
    let out = events(client(&server, &ca, &["join", "abc-def-ghj", "--seconds", "10"]));
    let ended = out.iter().find(|e| e["event"] == "ended").expect("an end");
    assert_eq!(ended["reason"], "not-found");
}

#[test]
fn bad_codes_are_refused() {
    let out = Command::new(bin())
        .args(["join", "not a code", "--no-ui"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not a call code"));
}

/// A secure server (https, so wss for the call's socket) must not stop the
/// client: it once panicked choosing a TLS crypto provider. This server takes
/// the connection and closes it, so the TLS handshake fails and the client
/// carries on retrying until --seconds is up.
#[test]
fn a_secure_server_does_not_stop_the_client() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            drop(stream);
        }
    });
    let out = Command::new(bin())
        .args(["join", &format!("https://127.0.0.1:{port}/join/abc-def-ghj")])
        .args(["--no-ui", "--test-devices", "--seconds", "3", "--name", "T"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "the client panicked: {stderr}");
    assert!(!stderr.contains("CryptoProvider"), "{stderr}");
    assert_ne!(out.status.code(), Some(101), "{stderr}");
}
