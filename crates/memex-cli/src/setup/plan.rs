//! The pure half of the installer: answers + detected machine → plan.

use super::detect::{ApacheFlavor, Detected, NginxLayout};
use super::manifest::Manifest;
use super::proxy;
use super::systemd::{self, UnitSpec};
use crate::config::{Config, TlsMode, TunnelMode};
use crate::ui::Ui;
use crate::SERVICE_USER;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Where the `memex` command is made available.
pub const LINK_PATH: &str = "/usr/local/bin/memex";
/// Where `cloudflared` is installed when running as root.
pub const CLOUDFLARED_PATH: &str = "/usr/local/bin/cloudflared";
/// Default port of the Memex server.
pub const DEFAULT_PORT: u16 = 8787;

/// How the instance is reached.
#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum Mode {
    /// `http://<ip>:<port>`, no domain.
    Ip,
    /// A domain name, behind nginx/Apache or served directly.
    Domain,
    /// Cloudflare Quick Tunnel: no account, the URL changes at each restart.
    TunnelQuick,
    /// Named Cloudflare tunnel with a stable hostname.
    TunnelNamed,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Ip => "ip",
            Mode::Domain => "domain",
            Mode::TunnelQuick => "tunnel-quick",
            Mode::TunnelNamed => "tunnel-named",
        }
    }
}

/// Which reverse proxy to configure in domain mode.
#[derive(Debug, Clone, Copy, PartialEq, Default, clap::ValueEnum)]
pub enum ProxyChoice {
    /// Use what is installed or listening on ports 80/443.
    #[default]
    Auto,
    Nginx,
    Apache,
    /// Memex serves the domain itself.
    None,
}

/// Whether to set up HTTPS in domain mode.
#[derive(Debug, Clone, Copy, PartialEq, Default, clap::ValueEnum)]
pub enum HttpsChoice {
    /// HTTPS whenever it can be automated.
    #[default]
    Auto,
    On,
    Off,
}

/// Everything the user decides.
#[derive(Debug, Clone, PartialEq)]
pub struct Answers {
    pub mode: Mode,
    /// Domain (domain mode) or public hostname (named tunnel).
    pub domain: String,
    pub port: u16,
    /// Contact e-mail for the certificate authority (optional).
    pub email: String,
    pub proxy: ProxyChoice,
    pub https: HttpsChoice,
    pub tunnel_token: String,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    /// Install and enable the systemd service.
    pub systemd: bool,
    /// Start the service at the end.
    pub start: bool,
    /// Overrides the public URL in IP mode.
    pub public_url: Option<String>,
}

impl Default for Answers {
    fn default() -> Self {
        Answers {
            mode: Mode::Ip,
            domain: String::new(),
            port: DEFAULT_PORT,
            email: String::new(),
            proxy: ProxyChoice::Auto,
            https: HttpsChoice::Auto,
            tunnel_token: String::new(),
            data_dir: PathBuf::from(crate::config::DEFAULT_DATA_DIR),
            config_path: PathBuf::from(crate::config::DEFAULT_CONFIG_PATH),
            systemd: true,
            start: true,
            public_url: None,
        }
    }
}

/// A translatable message attached to a plan or an error.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
}

impl Message {
    pub fn new(key: &'static str, args: &[(&'static str, &str)]) -> Message {
        Message { key, args: args.iter().map(|(k, v)| (*k, v.to_string())).collect() }
    }

    pub fn render(&self, ui: Ui) -> String {
        let args: Vec<(&str, &str)> = self.args.iter().map(|(k, v)| (*k, v.as_str())).collect();
        ui.ta(self.key, &args)
    }
}

/// Why no plan could be made. Displayed in the user's language by the
/// caller; `Display` gives the English text.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanError(pub Message);

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.render(Ui { lang: "en" }))
    }
}

impl std::error::Error for PlanError {}

fn fail<T>(key: &'static str, args: &[(&'static str, &str)]) -> Result<T, PlanError> {
    Err(PlanError(Message::new(key, args)))
}

/// What to do when a command of the plan fails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OnFailure {
    /// Stop the installation.
    Abort,
    /// Report and continue.
    Warn,
    /// (certbot) Continue with plain HTTP: the public URL falls back to `http://`.
    HttpOnly,
    /// (web server validation) Remove the reverse-proxy files this run
    /// created, restore what they replaced, then stop.
    Rollback,
}

/// One action of the installation, in execution order.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Create the `memex` system user and group.
    CreateUser,
    Mkdir {
        path: PathBuf,
        mode: u32,
        owner: Option<String>,
    },
    /// Copy the running binary to its final location.
    InstallBinary {
        from: PathBuf,
        to: PathBuf,
    },
    Link {
        target: PathBuf,
        link: PathBuf,
    },
    Download {
        url: String,
        dest: PathBuf,
    },
    /// Write a file; an existing different file is backed up as
    /// `<file>.memex.bak` after confirmation.
    WriteFile {
        path: PathBuf,
        contents: String,
        mode: u32,
    },
    /// Write the Memex configuration (as amended by earlier steps).
    WriteConfig,
    /// Create the database and the one-time admin key; hand the data
    /// directory to the service user.
    InitData,
    Run {
        argv: Vec<String>,
        on_failure: OnFailure,
    },
    /// Check that the existing web server configuration is valid before
    /// anything is changed (so that nothing is written, and Memex is not
    /// blamed, when it is already broken).
    Precheck {
        argv: Vec<String>,
        program: String,
    },
    /// Wait for the server to answer `/health`.
    WaitHealthy,
}

impl Step {
    /// A stable one-line description: shown to the user before applying and
    /// compared in tests.
    pub fn line(&self) -> String {
        match self {
            Step::CreateUser => format!("create system user {SERVICE_USER}"),
            Step::Mkdir { path, mode, owner } => match owner {
                Some(owner) => format!("mkdir {} {mode:04o} {owner}", path.display()),
                None => format!("mkdir {} {mode:04o}", path.display()),
            },
            Step::InstallBinary { from, to } => format!("install {} -> {}", from.display(), to.display()),
            Step::Link { target, link } => format!("link {} -> {}", link.display(), target.display()),
            Step::Download { url, dest } => format!("download {url} -> {}", dest.display()),
            Step::WriteFile { path, mode, .. } => format!("write {} {mode:04o}", path.display()),
            Step::WriteConfig => "write config".to_string(),
            Step::InitData => "init data".to_string(),
            Step::Run { argv, on_failure } => match on_failure {
                OnFailure::Abort => format!("run {}", argv.join(" ")),
                OnFailure::Warn => format!("run? {}", argv.join(" ")),
                OnFailure::HttpOnly => format!("run(https) {}", argv.join(" ")),
                OnFailure::Rollback => format!("run(validate) {}", argv.join(" ")),
            },
            Step::Precheck { argv, .. } => format!("precheck {}", argv.join(" ")),
            Step::WaitHealthy => "wait healthy".to_string(),
        }
    }
}

/// Everything `memex install` is going to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub config: Config,
    pub config_path: PathBuf,
    /// `user:group` owning the data and reading the configuration, if any.
    pub owner: Option<String>,
    pub steps: Vec<Step>,
    /// Things the user must know or do (shown in the summary).
    pub notes: Vec<Message>,
    /// URL probed to know the server is up.
    pub health_url: String,
    /// The public URL is only known once the server has started the tunnel.
    pub quick_tunnel: bool,
    /// How to start the server by hand (shown when systemd is not used).
    pub serve_command: String,
    /// The service is managed by systemd.
    pub service: bool,
    pub manifest: Manifest,
}

impl Plan {
    /// The steps as stable one-line descriptions.
    pub fn lines(&self) -> Vec<String> {
        self.steps.iter().map(Step::line).collect()
    }

    /// Content of the file the plan writes at `path`.
    pub fn file(&self, path: &str) -> Option<&str> {
        self.steps.iter().find_map(|s| match s {
            Step::WriteFile { path: p, contents, .. } if p == Path::new(path) => Some(contents.as_str()),
            _ => None,
        })
    }
}

fn run(argv: &[&str], on_failure: OnFailure) -> Step {
    Step::Run { argv: argv.iter().map(|a| a.to_string()).collect(), on_failure }
}

/// Which program answers on ports 80/443 in domain mode.
#[derive(Debug, Clone, PartialEq)]
enum Front {
    Nginx(NginxLayout),
    Apache(ApacheFlavor),
    /// Memex itself.
    Direct,
    /// Another program holds the ports; the user wires it up.
    Other(String),
}

fn choose_front(answers: &Answers, det: &Detected) -> Result<Front, PlanError> {
    let holder = det.listeners.get(&80).or_else(|| det.listeners.get(&443));
    // A previous Memex installation serving directly does not count.
    let holder = holder.filter(|name| name.as_str() != "memex");
    match answers.proxy {
        ProxyChoice::Nginx => match det.nginx {
            Some(layout) => Ok(Front::Nginx(layout)),
            None => fail("cli-error-proxy-missing", &[("proxy", "nginx")]),
        },
        ProxyChoice::Apache => match det.apache {
            Some(flavor) => Ok(Front::Apache(flavor)),
            None => fail("cli-error-proxy-missing", &[("proxy", "Apache")]),
        },
        ProxyChoice::None => match holder {
            Some(name) => fail("cli-error-ports-busy", &[("program", display_program(name))]),
            None => Ok(Front::Direct),
        },
        ProxyChoice::Auto => Ok(match (holder.map(String::as_str), det.nginx, det.apache) {
            (Some("nginx"), Some(layout), _) => Front::Nginx(layout),
            (Some("apache2" | "httpd"), _, Some(flavor)) => Front::Apache(flavor),
            (Some(other), _, _) => Front::Other(display_program(other).to_string()),
            (None, Some(layout), _) => Front::Nginx(layout),
            (None, None, Some(flavor)) => Front::Apache(flavor),
            (None, None, None) => Front::Direct,
        }),
    }
}

fn display_program(name: &str) -> &str {
    if name.is_empty() {
        "?"
    } else {
        name
    }
}

fn certbot_step(plugin: &str, domain: &str, email: &str) -> Step {
    let mut argv = vec!["certbot", plugin, "-d", domain, "--non-interactive", "--agree-tos", "--redirect"];
    if email.is_empty() {
        argv.push("--register-unsafely-without-email");
    } else {
        argv.extend(["-m", email]);
    }
    run(&argv, OnFailure::HttpOnly)
}

/// Builds the installation plan. Pure: nothing is read from or written to
/// the machine.
pub fn build(answers: &Answers, det: &Detected) -> Result<Plan, PlanError> {
    let root = det.is_root;
    let data_dir = answers.data_dir.clone();
    let port = answers.port;
    if port == 0 {
        return fail("cli-error-port-invalid", &[]);
    }
    if answers.systemd && !root {
        return fail("cli-error-need-root", &[]);
    }
    let service = answers.systemd && det.systemd;
    // The data belongs to the service user whenever there is one: created
    // for the service, or left by an earlier installation (`--no-systemd`
    // as root must not hand existing data over to root).
    let owner = (service || (root && det.user_exists)).then(|| format!("{SERVICE_USER}:{SERVICE_USER}"));
    let mut precheck = None;
    let local = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));
    let public = |port: u16| SocketAddr::from(([0, 0, 0, 0], port));

    let mut config = Config { data_dir: data_dir.clone(), ..Config::default() };
    let mut steps = Vec::new();
    let mut notes = Vec::new();
    let mut proxy_steps = Vec::new();
    let mut manifest = Manifest {
        version: crate::VERSION.to_string(),
        mode: answers.mode.as_str().to_string(),
        data_dir: data_dir.clone(),
        config_path: answers.config_path.clone(),
        ..Manifest::default()
    };
    let mut health_url = format!("http://127.0.0.1:{port}/health");
    let mut wait_cloudflared = false;

    match answers.mode {
        Mode::Ip => {
            config.listen = public(port);
            config.public_url = match (&answers.public_url, &det.primary_ip) {
                (Some(url), _) if !url.trim().is_empty() => url.trim().trim_end_matches('/').to_string(),
                (_, Some(ip)) if port == 80 => format!("http://{ip}"),
                (_, Some(ip)) => format!("http://{ip}:{port}"),
                _ => String::new(),
            };
            notes.push(Message::new("cli-note-plain-http", &[]));
        }
        Mode::Domain => {
            let Some(domain) = proxy::normalize_domain(&answers.domain) else {
                return fail("cli-error-domain-invalid", &[("domain", answers.domain.trim())]);
            };
            let want_https = answers.https != HttpsChoice::Off;
            let reload_apache = |service: &str, control: &str| {
                if det.systemd {
                    run(&["systemctl", "reload-or-restart", service], OnFailure::Abort)
                } else {
                    run(&[control, "graceful"], OnFailure::Warn)
                }
            };
            match choose_front(answers, det)? {
                Front::Nginx(layout) => {
                    config.listen = local(port);
                    config.trusted_proxy = true;
                    let site = match layout {
                        NginxLayout::Sites => PathBuf::from("/etc/nginx/sites-available/memex.conf"),
                        NginxLayout::ConfD => PathBuf::from("/etc/nginx/conf.d/memex.conf"),
                    };
                    proxy_steps.push(Step::WriteFile {
                        path: site.clone(),
                        contents: proxy::nginx_site(&domain, port, det.ipv6),
                        mode: 0o644,
                    });
                    manifest.proxy_files.push(site.clone());
                    if layout == NginxLayout::Sites {
                        let link = PathBuf::from("/etc/nginx/sites-enabled/memex.conf");
                        proxy_steps.push(Step::Link { target: site, link: link.clone() });
                        manifest.proxy_files.push(link);
                    }
                    precheck = Some(Step::Precheck {
                        argv: vec!["nginx".into(), "-t".into()],
                        program: "nginx".into(),
                    });
                    proxy_steps.push(run(&["nginx", "-t"], OnFailure::Rollback));
                    proxy_steps.push(if det.systemd {
                        run(&["systemctl", "reload-or-restart", "nginx"], OnFailure::Abort)
                    } else {
                        run(&["nginx", "-s", "reload"], OnFailure::Warn)
                    });
                    manifest.proxy = Some("nginx".into());
                    if want_https && det.certbot {
                        proxy_steps.push(certbot_step("--nginx", &domain, answers.email.trim()));
                        config.public_url = format!("https://{domain}");
                    } else {
                        config.public_url = format!("http://{domain}");
                        if want_https {
                            notes.push(Message::new(
                                "cli-note-https-manual",
                                &[
                                    ("plugin", "nginx"),
                                    ("domain", &domain),
                                    ("config", &answers.config_path.to_string_lossy()),
                                ],
                            ));
                        }
                    }
                }
                Front::Apache(flavor) => {
                    config.listen = local(port);
                    config.trusted_proxy = true;
                    let (site, service_name) = match flavor {
                        ApacheFlavor::Debian => ("/etc/apache2/sites-available/memex.conf", "apache2"),
                        ApacheFlavor::Rhel => ("/etc/httpd/conf.d/memex.conf", "httpd"),
                    };
                    proxy_steps.push(Step::WriteFile {
                        path: PathBuf::from(site),
                        contents: proxy::apache_vhost(&domain, port),
                        mode: 0o644,
                    });
                    manifest.proxy_files.push(PathBuf::from(site));
                    match flavor {
                        ApacheFlavor::Debian => {
                            proxy_steps.push(run(
                                &["a2enmod", "proxy", "proxy_http", "proxy_wstunnel", "headers", "rewrite"],
                                OnFailure::Abort,
                            ));
                            proxy_steps.push(run(&["a2ensite", "memex"], OnFailure::Abort));
                            proxy_steps.push(run(&["apache2ctl", "configtest"], OnFailure::Rollback));
                        }
                        ApacheFlavor::Rhel => {
                            proxy_steps.push(run(&["apachectl", "configtest"], OnFailure::Rollback));
                            notes.push(Message::new("cli-note-selinux", &[]));
                        }
                    }
                    let control = if flavor == ApacheFlavor::Debian { "apache2ctl" } else { "apachectl" };
                    precheck = Some(Step::Precheck {
                        argv: vec![control.into(), "configtest".into()],
                        program: "Apache".into(),
                    });
                    proxy_steps.push(reload_apache(service_name, control));
                    manifest.proxy = Some(service_name.into());
                    if want_https && det.certbot {
                        proxy_steps.push(certbot_step("--apache", &domain, answers.email.trim()));
                        config.public_url = format!("https://{domain}");
                    } else {
                        config.public_url = format!("http://{domain}");
                        if want_https {
                            notes.push(Message::new(
                                "cli-note-https-manual",
                                &[
                                    ("plugin", "apache"),
                                    ("domain", &domain),
                                    ("config", &answers.config_path.to_string_lossy()),
                                ],
                            ));
                        }
                    }
                }
                Front::Other(program) => {
                    config.listen = local(port);
                    config.trusted_proxy = true;
                    let scheme = if want_https { "https" } else { "http" };
                    config.public_url = format!("{scheme}://{domain}");
                    notes.push(Message::new(
                        "cli-note-other-proxy",
                        &[("program", &program), ("target", &format!("http://127.0.0.1:{port}"))],
                    ));
                }
                Front::Direct => {
                    if want_https {
                        config.listen = public(443);
                        config.tls.mode = TlsMode::Acme;
                        config.tls.domain = domain.clone();
                        config.tls.email = answers.email.trim().to_string();
                        config.public_url = format!("https://{domain}");
                        health_url = format!("https://{domain}/health");
                        notes.push(Message::new("cli-note-acme", &[("domain", &domain)]));
                    } else {
                        config.listen = public(80);
                        config.public_url = format!("http://{domain}");
                        health_url = "http://127.0.0.1:80/health".to_string();
                        notes.push(Message::new("cli-note-plain-http", &[]));
                    }
                }
            }
        }
        Mode::TunnelQuick | Mode::TunnelNamed => {
            config.listen = local(port);
            config.trusted_proxy = true;
            if answers.mode == Mode::TunnelQuick {
                config.tunnel.mode = TunnelMode::Quick;
                notes.push(Message::new("cli-note-quick-tunnel", &[]));
            } else {
                let token = answers.tunnel_token.trim();
                if token.is_empty() || token.chars().any(char::is_whitespace) {
                    return fail("cli-error-token-missing", &[]);
                }
                let Some(hostname) = proxy::normalize_domain(&answers.domain) else {
                    return fail("cli-error-domain-invalid", &[("domain", answers.domain.trim())]);
                };
                config.tunnel.mode = TunnelMode::Named;
                config.tunnel.token = token.to_string();
                config.public_url = format!("https://{hostname}");
                notes.push(Message::new(
                    "cli-note-named-tunnel",
                    &[("hostname", &hostname), ("target", &format!("http://localhost:{port}"))],
                ));
            }
            config.tunnel.cloudflared = match &det.cloudflared {
                Some(existing) => existing.clone(),
                None => {
                    let asset = match det.arch.as_str() {
                        "x86_64" => "cloudflared-linux-amd64",
                        "aarch64" => "cloudflared-linux-arm64",
                        other => return fail("cli-error-arch-unsupported", &[("arch", other)]),
                    };
                    let dest =
                        if root { PathBuf::from(CLOUDFLARED_PATH) } else { data_dir.join("bin/cloudflared") };
                    manifest.cloudflared = Some(dest.clone());
                    wait_cloudflared = true;
                    proxy_steps.push(Step::Download {
                        url: format!(
                            "https://github.com/cloudflare/cloudflared/releases/latest/download/{asset}"
                        ),
                        dest: dest.clone(),
                    });
                    dest
                }
            };
        }
    }

    let privileged_port = config.listen.port() < 1024;
    if privileged_port && !root {
        return fail("cli-error-port-needs-root", &[("port", &config.listen.port().to_string())]);
    }

    // The binary: as root it moves into the data directory, which the
    // service user owns, so that Memex can replace it when updating itself.
    let binary = if root { data_dir.join("bin/memex") } else { det.current_exe.clone() };

    // First of all, before anything is changed.
    steps.extend(precheck);
    if service && !det.user_exists {
        steps.push(Step::CreateUser);
        manifest.created_user = true;
    }
    // The data belongs to the account running Memex, and to no group.
    steps.push(Step::Mkdir { path: data_dir.clone(), mode: 0o700, owner: owner.clone() });
    if root || wait_cloudflared {
        steps.push(Step::Mkdir { path: data_dir.join("bin"), mode: 0o755, owner: owner.clone() });
    }
    if root {
        if det.current_exe != binary {
            steps.push(Step::InstallBinary { from: det.current_exe.clone(), to: binary.clone() });
        }
        steps.push(Step::Link { target: binary.clone(), link: PathBuf::from(LINK_PATH) });
        manifest.binary = Some(binary.clone());
        manifest.link = Some(PathBuf::from(LINK_PATH));
    }
    steps.extend(proxy_steps);
    if let Some(dir) = answers.config_path.parent().filter(|d| !d.as_os_str().is_empty()) {
        steps.push(Step::Mkdir { path: dir.to_path_buf(), mode: 0o755, owner: None });
    }
    steps.push(Step::WriteConfig);
    steps.push(Step::InitData);

    if service {
        let unit = systemd::unit(&UnitSpec {
            binary: binary.clone(),
            config_path: answers.config_path.clone(),
            data_dir: data_dir.clone(),
            user: SERVICE_USER.to_string(),
            privileged_port,
        });
        steps.push(Step::WriteFile { path: PathBuf::from(systemd::UNIT_PATH), contents: unit, mode: 0o644 });
        manifest.unit = Some(PathBuf::from(systemd::UNIT_PATH));
        steps.push(run(&["systemctl", "daemon-reload"], OnFailure::Abort));
        if answers.start {
            steps.push(run(&["systemctl", "enable", "--now", crate::SERVICE_NAME], OnFailure::Abort));
            if det.service_active {
                // Already running (reinstall): pick up the new configuration.
                steps.push(run(&["systemctl", "restart", crate::SERVICE_NAME], OnFailure::Abort));
            }
            steps.push(Step::WaitHealthy);
        } else {
            steps.push(run(&["systemctl", "enable", crate::SERVICE_NAME], OnFailure::Abort));
        }
    } else if answers.systemd {
        notes.push(Message::new("cli-note-no-systemd", &[]));
    }

    // As root the command is on the PATH through the symlink, as in the docs.
    let command = if root { PathBuf::from(LINK_PATH) } else { binary.clone() };
    let serve_command = format!("{} serve --config {}", command.display(), answers.config_path.display());
    Ok(Plan {
        quick_tunnel: config.tunnel.mode == TunnelMode::Quick,
        config,
        config_path: answers.config_path.clone(),
        owner,
        steps,
        notes,
        health_url,
        serve_command,
        service,
        manifest,
    })
}
