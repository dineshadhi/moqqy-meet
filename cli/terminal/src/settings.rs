//! What `moqqy-meet` remembers between runs, in moqqy's settings file,
//! ~/.config/moqqy/moqqy.conf (under $XDG_CONFIG_HOME when that is set):
//!
//! ```text
//! [meet]
//! server = https://meet.moqqy.com
//! ```
//!
//! The first call asks which server to use and saves the answer;
//! `--server` (or MOQQY_MEET_SERVER) picks another for one run, and
//! `moqqy-meet server` shows or changes the saved one. Other lines in the
//! file are kept as they are.

use crate::server::DEFAULT_SERVER;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

/// The section this program's settings go in.
const SECTION: &str = "meet";

/// ~/.config/moqqy, or $XDG_CONFIG_HOME/moqqy, on Linux and macOS alike.
pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("moqqy"))
}

pub fn file() -> Option<PathBuf> {
    dir().map(|d| d.join("moqqy.conf"))
}

/// The value of `key` in `[section]` of a conf file's text.
fn get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name.trim().to_string();
        } else if current == section {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == key {
                    return Some(v.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    None
}

/// The text with `key` in `[section]` set to `value`, everything else kept.
fn set(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut done = false;
    let mut section_end = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if current == section && !done {
                section_end = Some(out.len());
            }
            current = name.trim().to_string();
        } else if current == section && !done && !trimmed.starts_with('#') {
            if let Some((k, _)) = trimmed.split_once('=') {
                if k.trim() == key {
                    out.push(format!("{key} = {value}"));
                    done = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    if !done {
        if current == section && section_end.is_none() {
            section_end = Some(out.len());
        }
        match section_end {
            Some(at) => {
                // After the section's last non-empty line.
                let mut at = at;
                while at > 0 && out[at - 1].trim().is_empty() {
                    at -= 1;
                }
                out.insert(at, format!("{key} = {value}"));
            }
            None => {
                if out.last().is_some_and(|l| !l.trim().is_empty()) {
                    out.push(String::new());
                }
                out.push(format!("[{section}]"));
                out.push(format!("{key} = {value}"));
            }
        }
    }
    out.join("\n") + "\n"
}

/// The saved server, if there is one.
pub fn saved_server(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    get(&text, SECTION, "server").and_then(|s| clean_server(&s).ok())
}

pub fn save_server(path: &Path, server: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
    }
    std::fs::write(path, set(&text, SECTION, "server", server))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A server address as typed: https:// is added when no scheme is given,
/// and a trailing slash or path is dropped.
pub fn clean_server(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("no address given".into());
    }
    let with_scheme = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let url = url::Url::parse(&with_scheme).map_err(|e| format!("{input} is not an address: {e}"))?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err(format!("{input} is not an http or https address"));
    }
    Ok(url.origin().ascii_serialization())
}

/// The server for this run: `--server` (or MOQQY_MEET_SERVER) if given,
/// else the saved one, else asks once in an interactive terminal and saves
/// the answer. Without a terminal to ask in (scripts, --no-ui), the
/// default, unsaved.
pub fn server(given: Option<String>, can_ask: bool) -> Result<String, String> {
    if let Some(s) = given {
        return clean_server(&s);
    }
    let path = file();
    if let Some(s) = path.as_deref().and_then(saved_server) {
        return Ok(s);
    }
    if !can_ask || !std::io::stdin().is_terminal() {
        return Ok(DEFAULT_SERVER.into());
    }
    let mut stdin = std::io::stdin().lock();
    let server = ask(&mut stdin, &mut std::io::stderr())?;
    match &path {
        Some(p) => match save_server(p, &server) {
            Ok(()) => eprintln!(
                "Saved in {}. Change it with `moqqy-meet server <address>`.\n",
                p.display()
            ),
            Err(e) => eprintln!("moqqy-meet: {e}; it will ask again next time.\n"),
        },
        None => eprintln!("moqqy-meet: there is no home folder to save it in; it will ask again next time.\n"),
    }
    Ok(server)
}

/// Asks for the server until the answer is an address. Enter takes the
/// default.
fn ask(input: &mut impl BufRead, out: &mut impl Write) -> Result<String, String> {
    loop {
        let _ = write!(
            out,
            "Which moqqy-meet server do you use? Press Enter for {DEFAULT_SERVER}: "
        );
        let _ = out.flush();
        let mut line = String::new();
        let read = input.read_line(&mut line).map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("no server given".into());
        }
        if line.trim().is_empty() {
            return Ok(DEFAULT_SERVER.into());
        }
        match clean_server(&line) {
            Ok(s) => return Ok(s),
            Err(e) => {
                let _ = writeln!(out, "{e}. Type an address like meet.example.com.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_cleaned() {
        assert_eq!(clean_server("meet.example.com").unwrap(), "https://meet.example.com");
        assert_eq!(
            clean_server(" https://meet.example.com/ ").unwrap(),
            "https://meet.example.com"
        );
        assert_eq!(
            clean_server("https://meet.example.com/join/abc").unwrap(),
            "https://meet.example.com"
        );
        assert_eq!(clean_server("http://127.0.0.1:8787").unwrap(), "http://127.0.0.1:8787");
        assert!(clean_server("").is_err());
        assert!(clean_server("ftp://meet.example.com").is_err());
    }

    #[test]
    fn asking_takes_the_default_or_an_address_and_asks_again_after_a_bad_one() {
        let mut out = Vec::new();
        assert_eq!(ask(&mut "\n".as_bytes(), &mut out).unwrap(), DEFAULT_SERVER);
        let mut out = Vec::new();
        assert_eq!(
            ask(&mut "ftp://x\nmeet.example.com\n".as_bytes(), &mut out).unwrap(),
            "https://meet.example.com"
        );
        let said = String::from_utf8(out).unwrap();
        assert_eq!(said.matches("Which moqqy-meet server").count(), 2, "{said}");
        assert!(ask(&mut "".as_bytes(), &mut Vec::new()).is_err(), "end of input");
    }

    #[test]
    fn the_server_is_saved_and_read_back_keeping_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("moqqy").join("moqqy.conf");
        assert_eq!(saved_server(&path), None);
        save_server(&path, "https://meet.example.com").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[meet]\nserver = https://meet.example.com\n"
        );
        assert_eq!(saved_server(&path).as_deref(), Some("https://meet.example.com"));
        std::fs::write(
            &path,
            "# mine\n[relay]\nport = 4443\n\n[meet]\nname = Ada\nserver = \"https://a.example\"\n",
        )
        .unwrap();
        assert_eq!(saved_server(&path).as_deref(), Some("https://a.example"));
        save_server(&path, "https://b.example").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\n[relay]\nport = 4443\n\n[meet]\nname = Ada\nserver = https://b.example\n"
        );
        std::fs::write(&path, "[relay]\nport = 4443\n").unwrap();
        save_server(&path, "https://c.example").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[relay]\nport = 4443\n\n[meet]\nserver = https://c.example\n"
        );
        std::fs::write(&path, "[meet]\nname = Ada\n\n[relay]\nport = 4443\n").unwrap();
        save_server(&path, "https://d.example").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[meet]\nname = Ada\nserver = https://d.example\n\n[relay]\nport = 4443\n"
        );
        std::fs::write(&path, "[other]\nserver = https://x.example\n").unwrap();
        assert_eq!(saved_server(&path), None, "only [meet] counts");
    }

    #[test]
    fn given_servers_win_and_are_not_saved() {
        assert_eq!(
            server(Some("meet.example.com".into()), true).unwrap(),
            "https://meet.example.com"
        );
        assert!(server(Some("ftp://x".into()), true).is_err());
    }
}
