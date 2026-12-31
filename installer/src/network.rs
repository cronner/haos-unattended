//! Wired Ethernet with DHCP only.
//!
//! BusyBox `udhcpc` obtains the lease through the DHCP hook installed in the
//! rootfs overlay (`/usr/share/udhcpc/default.script`). The installer sets
//! the explicit time budget, tries every wired interface, and on failure
//! dumps `ip link` plus the NIC lines of `dmesg`.

use crate::console::Logger;

/// Total time budget for DHCP, across all wired interfaces.
pub const DHCP_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetInfo {
    pub iface: String,
    pub ip: String,
    pub gateway: String,
    pub dns: Vec<String>,
}

/// An interface is a wired candidate when it has a backing device (not a
/// tunnel/bridge/docker pseudo-interface), is not wireless and is not `lo`.
pub fn is_wired_candidate(name: &str, has_device: bool, wireless: bool) -> bool {
    name != "lo" && has_device && !wireless
}

/// Extracts the IPv4 address from `ip -4 addr show dev <if>` output.
pub fn parse_ipv4_from_addr_output(out: &str) -> Option<String> {
    for line in out.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("inet ") {
            let addr = rest.split_whitespace().next()?;
            let ip = addr.split('/').next().unwrap_or(addr);
            if !ip.is_empty() {
                return Some(ip.to_string());
            }
        }
    }
    None
}

/// Extracts the gateway from `ip route show default` output.
pub fn parse_default_gateway(route_out: &str) -> Option<String> {
    for line in route_out.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.first() == Some(&"default") {
            if let Some(i) = toks.iter().position(|t| *t == "via") {
                if let Some(gw) = toks.get(i + 1) {
                    return Some(gw.to_string());
                }
            }
        }
    }
    None
}

/// Reads the nameservers from a resolv.conf text.
pub fn parse_dns_servers(resolv: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in resolv.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("nameserver") {
            if let Some(addr) = rest.split_whitespace().next() {
                if !out.iter().any(|x| x == addr) {
                    out.push(addr.to_string());
                }
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const PATH: &str = "/sbin:/usr/sbin:/bin:/usr/bin";

    fn run_capture(cmd: &str, args: &[&str]) -> Option<String> {
        Command::new(cmd)
            .args(args)
            .env("PATH", PATH)
            .stdin(Stdio::null())
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    fn list_wired_interfaces() -> Vec<String> {
        let mut with_carrier = Vec::new();
        let mut without_carrier = Vec::new();
        let rd = match std::fs::read_dir("/sys/class/net") {
            Ok(rd) => rd,
            Err(_) => return Vec::new(),
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let base = format!("/sys/class/net/{name}");
            let has_device = Path::new(&format!("{base}/device")).exists();
            let wireless = Path::new(&format!("{base}/wireless")).exists()
                || Path::new(&format!("{base}/phy80211")).exists();
            if !is_wired_candidate(&name, has_device, wireless) {
                continue;
            }
            let carrier = std::fs::read_to_string(format!("{base}/carrier"))
                .map(|s| s.trim() == "1")
                .unwrap_or(false);
            if carrier {
                with_carrier.push(name);
            } else {
                without_carrier.push(name);
            }
        }
        with_carrier.sort();
        without_carrier.sort();
        with_carrier.extend(without_carrier);
        with_carrier
    }

    fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<std::process::ExitStatus, String> {
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start process: {e}"))?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(st)) => return Ok(st),
                Ok(None) => {}
                Err(e) => return Err(format!("wait failed: {e}")),
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Logs `ip link` and the NIC-related `dmesg` lines (spec requirement).
    pub fn log_diagnostics(log: &Logger) {
        log.warn("network diagnostics:");
        match run_capture("ip", &["link", "show"]) {
            Some(links) => {
                log.raw("  --- ip link ---");
                for line in links.lines().take(40) {
                    log.raw(&format!("  {line}"));
                }
            }
            None => log.warn("  ip link: command not available"),
        }
        match run_capture("dmesg", &[]) {
            Some(dm) => {
                let keys = [
                    "eth", "enp", "eno", "ens", "nic", "e1000", "e1000e", "igb", "igc", "ixgbe",
                    "r8169", "r8152", "virtio_net", "usbnet", "firmware",
                ];
                let hits: Vec<&str> = dm
                    .lines()
                    .filter(|l| {
                        let low = l.to_ascii_lowercase();
                        keys.iter().any(|k| low.contains(k))
                    })
                    .collect();
                log.raw("  --- dmesg (NIC lines) ---");
                for line in hits.iter().rev().take(30).rev() {
                    log.raw(&format!("  {line}"));
                }
                if hits.is_empty() {
                    log.raw("  (no NIC lines in dmesg)");
                }
            }
            None => log.warn("  dmesg: command not available"),
        }
    }

    pub fn ensure_network(log: &Logger) -> Result<NetInfo, String> {
        let ifaces = list_wired_interfaces();
        log.info(&format!(
            "network: wired interfaces: {}",
            if ifaces.is_empty() {
                "(none)".to_string()
            } else {
                ifaces.join(", ")
            }
        ));
        if ifaces.is_empty() {
            log_diagnostics(log);
            return Err("no wired Ethernet interface found (only wired interfaces with a backing device are used; Wi-Fi is not supported)".to_string());
        }
        let deadline = Instant::now() + Duration::from_secs(DHCP_TIMEOUT_SECS);
        for iface in &ifaces {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining < Duration::from_secs(5) {
                break;
            }
            let _ = run_capture("ip", &["link", "set", "dev", iface, "up"]);
            // BusyBox udhcpc: -n exit when no lease, -q exit after lease,
            // -t N discover packets, -T SEC seconds between them (4 s).
            let attempts = ((remaining.as_secs().saturating_sub(3)) / 4).clamp(1, 5);
            let run_timeout = remaining.min(Duration::from_secs(25));
            log.info(&format!(
                "network: DHCP on {iface} (up to {} s, {attempts} discover tries)...",
                run_timeout.as_secs()
            ));
            let mut cmd = Command::new("udhcpc");
            cmd.args([
                "-i",
                iface,
                "-n",
                "-q",
                "-t",
                &attempts.to_string(),
                "-T",
                "4",
                "-s",
                "/usr/share/udhcpc/default.script",
            ])
            .env("PATH", PATH)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            match run_with_timeout(cmd, run_timeout) {
                Ok(st) if st.success() => {}
                Ok(st) => log.warn(&format!("udhcpc on {iface} exited with {st}")),
                Err(e) => log.warn(&format!("udhcpc on {iface}: {e}")),
            }
            let addrs = run_capture("ip", &["-4", "addr", "show", "dev", iface]).unwrap_or_default();
            if let Some(ip) = parse_ipv4_from_addr_output(&addrs) {
                let routes = run_capture("ip", &["route", "show", "default"]).unwrap_or_default();
                let gateway = parse_default_gateway(&routes).unwrap_or_else(|| "-".to_string());
                let dns = std::fs::read_to_string("/etc/resolv.conf")
                    .map(|s| parse_dns_servers(&s))
                    .unwrap_or_default();
                log.info(&format!(
                    "network: DHCP lease on {iface}: {ip}, gateway {gateway}, dns {}",
                    if dns.is_empty() { "-".to_string() } else { dns.join(", ") }
                ));
                return Ok(NetInfo {
                    iface: iface.clone(),
                    ip,
                    gateway,
                    dns,
                });
            }
        }
        log_diagnostics(log);
        Err(format!(
            "DHCP failed: no IPv4 lease within {DHCP_TIMEOUT_SECS} s on any wired interface. Check the Ethernet cable and the DHCP server; nothing was written to any disk."
        ))
    }
}

#[cfg(target_os = "linux")]
pub use linux::{ensure_network, log_diagnostics};

#[cfg(not(target_os = "linux"))]
pub fn ensure_network(_log: &Logger) -> Result<NetInfo, String> {
    Err("network setup is only supported on Linux".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wired_candidate_filter() {
        assert!(is_wired_candidate("eth0", true, false));
        assert!(is_wired_candidate("enp3s0", true, false));
        assert!(!is_wired_candidate("lo", true, false));
        assert!(!is_wired_candidate("wlan0", true, true));
        assert!(!is_wired_candidate("docker0", false, false));
        assert!(!is_wired_candidate("tun0", false, false));
    }

    #[test]
    fn parses_ip_addr_output() {
        let out = "2: eth0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc fq_codel state UP group default qlen 1000\n    inet 192.168.1.23/24 brd 192.168.1.255 scope global eth0\n       valid_lft forever preferred_lft forever\n";
        assert_eq!(parse_ipv4_from_addr_output(out).as_deref(), Some("192.168.1.23"));
        assert_eq!(parse_ipv4_from_addr_output("2: eth0: <BROADCAST> mtu 1500\n"), None);
        let out6 = "    inet 10.0.2.15/24 metric 100 brd 10.0.2.255 scope global dynamic eth0\n";
        assert_eq!(parse_ipv4_from_addr_output(out6).as_deref(), Some("10.0.2.15"));
    }

    #[test]
    fn parses_default_gateway() {
        assert_eq!(
            parse_default_gateway("default via 10.0.2.2 dev eth0 proto dhcp src 10.0.2.15 metric 100\n").as_deref(),
            Some("10.0.2.2")
        );
        assert_eq!(
            parse_default_gateway("192.168.1.0/24 dev eth0 scope link src 192.168.1.23\n").as_deref(),
            None
        );
    }

    #[test]
    fn parses_resolv_conf() {
        let text = "# eth0\nnameserver 10.0.2.3 # eth0\nnameserver 1.1.1.1\nnameserver 10.0.2.3\nsearch lan\n";
        assert_eq!(parse_dns_servers(text), vec!["10.0.2.3", "1.1.1.1"]);
        assert!(parse_dns_servers("").is_empty());
    }
}
