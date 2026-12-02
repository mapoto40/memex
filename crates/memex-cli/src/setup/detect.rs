//! Looks at the machine: privileges, init system, web servers, busy ports.

use crate::system::System;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How nginx organizes its site files.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NginxLayout {
    /// Debian and Ubuntu: `sites-available` + `sites-enabled`.
    Sites,
    /// Everything else: `conf.d`.
    ConfD,
}

/// Which Apache packaging is installed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ApacheFlavor {
    /// Debian and Ubuntu: `apache2`, `a2enmod`, `a2ensite`.
    Debian,
    /// Fedora, RHEL and friends: `httpd`, `conf.d`.
    Rhel,
}

/// Everything the installation plan depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub is_root: bool,
    /// CPU architecture (`x86_64`, `aarch64`).
    pub arch: String,
    /// systemd is the init system.
    pub systemd: bool,
    pub nginx: Option<NginxLayout>,
    pub apache: Option<ApacheFlavor>,
    pub certbot: bool,
    /// Program listening on TCP ports 80 and 443 (empty name when unknown).
    pub listeners: BTreeMap<u16, String>,
    /// An existing `cloudflared`.
    pub cloudflared: Option<PathBuf>,
    /// The running `memex` binary, symlinks resolved.
    pub current_exe: PathBuf,
    /// The `memex` system user exists.
    pub user_exists: bool,
    /// The Memex service is currently running.
    pub service_active: bool,
    /// Address other machines most likely reach this one at.
    pub primary_ip: Option<String>,
    /// The kernel has IPv6 enabled (web servers can listen on `[::]`).
    pub ipv6: bool,
}

/// True when IPv6 is usable: the kernel lists at least one IPv6 address
/// (the loopback `::1` is always there when the protocol is enabled).
pub fn has_ipv6(sys: &dyn System) -> bool {
    sys.read(Path::new("/proc/net/if_inet6")).map(|b| !b.iter().all(u8::is_ascii_whitespace)).unwrap_or(false)
}

/// Parses `ss -ltnpH` output into `port -> program` for the given ports.
pub fn parse_listeners(ss_output: &str, ports: &[u16]) -> BTreeMap<u16, String> {
    let mut out = BTreeMap::new();
    for line in ss_output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:(("nginx",pid=1,fd=6))
        let Some(local) = fields.get(3) else { continue };
        let Some(port) = local.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else { continue };
        if !ports.contains(&port) {
            continue;
        }
        let program = line
            .split_once("users:((\"")
            .and_then(|(_, rest)| rest.split('"').next())
            .unwrap_or("")
            .to_string();
        // Keep the first named program for a port.
        let entry = out.entry(port).or_insert_with(String::new);
        if entry.is_empty() {
            *entry = program;
        }
    }
    out
}

/// The local address used to reach the Internet. No packet is sent.
fn primary_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then(|| ip.to_string())
}

/// Inspects the machine.
pub fn detect(sys: &dyn System) -> Detected {
    let listeners = if sys.which("ss").is_some() {
        parse_listeners(&sys.run(&["ss", "-ltnpH"]).stdout, &[80, 443])
    } else {
        BTreeMap::new()
    };
    let listening = |names: &[&str]| listeners.values().any(|p| names.contains(&p.as_str()));

    let nginx = (sys.which("nginx").is_some() || listening(&["nginx"])).then(|| {
        if sys.is_dir(Path::new("/etc/nginx/sites-available")) {
            NginxLayout::Sites
        } else {
            NginxLayout::ConfD
        }
    });
    let apache =
        if sys.which("apache2").is_some() || sys.which("apache2ctl").is_some() || listening(&["apache2"]) {
            Some(ApacheFlavor::Debian)
        } else if sys.which("httpd").is_some() || listening(&["httpd"]) {
            Some(ApacheFlavor::Rhel)
        } else {
            None
        };
    let cloudflared = sys.which("cloudflared");
    Detected {
        is_root: sys.is_root(),
        arch: std::env::consts::ARCH.to_string(),
        systemd: super::systemd::available(sys),
        nginx,
        apache,
        certbot: sys.which("certbot").is_some(),
        listeners,
        cloudflared,
        current_exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("memex")),
        user_exists: sys.run(&["id", "-u", crate::SERVICE_USER]).ok(),
        service_active: super::systemd::is_active(sys),
        primary_ip: primary_ip(),
        ipv6: has_ipv6(sys),
    }
}
