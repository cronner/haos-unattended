//! Clock synchronisation before any TLS connection.
//!
//! TLS certificate validation fails when the hardware clock is wrong (for
//! example a fresh RTC at 1970 or 2000). The installer therefore:
//!  1. asks SNTP servers over UDP/123 (no TLS involved),
//!  2. falls back to the `Date` header of an HTTP request,
//!  3. keeps a local clock that is already plausible, with a warning,
//!  4. otherwise fails closed before any HTTPS request is attempted.

use std::net::{ToSocketAddrs, UdpSocket};
use std::time::Duration;

use crate::console::Logger;
use crate::timeutil;

pub const SNTP_SERVERS: [&str; 3] = ["time.cloudflare.com", "pool.ntp.org", "time.google.com"];
/// Seconds between 1900-01-01 (NTP epoch) and 1970-01-01 (Unix epoch).
pub const NTP_UNIX_OFFSET: i64 = 2_208_988_800;
pub const SNTP_TIMEOUT: Duration = Duration::from_secs(3);

/// A 48-byte NTP client request: LI=0, VN=3, Mode=3 (client).
pub fn ntp_request_packet() -> [u8; 48] {
    let mut p = [0u8; 48];
    p[0] = 0x1B;
    p
}

/// Parses an NTP server reply and returns Unix seconds.
pub fn parse_ntp_reply(buf: &[u8]) -> Result<i64, String> {
    if buf.len() < 48 {
        return Err(format!("short NTP reply ({} bytes)", buf.len()));
    }
    let mode = buf[0] & 0x07;
    if mode != 4 && mode != 5 {
        return Err(format!("unexpected NTP mode {mode} (not a server reply)"));
    }
    let stratum = buf[1];
    if stratum == 0 || stratum > 15 {
        return Err(format!("NTP server stratum {stratum} is not usable (kiss-o'-death or unsynchronised)"));
    }
    let secs = u32::from_be_bytes([buf[40], buf[41], buf[42], buf[43]]);
    if secs == 0 {
        return Err("NTP reply has no transmit timestamp".to_string());
    }
    let unix = secs as i64 - NTP_UNIX_OFFSET;
    if !timeutil::is_plausible_unix(unix) {
        return Err(format!("NTP time {} is outside the plausible range", timeutil::format_unix_utc(unix)));
    }
    Ok(unix)
}

/// Queries one SNTP server over UDP. Tries every resolved address.
pub fn sntp_query(server: &str, timeout: Duration) -> Result<i64, String> {
    let addrs: Vec<_> = (server, 123)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {server}: {e}"))?
        .take(4)
        .collect();
    if addrs.is_empty() {
        return Err(format!("{server} has no address"));
    }
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("cannot open UDP socket: {e}"))?;
    sock.set_read_timeout(Some(timeout)).ok();
    sock.set_write_timeout(Some(timeout)).ok();
    let req = ntp_request_packet();
    let mut last = String::new();
    for addr in addrs {
        if let Err(e) = sock.send_to(&req, addr) {
            last = format!("send to {addr}: {e}");
            continue;
        }
        let mut buf = [0u8; 48];
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => match parse_ntp_reply(&buf[..n]) {
                Ok(t) => return Ok(t),
                Err(e) => last = format!("{addr}: {e}"),
            },
            Err(e) => last = format!("receive from {addr}: {e}"),
        }
    }
    Err(format!("SNTP {server}: {last}"))
}

/// Fallback: reads the HTTP `Date` header from the stable channel URL over
/// plain HTTP (no TLS, so it works with a wrong clock). Only used when SNTP
/// failed; the reply only sets the clock, and all real traffic is still
/// validated with rustls + webpki-roots afterwards.
pub fn http_date_fallback(timeout: Duration) -> Result<i64, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .redirects(2)
        .user_agent(concat!("haos-installer/", env!("CARGO_PKG_VERSION")))
        .build();
    let resp = agent
        .get("http://version.home-assistant.io/stable.json")
        .call()
        .map_err(|e| format!("HTTP Date request failed: {e}"))?;
    let date = resp
        .header("Date")
        .ok_or_else(|| "HTTP response has no Date header".to_string())?
        .to_string();
    let unix = timeutil::parse_http_date(&date)
        .ok_or_else(|| format!("cannot parse HTTP Date header {date:?}"))?;
    if !timeutil::is_plausible_unix(unix) {
        return Err(format!("HTTP Date {} is outside the plausible range", date));
    }
    Ok(unix)
}

/// Sets the system clock (Linux). Returns the difference in seconds when the
/// clock already matched.
pub fn set_unix_time(secs: i64) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let ts = libc::timespec {
            tv_sec: secs as libc::time_t,
            tv_nsec: 0,
        };
        let r = unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) };
        if r == 0 {
            Ok(())
        } else {
            Err(format!(
                "clock_settime failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = secs;
        Err("setting the system clock is only supported on Linux".to_string())
    }
}

fn apply_time(source: &str, unix: i64, log: &Logger) -> Result<(), String> {
    let before = timeutil::unix_now();
    let delta = unix - before;
    log.info(&format!(
        "time sync: {source} reports {} (local clock was {}; delta {} s)",
        timeutil::format_unix_utc(unix),
        timeutil::format_unix_utc(before),
        delta
    ));
    if delta.abs() <= 1 {
        return Ok(());
    }
    set_unix_time(unix)?;
    let after = timeutil::unix_now();
    if (after - unix).abs() > 5 {
        return Err(format!(
            "clock was set to {} but reads back as {}",
            timeutil::format_unix_utc(unix),
            timeutil::format_unix_utc(after)
        ));
    }
    log.info(&format!("clock set to {}", timeutil::format_unix_utc(after)));
    Ok(())
}

/// Synchronises the clock before TLS validation. See module docs.
pub fn sync_clock(log: &Logger) -> Result<(), String> {
    for server in SNTP_SERVERS {
        match sntp_query(server, SNTP_TIMEOUT) {
            Ok(unix) => {
                apply_time(&format!("SNTP {server}"), unix, log)?;
                return Ok(());
            }
            Err(e) => log.warn(&format!("time sync: {e}")),
        }
    }
    log.warn("time sync: all SNTP servers failed; trying the HTTP Date header fallback");
    match http_date_fallback(Duration::from_secs(10)) {
        Ok(unix) => {
            apply_time("HTTP Date header", unix, log)?;
            return Ok(());
        }
        Err(e) => log.warn(&format!("time sync: HTTP Date fallback failed: {e}")),
    }
    let now = timeutil::unix_now();
    if timeutil::is_plausible_unix(now) {
        log.warn(&format!(
            "time sync: no time source reachable; continuing with local clock {} (plausible)",
            timeutil::format_unix_utc(now)
        ));
        return Ok(());
    }
    Err(format!(
        "could not synchronise the clock (local clock is {}): SNTP and HTTP Date both failed, and TLS certificate validation would fail with this clock",
        timeutil::format_unix_utc(now)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ntp_reply(stratum: u8, mode: u8, unix_secs: u32) -> [u8; 48] {
        let mut b = [0u8; 48];
        b[0] = (3 << 3) | (mode & 7);
        b[1] = stratum;
        let ntp = (unix_secs as i64 + NTP_UNIX_OFFSET) as u32;
        b[40..44].copy_from_slice(&ntp.to_be_bytes());
        b
    }

    #[test]
    fn request_packet_is_a_v3_client_request() {
        let p = ntp_request_packet();
        assert_eq!(p.len(), 48);
        assert_eq!(p[0], 0x1B);
        assert!(p[1..].iter().all(|&b| b == 0));
    }

    #[test]
    fn parses_a_valid_reply() {
        let b = ntp_reply(2, 4, 1_798_659_602);
        assert_eq!(parse_ntp_reply(&b).unwrap(), 1_798_659_602);
    }

    #[test]
    fn rejects_invalid_replies() {
        assert!(parse_ntp_reply(&ntp_reply(0, 4, 1_798_659_602)).is_err());
        assert!(parse_ntp_reply(&ntp_reply(16, 4, 1_798_659_602)).is_err());
        assert!(parse_ntp_reply(&ntp_reply(2, 3, 1_798_659_602)).is_err(), "client mode, not a server reply");
        assert!(parse_ntp_reply(&ntp_reply(2, 4, 0)).is_err());
        assert!(parse_ntp_reply(&ntp_reply(2, 4, 100)).is_err(), "1970 is not plausible");
        assert!(parse_ntp_reply(&[0u8; 10]).is_err());
    }

    #[test]
    fn ntp_epoch_offset_is_correct() {
        assert_eq!(NTP_UNIX_OFFSET, 2_208_988_800);
        let mut b = [0u8; 48];
        b[0] = 0x24;
        b[1] = 1;
        let ntp_2025 = (1_750_000_000i64 + NTP_UNIX_OFFSET) as u32;
        b[40..44].copy_from_slice(&ntp_2025.to_be_bytes());
        assert_eq!(parse_ntp_reply(&b).unwrap(), 1_750_000_000);
    }
}
