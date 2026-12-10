//! The systemd unit and service control.

use crate::system::System;
use crate::SERVICE_NAME;
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Where the unit file is installed.
pub const UNIT_PATH: &str = "/etc/systemd/system/memex.service";

/// What the unit file depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitSpec {
    /// The real binary (not the `/usr/local/bin` symlink): it lives in a
    /// directory the service user can write to, so that Memex can update itself.
    pub binary: PathBuf,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    pub user: String,
    /// The server binds a port below 1024.
    pub privileged_port: bool,
}

/// Renders the unit file.
pub fn unit(spec: &UnitSpec) -> String {
    let data_dir = spec.data_dir.display();
    // The only capability the service may ever hold is binding low ports.
    let capabilities = if spec.privileged_port {
        "AmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE\n"
    } else {
        "CapabilityBoundingSet=\n"
    };
    // ProtectHome hides /home, /root and /run/user: only possible when the
    // data does not live there.
    let in_home = ["/home", "/root", "/run/user"].iter().any(|p| spec.data_dir.starts_with(p));
    let protect_home = if in_home { "" } else { "ProtectHome=true\n" };
    format!(
        "\
# Managed by Memex (`memex install`). Local changes belong in a drop-in:
#   systemctl edit memex.service
[Unit]
Description=Memex - shared brain for humans and their AIs
Documentation=https://github.com/mlafraise/memex
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
Type=simple
User={user}
Group={user}
ExecStart={binary} serve --config {config}
WorkingDirectory={data_dir}
# Memex exits on purpose after a self-update: always start it again.
Restart=always
RestartSec=2
LimitNOFILE=65536
UMask=0077

# Hardening. The data directory is the only writable location; it also holds
# the binary ({data_dir}/bin) so that self-updates work.
{capabilities}NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths={data_dir}
{protect_home}PrivateTmp=true
PrivateDevices=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictSUIDSGID=true
RestrictRealtime=true
LockPersonality=true

[Install]
WantedBy=multi-user.target
",
        user = spec.user,
        binary = spec.binary.display(),
        config = spec.config_path.display(),
    )
}

/// True when systemd manages this machine.
pub fn available(sys: &dyn System) -> bool {
    sys.which("systemctl").is_some() && sys.is_dir(Path::new("/run/systemd/system"))
}

/// True when the Memex service is running under systemd.
pub fn is_active(sys: &dyn System) -> bool {
    sys.which("systemctl").is_some() && sys.run(&["systemctl", "is-active", "--quiet", SERVICE_NAME]).ok()
}

/// True when the Memex service is running under systemd *and* serves the
/// instance described by `config_path`. Maintenance commands pointed at
/// another instance (`--config`) must not stop the system service.
pub fn is_active_for(sys: &dyn System, config_path: &Path) -> bool {
    let Ok(unit) = sys.read(Path::new(UNIT_PATH)) else { return false };
    let wanted = format!("--config {}", config_path.display());
    let serves_it = String::from_utf8_lossy(&unit)
        .lines()
        .any(|l| l.starts_with("ExecStart=") && l.trim_end().ends_with(&wanted));
    serves_it && is_active(sys)
}

/// Runs `systemctl <verb> memex.service`.
pub fn systemctl(sys: &dyn System, verb: &str) -> Result<()> {
    sys.run_checked(&["systemctl", verb, SERVICE_NAME]).map(|_| ())
}
