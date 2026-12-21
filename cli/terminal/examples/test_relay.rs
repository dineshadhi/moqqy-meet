//! A MoQ relay on this machine, for trying calls and for the tests: the
//! moqqy crate's relay on one UDP port, over WebTransport, with a throwaway
//! certificate whose CA it writes to a file.
//!
//!   cargo run --example test_relay -- 127.0.0.1:4443 relay-ca.pem [seconds] [leaf.pem]
//!
//! Then join with --relay https://localhost:4443/ --relay-ca relay-ca.pem.
//! A browser can use it too, trusting the leaf certificate's key with
//! Chrome's --ignore-certificate-errors-spki-list (e2e/terminal.mjs).

use moqqy::io::{Server, ServerOptions};
use moqqy::relay::Relay;
use moqqy::session::SessionEvent;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let listen = args.next().unwrap_or_else(|| "127.0.0.1:4443".into());
    let ca_path = args.next().unwrap_or_else(|| "relay-ca.pem".into());
    let seconds: Option<u64> = args.next().and_then(|s| s.parse().ok()).filter(|s| *s > 0);
    let leaf_path = args.next();

    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "moqqy-meet test relay CA");
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into()]).unwrap();
    params.distinguished_name.push(DnType::CommonName, "localhost");
    let leaf = params.signed_by(&key, &ca).unwrap();
    let options = ServerOptions::new(
        vec![leaf.der().clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    );
    let mut server = Server::bind(listen.parse().expect("an addr:port"), options).expect("bind");
    // Write the CA only once the port is open, so a waiting test can start.
    if let Some(path) = &leaf_path {
        std::fs::write(path, leaf.pem()).expect("write the certificate");
    }
    std::fs::write(&ca_path, ca.pem()).expect("write the CA");
    eprintln!("test relay on {} (CA in {ca_path})", server.local_addr().unwrap());

    let mut relay = Relay::new();
    let stop_at = seconds.map(|s| Instant::now() + Duration::from_secs(s));
    while stop_at.is_none_or(|t| Instant::now() < t) {
        let Ok(polled) = server.poll(Duration::from_millis(50)) else {
            break;
        };
        if let Some((id, event)) = polled {
            if !relay.handle(&mut server, id, &event) {
                if let SessionEvent::Requested { .. } = event {
                    if let Some((s, ep)) = server.session(id) {
                        s.accept(ep).ok();
                    }
                }
            }
        }
        while relay.poll_event().is_some() {}
        server.flush().ok();
    }
    server.shutdown(0, "relay stopping").ok();
}
