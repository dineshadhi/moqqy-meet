//! The numbers behind the `s` key: the relay connection, what you send and
//! what arrives from each person, as running counters with per-second rates.
//! The same numbers the web app shows with its Stats button.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A gap between two pictures longer than this counts as a freeze, as in
/// the web app.
pub const FREEZE_MS: u64 = 600;

/// The MoQ draft the call speaks.
pub const DRAFT: &str = "draft-18";

/// Counters for one track, sent or received, and their rates.
#[derive(Clone, Debug, Default)]
pub struct Track {
    pub codec: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Object bytes sent or received.
    pub bytes: u64,
    /// Frames encoded and sent, or pictures decoded.
    pub frames: u64,
    /// Sent: frames the media connection could not take. Received:
    /// objects not decoded (waiting for a keyframe, or undecodable).
    pub dropped: u64,
    /// Received: objects of a group older than the one playing.
    pub late_groups: u64,
    /// Received: groups that never arrived between two that did.
    pub skipped_groups: u64,
    /// Received: gaps of over FREEZE_MS between pictures.
    pub freezes: u64,
    pub freeze_ms: u64,
    /// Received: capture to decode, by the sender's clock and this one.
    pub delay_ms: Option<i64>,
    /// Received: objects waiting to be decoded.
    pub buffered: usize,
    /// Bits per second, over the last second or so.
    pub bitrate: Option<f64>,
    /// Frames per second, over the last second or so.
    pub fps: Option<f64>,
    last: Option<(Instant, u64, u64)>,
    last_picture: Option<Instant>,
    last_group: Option<u64>,
}

impl Track {
    /// Updates the rates once a second has passed since the last update.
    pub fn tick(&mut self, now: Instant) {
        match self.last {
            Some((at, bytes, frames)) => {
                let secs = now.duration_since(at).as_secs_f64();
                if secs < 0.9 {
                    return;
                }
                self.bitrate = Some(self.bytes.saturating_sub(bytes) as f64 * 8.0 / secs);
                self.fps = Some(self.frames.saturating_sub(frames) as f64 / secs);
                self.last = Some((now, self.bytes, self.frames));
            }
            None => self.last = Some((now, self.bytes, self.frames)),
        }
    }

    /// A picture was decoded: counts it, and a freeze if it came late.
    pub fn picture(&mut self, now: Instant, width: u32, height: u32) {
        self.frames += 1;
        self.width = width;
        self.height = height;
        if let Some(prev) = self.last_picture {
            let gap = now.duration_since(prev);
            if gap > Duration::from_millis(FREEZE_MS) {
                self.freezes += 1;
                self.freeze_ms += gap.as_millis() as u64;
            }
        }
        self.last_picture = Some(now);
    }

    /// An object of group `group` arrived. Returns false if its group is
    /// older than the newest seen (a late group), counting it.
    pub fn object(&mut self, group: u64, bytes: usize) -> bool {
        if self.last_group.is_some_and(|g| group < g) {
            self.late_groups += 1;
            return false;
        }
        if let Some(g) = self.last_group {
            if group > g + 1 {
                self.skipped_groups += group - g - 1;
            }
        }
        self.last_group = Some(group);
        self.bytes += bytes as u64;
        true
    }

    /// Starts afresh, as for a new run of the track.
    pub fn reset(&mut self) {
        *self = Track::default();
    }
}

/// How the relay's data center was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The cf-ray header of the call's own WebTransport connection.
    Connection,
    /// The relay host's /cdn-cgi/trace, a request of its own.
    Trace,
}

/// The Cloudflare data center serving the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub colo: String,
    pub source: Source,
}

impl Location {
    /// "MAA, Chennai", or the code alone.
    pub fn name(&self) -> String {
        match colo_city(&self.colo) {
            Some(city) => format!("{}, {city}", self.colo),
            None => self.colo.clone(),
        }
    }

    pub fn note(&self) -> &'static str {
        match self.source {
            Source::Connection => "named by the relay on the call's own connection",
            Source::Trace => "asked of the relay's host separately from the call",
        }
    }
}

/// The relay connection.
#[derive(Clone, Debug, Default)]
pub struct Net {
    pub relay_host: Option<String>,
    /// "WebTransport" or "QUIC".
    pub transport: Option<&'static str>,
    pub software: Option<String>,
    pub location: Option<Location>,
    pub connected_at: Option<Instant>,
    pub reconnects: u64,
    pub rtt: Option<Duration>,
    pub min_rtt: Option<Duration>,
    pub sent_packets: u64,
    pub lost_packets: u64,
    pub retransmitted_bytes: Option<u64>,
    /// Bytes per second the QUIC stack estimates it can send.
    pub send_rate: Option<u64>,
    /// Bytes the session holds that QUIC has not taken yet.
    pub queued_bytes: usize,
    /// Frames handed to the media connection and not yet written.
    pub queued_frames: usize,
    /// Lost over sent packets since the previous sample.
    pub recent_loss: Option<f64>,
    ever_connected: bool,
}

/// One look at the connection, from the moqqy client.
#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub rtt: Duration,
    pub min_rtt: Option<Duration>,
    pub sent_packets: u64,
    pub lost_packets: u64,
    pub retransmitted_bytes: Option<u64>,
    pub send_rate: Option<u64>,
    pub queued_bytes: usize,
}

impl Net {
    pub fn update(&mut self, s: &Sample) {
        let sent = s.sent_packets.saturating_sub(self.sent_packets);
        let lost = s.lost_packets.saturating_sub(self.lost_packets);
        self.recent_loss = (self.sent_packets > 0 && sent > 0).then(|| lost as f64 / sent as f64);
        self.rtt = Some(s.rtt);
        self.min_rtt = s.min_rtt;
        self.sent_packets = s.sent_packets;
        self.lost_packets = s.lost_packets;
        self.retransmitted_bytes = s.retransmitted_bytes;
        self.send_rate = s.send_rate;
        self.queued_bytes = s.queued_bytes;
    }

    /// A new connection: its counters start at zero.
    pub fn connected(&mut self, now: Instant) {
        if self.ever_connected {
            self.reconnects += 1;
        }
        self.ever_connected = true;
        self.connected_at = Some(now);
        self.sent_packets = 0;
        self.lost_packets = 0;
        self.recent_loss = None;
    }

    pub fn loss(&self) -> Option<f64> {
        (self.sent_packets > 0).then(|| self.lost_packets as f64 / self.sent_packets as f64)
    }
}

/// Cities of Cloudflare data centers, from a copy (colo_cities.js) of the
/// web app's table in public/moqqy/meet/stats.js, so both show the same
/// names.
fn colo_table() -> &'static Vec<(String, String)> {
    static TABLE: OnceLock<Vec<(String, String)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let js = include_str!("colo_cities.js");
        let Some(start) = js.find("COLO_CITIES = Object.freeze({") else {
            return Vec::new();
        };
        let body = &js[start..];
        let body = &body[..body.find("});").unwrap_or(body.len())];
        let mut out = Vec::new();
        let mut rest = body;
        // Entries look like  MAA: "Chennai",
        while let Some(colon) = rest.find(": \"") {
            let code: String = rest[..colon]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_uppercase())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let after = &rest[colon + 3..];
            let Some(end) = after.find('"') else { break };
            if code.len() == 3 {
                out.push((code, after[..end].to_string()));
            }
            rest = &after[end + 1..];
        }
        out
    })
}

pub fn colo_city(code: &str) -> Option<&'static str> {
    colo_table()
        .iter()
        .find(|(c, _)| c == code)
        .map(|(_, city)| city.as_str())
}

/// The data center code at the end of a `cf-ray` value, like `8f1c2d3e-MAA`.
pub fn colo_from_ray(ray: &str) -> Option<String> {
    let code = ray.trim().rsplit('-').next()?;
    (ray.contains('-') && code.len() == 3 && code.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| code.to_ascii_uppercase())
}

/// The `colo=` line of Cloudflare's /cdn-cgi/trace.
pub fn parse_trace(text: &str) -> Option<String> {
    let code = text.lines().find_map(|l| l.strip_prefix("colo="))?.trim();
    (code.len() == 3 && code.chars().all(|c| c.is_ascii_alphabetic())).then(|| code.to_ascii_uppercase())
}

/// The data center named in a WebTransport CONNECT response, if any.
pub fn colo_from_headers(headers: &[(String, String)]) -> Option<String> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("cf-ray"))
        .and_then(|(_, v)| colo_from_ray(v))
}

/// Asks the relay's host for /cdn-cgi/trace: only its origin, never the
/// path that holds the token.
pub async fn trace(relay: &str) -> Option<String> {
    let url = url::Url::parse(relay).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let text = client
        .get(format!("{origin}/cdn-cgi/trace"))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    parse_trace(&text)
}

/// 870 kbps, 1.5 Mbps.
pub fn bitrate(bps: Option<f64>) -> Option<String> {
    let b = bps?;
    Some(if b >= 10_000_000.0 {
        format!("{:.0} Mbps", b / 1e6)
    } else if b >= 1_000_000.0 {
        format!("{:.1} Mbps", b / 1e6)
    } else {
        format!("{:.0} kbps", b / 1e3)
    })
}

/// 1:05 or 1:02:05.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn millis(d: Duration) -> String {
    format!("{} ms", d.as_millis())
}

pub fn bytes(n: usize) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1 << 20) as f64)
    } else if n >= 1024 {
        format!("{} KB", n / 1024)
    } else {
        format!("{n} B")
    }
}

/// The everyday name of a codec string.
pub fn codec_name(codec: &str) -> String {
    if codec.starts_with("avc1") {
        "H.264".into()
    } else if codec.starts_with("vp09") {
        "VP9".into()
    } else if codec == "vp8" {
        "VP8".into()
    } else if codec == "opus" {
        "Opus".into()
    } else {
        codec.into()
    }
}

/// One line for a tile: size, frame rate, bitrate and delay, what is known.
pub fn video_line(t: &Track) -> String {
    let mut parts = Vec::new();
    if t.width > 0 && t.height > 0 {
        parts.push(format!("{}×{}", t.width, t.height));
    }
    if let Some(fps) = t.fps {
        parts.push(format!("{fps:.0} fps"));
    }
    if let Some(b) = bitrate(t.bitrate) {
        parts.push(b);
    }
    if let Some(d) = t.delay_ms {
        // Clocks that disagree can make it look negative.
        parts.push(format!("{} ms", d.max(0)));
    }
    parts.join(" · ")
}

/// The header's line: where the relay is and the round trip to it.
pub fn net_line(n: &Net) -> String {
    let mut parts = Vec::new();
    match (&n.location, &n.relay_host) {
        (Some(l), _) => parts.push(l.name()),
        (None, Some(h)) => parts.push(h.clone()),
        _ => {}
    }
    if let Some(rtt) = n.rtt {
        parts.push(millis(rtt));
    }
    if let Some(loss) = n.recent_loss.filter(|l| *l > 0.0) {
        parts.push(format!("{:.1}% lost", loss * 100.0));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    /// colo_cities.js is a copy of the web app's table; in a checkout of
    /// moqqy-meet the two must match.
    #[test]
    fn colo_table_matches_the_web_app() {
        let web = concat!(env!("CARGO_MANIFEST_DIR"), "/../../public/moqqy/meet/stats.js");
        let Ok(js) = std::fs::read_to_string(web) else {
            return;
        };
        let start = js.find("export const COLO_CITIES").expect("COLO_CITIES in stats.js");
        let end = start + js[start..].find("});").expect("end of COLO_CITIES") + 3;
        assert!(
            include_str!("colo_cities.js").contains(&js[start..end]),
            "cli/terminal/src/colo_cities.js differs from COLO_CITIES in public/moqqy/meet/stats.js; copy it again"
        );
    }

    use super::*;

    #[test]
    fn colo_names_come_from_the_web_table() {
        assert_eq!(colo_city("MAA"), Some("Chennai"));
        assert_eq!(colo_city("SJC"), Some("San Jose"));
        assert_eq!(colo_city("ZZZ"), None);
        assert!(colo_table().len() > 150);
        let l = Location {
            colo: "BOM".into(),
            source: Source::Trace,
        };
        assert_eq!(l.name(), "BOM, Mumbai");
    }

    #[test]
    fn the_data_center_comes_from_cf_ray_or_the_trace() {
        assert_eq!(colo_from_ray("8f1c2d3e4f5a6b7c-SIN"), Some("SIN".into()));
        assert_eq!(colo_from_ray("8f1c2d3e4f5a6b7c"), None);
        let headers = vec![
            (":status".to_string(), "200".to_string()),
            ("CF-Ray".to_string(), "abc-maa".to_string()),
        ];
        assert_eq!(colo_from_headers(&headers), Some("MAA".into()));
        assert_eq!(colo_from_headers(&headers[..1]), None);
        assert_eq!(parse_trace("fl=1\nh=x\ncolo=MAA\nloc=IN\n"), Some("MAA".into()));
        assert_eq!(parse_trace("ip=1.2.3.4\n"), None);
    }

    #[test]
    fn tracks_count_late_and_skipped_groups_and_freezes() {
        let mut t = Track::default();
        assert!(t.object(10, 100));
        assert!(!t.object(9, 100), "an older group is late");
        assert!(t.object(13, 100));
        assert_eq!((t.late_groups, t.skipped_groups, t.bytes), (1, 2, 200));
        let at = Instant::now();
        t.picture(at, 640, 360);
        t.picture(at + Duration::from_millis(40), 640, 360);
        t.picture(at + Duration::from_millis(1040), 640, 360);
        assert_eq!((t.frames, t.freezes, t.freeze_ms), (3, 1, 1000));
    }

    #[test]
    fn rates_come_once_a_second() {
        let mut t = Track::default();
        let at = Instant::now();
        t.tick(at);
        t.bytes = 125_000;
        t.frames = 30;
        t.tick(at + Duration::from_millis(500));
        assert_eq!(t.fps, None, "not yet a second");
        t.tick(at + Duration::from_secs(1));
        assert_eq!(t.bitrate, Some(1_000_000.0));
        assert_eq!(t.fps, Some(30.0));
        t.width = 640;
        t.height = 360;
        t.delay_ms = Some(140);
        assert_eq!(video_line(&t), "640×360 · 30 fps · 1.0 Mbps · 140 ms");
    }

    #[test]
    fn the_connection_counts_reconnects_and_recent_loss() {
        let mut n = Net::default();
        let at = Instant::now();
        n.connected(at);
        assert_eq!(n.reconnects, 0);
        let mut s = Sample {
            rtt: Duration::from_millis(38),
            sent_packets: 1000,
            lost_packets: 0,
            ..Sample::default()
        };
        n.update(&s);
        assert_eq!(n.recent_loss, None, "nothing to compare with yet");
        s.sent_packets = 2000;
        s.lost_packets = 10;
        n.update(&s);
        assert_eq!(n.recent_loss, Some(0.01));
        assert_eq!(n.loss(), Some(0.005));
        n.relay_host = Some("relay.example".into());
        assert_eq!(net_line(&n), "relay.example · 38 ms · 1.0% lost");
        n.location = Some(Location {
            colo: "MAA".into(),
            source: Source::Connection,
        });
        assert_eq!(net_line(&n), "MAA, Chennai · 38 ms · 1.0% lost");
        n.connected(at);
        assert_eq!(n.reconnects, 1);
        assert_eq!(n.sent_packets, 0);
        assert_eq!(bitrate(Some(870_000.0)).unwrap(), "870 kbps");
        assert_eq!(duration(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(bytes(2048), "2 KB");
        assert_eq!(codec_name("avc1.42E01F"), "H.264");
    }
}
