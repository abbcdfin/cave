use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum ExtraDir {
    ReadWrite(PathBuf),
    ReadOnly(PathBuf),
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum CliCommand {
    Run(RunOptions),
    Help,
    Version,
    Doctor {
        with_toolchains: Vec<String>,
        without_toolchains: Vec<String>,
        profiles: Vec<String>,
    },
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct RunOptions {
    pub extra_dirs: Vec<ExtraDir>,
    pub agent_cmd: OsString,
    pub agent_args: Vec<OsString>,
    pub no_ssh: bool,
    pub with_toolchains: Vec<String>,
    pub without_toolchains: Vec<String>,
    pub profiles: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    MissingAgentCommand,
    UnknownOption(String),
    MissingOptionValue(String),
    EmptyName(String),
    PathNotFound(PathBuf),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::MissingAgentCommand => {
                write!(
                    f,
                    "Error: missing agent command. Usage: cave [options] <agent> [args...]"
                )
            }
            CliError::UnknownOption(opt) => write!(f, "Error: unknown option '{opt}'"),
            CliError::MissingOptionValue(opt) => {
                if opt == "--with" || opt == "--without" || opt == "--profile" {
                    write!(f, "Error: option '{opt}' requires a name argument")
                } else {
                    write!(f, "Error: option '{opt}' requires a path argument")
                }
            }
            CliError::EmptyName(opt) => {
                write!(f, "Error: empty name in '{opt}'")
            }
            CliError::PathNotFound(path) => {
                write!(f, "Error: path does not exist: {}", path.display())
            }
        }
    }
}

impl std::error::Error for CliError {}

fn parse_name_list(opt: &str, val: OsString) -> Result<Vec<String>, CliError> {
    let val_str = val
        .to_str()
        .ok_or_else(|| CliError::UnknownOption(format!("invalid utf-8 in {opt}")))?;
    let mut names = Vec::new();
    for part in val_str.split(',') {
        if part.is_empty() {
            return Err(CliError::EmptyName(opt.to_string()));
        }
        names.push(part.to_string());
    }
    Ok(names)
}

pub fn parse_args<I, T>(args: I) -> Result<CliCommand, CliError>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut extra_dirs = Vec::new();
    let mut with_toolchains = Vec::new();
    let mut without_toolchains = Vec::new();
    let mut profiles = Vec::new();
    let mut no_ssh = false;
    let mut is_doctor = false;

    while let Some(arg) = iter.next() {
        let s = arg.to_str();
        match s {
            Some("--help") | Some("-h") => return Ok(CliCommand::Help),
            Some("--version") | Some("-V") => return Ok(CliCommand::Version),
            Some("--doctor") => is_doctor = true,
            Some("--no-ssh") => no_ssh = true,
            Some("--with") => {
                let val = iter
                    .next()
                    .ok_or_else(|| CliError::MissingOptionValue("--with".into()))?;
                with_toolchains.extend(parse_name_list("--with", val)?);
            }
            Some("--without") => {
                let val = iter
                    .next()
                    .ok_or_else(|| CliError::MissingOptionValue("--without".into()))?;
                without_toolchains.extend(parse_name_list("--without", val)?);
            }
            Some("--profile") => {
                let val = iter
                    .next()
                    .ok_or_else(|| CliError::MissingOptionValue("--profile".into()))?;
                profiles.extend(parse_name_list("--profile", val)?);
            }
            Some("--dir") => {
                let val = iter
                    .next()
                    .ok_or_else(|| CliError::MissingOptionValue("--dir".into()))?;
                let path = PathBuf::from(val);
                validate_path(&path)?;
                check_warning(&path);
                extra_dirs.push(ExtraDir::ReadWrite(path));
            }
            Some("--ro-dir") => {
                let val = iter
                    .next()
                    .ok_or_else(|| CliError::MissingOptionValue("--ro-dir".into()))?;
                let path = PathBuf::from(val);
                validate_path(&path)?;
                check_warning(&path);
                extra_dirs.push(ExtraDir::ReadOnly(path));
            }
            Some("--") => {
                if is_doctor {
                    return Ok(CliCommand::Doctor {
                        with_toolchains,
                        without_toolchains,
                        profiles,
                    });
                }
                let agent_cmd = iter
                    .next()
                    .ok_or(CliError::MissingAgentCommand)?;
                let agent_args = iter.collect();
                return Ok(CliCommand::Run(RunOptions {
                    extra_dirs,
                    agent_cmd,
                    agent_args,
                    no_ssh,
                    with_toolchains,
                    without_toolchains,
                    profiles,
                }));
            }
            Some(opt) if opt.starts_with('-') => {
                return Err(CliError::UnknownOption(opt.to_string()));
            }
            _ => {
                if is_doctor {
                    return Ok(CliCommand::Doctor {
                        with_toolchains,
                        without_toolchains,
                        profiles,
                    });
                }
                let agent_cmd = arg;
                let agent_args = iter.collect();
                return Ok(CliCommand::Run(RunOptions {
                    extra_dirs,
                    agent_cmd,
                    agent_args,
                    no_ssh,
                    with_toolchains,
                    without_toolchains,
                    profiles,
                }));
            }
        }
    }

    if is_doctor {
        Ok(CliCommand::Doctor {
            with_toolchains,
            without_toolchains,
            profiles,
        })
    } else {
        Err(CliError::MissingAgentCommand)
    }
}

fn validate_path(path: &Path) -> Result<(), CliError> {
    if !path.exists() {
        Err(CliError::PathNotFound(path.to_path_buf()))
    } else {
        Ok(())
    }
}

pub fn check_warning(path: &Path) {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if canonical == Path::new("/") {
        eprintln!("Warning: --dir / exposes the host root filesystem, defeating sandbox boundaries.");
    } else if let Ok(home) = std::env::var("HOME") {
        let canonical_home = fs::canonicalize(&home).unwrap_or_else(|_| PathBuf::from(home));
        if canonical == canonical_home {
            eprintln!(
                "Warning: --dir {} exposes the entire host home directory, defeating sandbox boundaries.",
                path.display()
            );
        }
    }
}

pub fn print_help() {
    println!(
        r#"cave — Transparent sandbox runner for coding agents in YOLO mode

Usage:
    cave [cave-options] <agent> [args...]

Options:
    --dir PATH       Mount PATH read-write at its host path (repeatable)
    --ro-dir PATH    Mount PATH read-only at its host path (repeatable)
    --profile NAME   Add agent profile NAME (repeatable, comma-separated)
    --with NAME      Enable toolchain NAME (repeatable, comma-separated)
    --without NAME   Disable default toolchain NAME (repeatable, comma-separated)
    --no-ssh         Disable forwarding the host SSH agent socket
    --doctor         Check system prerequisites and sandbox capabilities
    -h, --help       Print help information
    -V, --version    Print version information

Examples:
    cave claude --dangerously-skip-permissions
    cave claude -c
    cave --dir /tmp claude
    cave --ro-dir /opt/libs aider
"#
    );
}

pub fn format_version(pkg_version: &str, git_describe: Option<&str>) -> String {
    match git_describe {
        Some(desc) if !desc.trim().is_empty() => format!("cave {} ({})", pkg_version, desc.trim()),
        _ => format!("cave {}", pkg_version),
    }
}

pub fn print_version() {
    println!(
        "{}",
        format_version(env!("CARGO_PKG_VERSION"), option_env!("CAVE_GIT_DESCRIBE"))
    );
}

fn print_doctor_entry(
    label: &str,
    raw: &str,
    status: &crate::policy::EntryResolution,
    perm_tag: &str,
    missing: crate::policy::MissingBehavior,
    ok: &mut bool,
) {
    use crate::policy::{EntryResolution, MissingBehavior};
    match status {
        EntryResolution::Found(p) => {
            println!("    [OK] {label}: '{raw}' -> {} ({perm_tag})", p.display());
        }
        EntryResolution::InvalidRootOrHome(p) => {
            println!(
                "    [FAIL] {label}: '{raw}' -> {} (resolves to /, $HOME, or a folder containing $HOME)",
                p.display()
            );
            *ok = false;
        }
        EntryResolution::Unresolved => match missing {
            MissingBehavior::Fatal => {
                println!("    [FAIL] {label}: '{raw}' (does not resolve)");
                *ok = false;
            }
            MissingBehavior::WarnAndSkip | MissingBehavior::Create | MissingBehavior::SkipSilently => {
                println!("    [WARN] {label}: '{raw}' (does not resolve, skipped)");
            }
        },
        EntryResolution::Missing(p) => match missing {
            MissingBehavior::Fatal => {
                println!("    [FAIL] {label}: '{raw}' -> {} (not found)", p.display());
                *ok = false;
            }
            MissingBehavior::WarnAndSkip => {
                println!(
                    "    [WARN] {label}: '{raw}' -> {} (missing on host, skipped)",
                    p.display()
                );
            }
            MissingBehavior::Create => {
                println!(
                    "    [OK] {label}: '{raw}' -> {} (missing on host, will be created, RW)",
                    p.display()
                );
            }
            MissingBehavior::SkipSilently => {
                println!(
                    "    [OK] {label}: '{raw}' -> {} (missing on host, skipped silently)",
                    p.display()
                );
            }
        },
    }
}

fn print_doctor_socket(
    raw: &str,
    status: &crate::policy::SocketResolution,
    ok: &mut bool,
) {
    use crate::policy::{expand_string, SocketResolution, SystemLookup};

    let expanded = expand_string(raw, &SystemLookup);
    let endpoint_label = match expanded.as_deref() {
        Some(ep) if ep != raw => format!("'{raw}' ({ep})"),
        _ => format!("'{raw}'"),
    };

    match status {
        SocketResolution::UnixFound(p) => match std::os::unix::net::UnixStream::connect(p) {
            Ok(_) => {
                println!(
                    "    [OK] socket: {endpoint_label} -> {} (RO, connect OK)",
                    p.display()
                );
            }
            Err(e) => {
                println!(
                    "    [WARN] socket: {endpoint_label} -> {} (RO, connect failed: {e})",
                    p.display()
                );
            }
        },
        SocketResolution::UnixMissing(p) => {
            println!(
                "    [WARN] socket: {endpoint_label} -> {} (missing or not a socket, skipped)",
                p.display()
            );
        }
        SocketResolution::NonUnix(ep) => {
            println!("    [OK] socket: '{raw}' -> {ep} (not mounted; non-unix endpoint)");
        }
        SocketResolution::Unresolved => {
            if let Some(ep) = expanded {
                println!(
                    "    [WARN] socket: '{raw}' ({ep}) (does not resolve as socket URI, skipped)"
                );
            } else {
                println!("    [WARN] socket: '{raw}' (does not resolve, skipped)");
            }
        }
        SocketResolution::InvalidRootOrHome(p) => {
            println!(
                "    [FAIL] socket: {endpoint_label} -> {} (resolves to /, $HOME, or a folder containing $HOME)",
                p.display()
            );
            *ok = false;
        }
    }
}

pub fn run_doctor(
    with_toolchains: &[String],
    without_toolchains: &[String],
    profiles: &[String],
) -> bool {
    println!("cave doctor: inspecting system prerequisites and sandbox environment...\n");
    let mut ok = true;

    // 1. Check bwrap binary
    match crate::bwrap::check_bwrap_available() {
        Ok(path) => println!("  [OK] bubblewrap found at {}", path.display()),
        Err(e) => {
            println!("  [FAIL] bubblewrap: {e}");
            ok = false;
        }
    }

    // 2. Check unprivileged user namespaces sysctls
    let userns_proc = Path::new("/proc/sys/kernel/unprivileged_userns_clone");
    if userns_proc.exists() {
        if let Ok(val) = fs::read_to_string(userns_proc) {
            if val.trim() == "1" {
                println!("  [OK] unprivileged user namespaces enabled (/proc/sys/kernel/unprivileged_userns_clone)");
            } else {
                println!("  [WARN] /proc/sys/kernel/unprivileged_userns_clone is {}", val.trim());
            }
        }
    } else {
        println!("  [OK] unprivileged user namespaces available (unprivileged_userns_clone procfs absent)");
    }

    // Ubuntu 24.04 AppArmor restriction
    let apparmor_userns = Path::new("/proc/sys/kernel/apparmor_restrict_unprivileged_userns");
    if let Ok(val) = fs::read_to_string(apparmor_userns) {
        if val.trim() == "1" {
            println!("  [WARN] /proc/sys/kernel/apparmor_restrict_unprivileged_userns is 1 (AppArmor may restrict user namespaces)");
        } else {
            println!("  [OK] AppArmor unprivileged user namespace restriction disabled");
        }
    }

    // 3. Check HOME
    let home_path = if let Ok(home) = std::env::var("HOME") {
        println!("  [OK] HOME directory: {home}");
        Some(PathBuf::from(home))
    } else {
        println!("  [FAIL] HOME environment variable is not set");
        ok = false;
        None
    };

    // 4. Check /var/run is a symlink to /run (Docker socket leak check under --without docker)
    let var_run = Path::new("/var/run");
    if let Ok(meta) = fs::symlink_metadata(var_run) {
        if meta.file_type().is_symlink() {
            println!(
                "  [OK] /var/run is a symlink to /run (keeps Docker socket hidden under --without docker)"
            );
        } else {
            println!(
                "  [WARN] /var/run is a real directory, not a symlink! Read-only /var bind may expose host Docker socket even under --without docker."
            );
        }
    } else {
        println!("  [OK] /var/run is absent or inaccessible");
    }

    // 5. Test DNS configuration and resolution inside sandbox
    let effective_config = if let Some(ref home) = home_path {
        match crate::policy::load_effective_config(home) {
            Ok(c) => Some(c),
            Err(e) => {
                println!("  [FAIL] Failed to load configuration: {e}");
                ok = false;
                None
            }
        }
    } else {
        None
    };

    if let (Some(home), Some(config)) = (&home_path, &effective_config) {
        let bwrap_res = crate::bwrap::check_bwrap_available();
        if let Ok(ref bwrap_bin) = bwrap_res {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
            let uid = unsafe { libc::getuid() };

            // 5a. Require nameserver line in sandboxed /etc/resolv.conf (offline-capable)
            let test_opts = RunOptions {
                extra_dirs: vec![],
                agent_cmd: std::ffi::OsString::from("sh"),
                agent_args: vec![
                    std::ffi::OsString::from("-c"),
                    std::ffi::OsString::from("grep -E '^[[:space:]]*nameserver[[:space:]]+' /etc/resolv.conf"),
                ],
                no_ssh: false,
                with_toolchains: vec![],
                without_toolchains: vec![],
                profiles: vec![],
            };
            let plan = crate::policy::build_mount_plan(&test_opts, home, &cwd, uid, config, None, &[], &[]);
            let bwrap_args = crate::bwrap::render_args(&plan, &test_opts.agent_cmd, &test_opts.agent_args);
            let check_output = std::process::Command::new(bwrap_bin)
                .args(&bwrap_args)
                .output();
            match check_output {
                Ok(out) if out.status.success() => {
                    println!("  [OK] sandbox /etc/resolv.conf contains configured nameserver");

                    // 5b. Optional probe for external DNS resolution (warning only if offline, timeout 3s)
                    let ext_opts = RunOptions {
                        extra_dirs: vec![],
                        agent_cmd: std::ffi::OsString::from("sh"),
                        agent_args: vec![
                            std::ffi::OsString::from("-c"),
                            std::ffi::OsString::from("timeout 3 sh -c 'getent ahostsv4 anthropic.com >/dev/null 2>&1 || getent ahostsv4 dns.google >/dev/null 2>&1'"),
                        ],
                        no_ssh: false,
                        with_toolchains: vec![],
                        without_toolchains: vec![],
                        profiles: vec![],
                    };
                    let ext_plan = crate::policy::build_mount_plan(&ext_opts, home, &cwd, uid, config, None, &[], &[]);
                    let ext_args = crate::bwrap::render_args(&ext_plan, &ext_opts.agent_cmd, &ext_opts.agent_args);
                    if let Ok(ext_out) = std::process::Command::new(bwrap_bin).args(&ext_args).output() {
                        if ext_out.status.success() {
                            println!("  [OK] external DNS lookup verified");
                        } else {
                            println!("  [WARN] external DNS lookup failed (offline or network blocked)");
                        }
                    }
                }
                Ok(_) => {
                    println!("  [FAIL] sandbox /etc/resolv.conf has no nameserver configured");
                    ok = false;
                }
                Err(e) => {
                    println!("  [FAIL] sandbox DNS check failed to execute: {e}");
                    ok = false;
                }
            }

            // 6. Test SSH configuration and agent forwarding inside sandbox (optional, warnings only)
            if crate::bwrap::which_binary("ssh").is_none() {
                println!("  [WARN] ssh not found on PATH (ssh config check skipped)");
            } else {
                let ssh_cfg_opts = RunOptions {
                    extra_dirs: vec![],
                    agent_cmd: std::ffi::OsString::from("ssh"),
                    agent_args: vec![
                        std::ffi::OsString::from("-G"),
                        std::ffi::OsString::from("github.com"),
                    ],
                    no_ssh: false,
                    with_toolchains: vec![],
                    without_toolchains: vec![],
                    profiles: vec![],
                };
                let ssh_cfg_plan = crate::policy::build_mount_plan(&ssh_cfg_opts, home, &cwd, uid, config, None, &[], &[]);
                let ssh_cfg_args = crate::bwrap::render_args(&ssh_cfg_plan, &ssh_cfg_opts.agent_cmd, &ssh_cfg_opts.agent_args);
                match std::process::Command::new(bwrap_bin).args(&ssh_cfg_args).output() {
                    Ok(out) if out.status.success() => {
                        println!("  [OK] ssh configuration parses cleanly inside sandbox");
                    }
                    Ok(out) => {
                        let err_line = String::from_utf8_lossy(&out.stderr)
                            .lines()
                            .next()
                            .unwrap_or("unknown error")
                            .to_string();
                        println!("  [WARN] ssh cannot parse its config inside the sandbox: {err_line}");
                    }
                    Err(e) => {
                        println!("  [WARN] failed to run ssh -G inside sandbox: {e}");
                    }
                }
            }

            if crate::bwrap::which_binary("ssh-add").is_none() {
                println!("  [WARN] ssh-add not found on PATH (SSH agent check skipped)");
            } else {
                match crate::policy::resolve_ssh_socket() {
                    crate::policy::SshSocket::Unset => {
                        println!("  [WARN] host SSH_AUTH_SOCK is unset (SSH agent forwarding not available)");
                    }
                    crate::policy::SshSocket::Stale(ref sock_path) => {
                        println!(
                            "  [WARN] host SSH_AUTH_SOCK points to a missing socket ({})",
                            sock_path.display()
                        );
                    }
                    crate::policy::SshSocket::Valid(ref sock_path) => {
                        let ssh_opts = RunOptions {
                            extra_dirs: vec![],
                            agent_cmd: std::ffi::OsString::from("ssh-add"),
                            agent_args: vec![std::ffi::OsString::from("-l")],
                            no_ssh: false,
                            with_toolchains: vec![],
                            without_toolchains: vec![],
                            profiles: vec![],
                        };
                        let ssh_plan = crate::policy::build_mount_plan(
                            &ssh_opts,
                            home,
                            &cwd,
                            uid,
                            config,
                            Some(sock_path),
                            &[],
                            &[],
                        );
                        let ssh_args = crate::bwrap::render_args(
                            &ssh_plan,
                            &ssh_opts.agent_cmd,
                            &ssh_opts.agent_args,
                        );
                        match std::process::Command::new(bwrap_bin).args(&ssh_args).output() {
                            Ok(out) => match out.status.code() {
                                Some(0) => {
                                    let out_str = String::from_utf8_lossy(&out.stdout);
                                    let count = out_str.lines().filter(|l| !l.trim().is_empty()).count();
                                    println!(
                                        "  [OK] SSH agent forwarded into sandbox ({} {} loaded)",
                                        count,
                                        if count == 1 { "key" } else { "keys" }
                                    );
                                }
                                Some(1) => {
                                    println!(
                                        "  [WARN] SSH agent forwarded into sandbox, but no keys are loaded"
                                    );
                                }
                                Some(2) => {
                                    println!(
                                        "  [WARN] SSH agent connection failed inside sandbox (exit code 2)"
                                    );
                                }
                                other => {
                                    println!(
                                        "  [WARN] SSH agent check returned unexpected exit status: {:?}",
                                        other
                                    );
                                }
                            },
                            Err(e) => {
                                println!("  [WARN] failed to run ssh-add inside sandbox: {e}");
                            }
                        }
                    }
                }
            }
        }
    }

    // 7. Print loaded configuration sources and effective merged table
    println!();
    if let Some(ref config) = effective_config {
        println!("Loaded configuration sources:");
        for src in &config.sources {
            println!("  - {src}");
        }
        println!();
        println!("Effective merged configuration:");
        println!("  Defaults:");
        println!("    ro_system ({} paths): {:?}", config.defaults.ro_system.len(), config.defaults.ro_system);
        println!("    ro_home   ({} paths): {:?}", config.defaults.ro_home.len(), config.defaults.ro_home);
        println!("    rw_cache  ({} paths): {:?}", config.defaults.rw_cache.len(), config.defaults.rw_cache);
        println!("    tmpfs     ({} paths): {:?}", config.defaults.tmpfs.len(), config.defaults.tmpfs);
        println!("  Profiles:");
        let mut profile_names: Vec<_> = config.profiles.keys().collect();
        profile_names.sort();
        for name in profile_names {
            let prof = &config.profiles[name];
            println!("    [{name}]");
            if !prof.runtime.is_empty() {
                println!("      runtime (RO): {:?}", prof.runtime);
            }
            if !prof.state.is_empty() {
                let state_repr: Vec<_> = prof.state.iter().map(|s| format!("{} ({})", s.path, s.kind)).collect();
                println!("      state   (RW): {:?}", state_repr);
            }
        }
        if !config.toolchains.is_empty() {
            println!("  Toolchains:");
            let mut tc_names: Vec<_> = config.toolchains.keys().collect();
            tc_names.sort();
            for name in tc_names {
                let tc = &config.toolchains[name];
                if tc.default {
                    println!("    [{name}] (on by default)");
                } else {
                    println!("    [{name}]");
                }
                println!("      default:   {}", tc.default);
                if !tc.requires.is_empty() {
                    println!("      requires:  {:?}", tc.requires);
                }
                if !tc.rw_cache.is_empty() {
                    println!("      rw_cache:  {:?}", tc.rw_cache);
                }
                if !tc.runtime.is_empty() {
                    println!("      runtime:   {:?}", tc.runtime);
                }
                if !tc.sockets.is_empty() {
                    println!("      sockets:   {:?}", tc.sockets);
                }
                if !tc.check_tcp.is_empty() {
                    let tcp_repr: Vec<_> = tc.check_tcp.iter().map(|t| format!("{} ({})", t.addr, t.hint)).collect();
                    println!("      check_tcp: {:?}", tcp_repr);
                }
            }
        }
    }

    // 8. Toolchain diagnostics (same selection as a session: default + --with, minus --without)
    if let (Some(home), Some(config)) = (&home_path, &effective_config) {
        match crate::policy::select_toolchains(with_toolchains, without_toolchains, config) {
            Err(err) => {
                println!();
                println!("Toolchain diagnostics:");
                let msg = err.strip_prefix("Error: ").unwrap_or(&err);
                println!("  [FAIL] {msg}");
                ok = false;
            }
            Ok(selected) if !selected.is_empty() => {
                println!();
                println!("Toolchain diagnostics:");
                for sel in &selected {
                    let name = &sel.name;
                    let tc = &config.toolchains[name];
                    let origin = match (tc.default, sel.explicit) {
                        (true, false) => "on by default",
                        (true, true) => "on by default, --with",
                        (false, true) => "--with",
                        (false, false) => "selected",
                    };
                    println!("  Toolchain '{name}' ({origin}):");
                    let report = crate::policy::resolve_toolchain(
                        name,
                        tc,
                        home,
                        &crate::policy::SystemLookup,
                    );

                    let req_missing = if sel.explicit {
                        crate::policy::MissingBehavior::Fatal
                    } else {
                        crate::policy::MissingBehavior::WarnAndSkip
                    };
                    for req in &report.requires {
                        print_doctor_entry(
                            "requires",
                            &req.raw,
                            &req.status,
                            "found",
                            req_missing,
                            &mut ok,
                        );
                    }

                    if !sel.explicit
                        && report.requires.iter().any(|req| {
                            matches!(
                                req.status,
                                crate::policy::EntryResolution::Unresolved
                                    | crate::policy::EntryResolution::Missing(_)
                            )
                        })
                    {
                        println!(
                            "    [WARN] toolchain '{name}' skipped (default toolchain requirements not met)"
                        );
                        continue;
                    }

                    for entry in &report.rw_cache {
                        print_doctor_entry(
                            "rw_cache",
                            &entry.raw,
                            &entry.status,
                            "exists, RW",
                            crate::policy::MissingBehavior::WarnAndSkip,
                            &mut ok,
                        );
                    }
                    for entry in &report.runtime {
                        print_doctor_entry(
                            "runtime",
                            &entry.raw,
                            &entry.status,
                            "exists, RO",
                            crate::policy::MissingBehavior::WarnAndSkip,
                            &mut ok,
                        );
                    }
                    for entry in &report.sockets {
                        print_doctor_socket(&entry.raw, &entry.status, &mut ok);
                    }

                    for tcp in &tc.check_tcp {
                        if crate::policy::check_tcp_port(&tcp.addr, 50) {
                            println!("    [OK] check_tcp: {} (reachable)", tcp.addr);
                        } else {
                            println!(
                                "    [WARN] check_tcp: {} (not listening; {})",
                                tcp.addr, tcp.hint
                            );
                        }
                    }
                }
            }
            Ok(_) => {}
        }
    }

    // 9. Profile diagnostics if requested via --profile
    if !profiles.is_empty() {
        println!();
        println!("Requested profile diagnostics (--profile):");
        if let (Some(home), Some(config)) = (&home_path, &effective_config) {
            for name in profiles {
                if let Some(prof) = config.profiles.get(name) {
                    println!("  Profile '{name}':");
                    let report = crate::policy::resolve_profile(name, prof, home, &crate::policy::SystemLookup);
                    for entry in &report.state {
                        print_doctor_entry(
                            "state",
                            &entry.raw,
                            &entry.status,
                            "exists, RW",
                            crate::policy::MissingBehavior::Create,
                            &mut ok,
                        );
                    }
                    for entry in &report.runtime {
                        print_doctor_entry(
                            "runtime",
                            &entry.raw,
                            &entry.status,
                            "exists, RO",
                            crate::policy::MissingBehavior::SkipSilently,
                            &mut ok,
                        );
                    }
                } else {
                    println!("  [FAIL] unknown profile '{name}'");
                    ok = false;
                }
            }
        }
    }

    println!();
    if ok {
        println!("System is ready to run cave.");
    } else {
        println!("Some prerequisites are missing. Please address the errors above.");
    }

    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_version() {
        // Tagged describe
        assert_eq!(
            format_version("0.2.0", Some("v0.2.0-3-g1a2b3c4")),
            "cave 0.2.0 (v0.2.0-3-g1a2b3c4)"
        );
        // Before first tag (hash only)
        assert_eq!(
            format_version("0.1.0", Some("ac678da")),
            "cave 0.1.0 (ac678da)"
        );
        // With uncommitted changes (-dirty suffix)
        assert_eq!(
            format_version("0.2.0", Some("v0.2.0-3-g1a2b3c4-dirty")),
            "cave 0.2.0 (v0.2.0-3-g1a2b3c4-dirty)"
        );
        // No git metadata (None)
        assert_eq!(format_version("0.2.0", None), "cave 0.2.0");
        // Empty git metadata (trimmed)
        assert_eq!(format_version("0.2.0", Some("   ")), "cave 0.2.0");
    }

    #[test]
    fn test_help_version_doctor() {
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["-h"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["--version"]).unwrap(), CliCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), CliCommand::Version);
        assert_eq!(
            parse_args(["--doctor"]).unwrap(),
            CliCommand::Doctor {
                with_toolchains: vec![],
                without_toolchains: vec![],
                profiles: vec![],
            }
        );
    }

    #[test]
    fn test_parse_args_with_toolchains() {
        let args = ["--with", "flutter", "claude"];
        let cmd = parse_args(args).unwrap();
        match cmd {
            CliCommand::Run(opts) => {
                assert_eq!(opts.agent_cmd, OsString::from("claude"));
                assert_eq!(opts.with_toolchains, vec!["flutter"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }

        let args = ["--with", "flutter", "--with", "node", "claude"];
        let cmd = parse_args(args).unwrap();
        match cmd {
            CliCommand::Run(opts) => {
                assert_eq!(opts.with_toolchains, vec!["flutter", "node"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }

        let args = ["--doctor", "--with", "flutter"];
        let cmd = parse_args(args).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Doctor {
                with_toolchains: vec!["flutter".into()],
                without_toolchains: vec![],
                profiles: vec![],
            }
        );

        let args = ["--with", "flutter", "--doctor"];
        let cmd = parse_args(args).unwrap();
        assert_eq!(
            cmd,
            CliCommand::Doctor {
                with_toolchains: vec!["flutter".into()],
                without_toolchains: vec![],
                profiles: vec![],
            }
        );

        assert_eq!(
            parse_args(["--with"]).unwrap_err(),
            CliError::MissingOptionValue("--with".into())
        );

        // Comma-separated --with equals repeated --with
        assert_eq!(
            parse_args(["--with", "flutter,node", "claude"]).unwrap(),
            parse_args(["--with", "flutter", "--with", "node", "claude"]).unwrap()
        );

        // Empty name in --with fails
        for empty_case in ["", "flutter,,node", ",flutter", "flutter,"] {
            assert_eq!(
                parse_args(["--with", empty_case, "claude"]).unwrap_err(),
                CliError::EmptyName("--with".into())
            );
        }

        // Spaces are not trimmed
        match parse_args(["--with", "flutter, node", "claude"]).unwrap() {
            CliCommand::Run(opts) => {
                assert_eq!(opts.with_toolchains, vec!["flutter", " node"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }
    }

    #[test]
    fn test_parse_args_profiles() {
        let cmd_comma = parse_args(["--profile", "claude,codex", "tmux"]).unwrap();
        let cmd_repeat = parse_args(["--profile", "claude", "--profile", "codex", "tmux"]).unwrap();
        assert_eq!(cmd_comma, cmd_repeat);
        match cmd_comma {
            CliCommand::Run(opts) => {
                assert_eq!(opts.agent_cmd, OsString::from("tmux"));
                assert_eq!(opts.profiles, vec!["claude", "codex"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }

        assert_eq!(
            parse_args(["--doctor", "--profile", "claude,codex"]).unwrap(),
            CliCommand::Doctor {
                with_toolchains: vec![],
                without_toolchains: vec![],
                profiles: vec!["claude".into(), "codex".into()],
            }
        );

        assert_eq!(
            parse_args(["--profile"]).unwrap_err(),
            CliError::MissingOptionValue("--profile".into())
        );

        for empty_case in ["", "claude,,codex", ",claude", "claude,"] {
            assert_eq!(
                parse_args(["--profile", empty_case, "tmux"]).unwrap_err(),
                CliError::EmptyName("--profile".into())
            );
        }

        // Spaces are not trimmed
        match parse_args(["--profile", "claude, codex", "tmux"]).unwrap() {
            CliCommand::Run(opts) => {
                assert_eq!(opts.profiles, vec!["claude", " codex"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }
    }

    #[test]
    fn test_parse_args_without_toolchains() {
        let cmd_single = parse_args(["--without", "docker", "claude"]).unwrap();
        match cmd_single {
            CliCommand::Run(opts) => {
                assert_eq!(opts.agent_cmd, OsString::from("claude"));
                assert_eq!(opts.without_toolchains, vec!["docker"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }

        let cmd_comma = parse_args(["--without", "docker,flutter", "claude"]).unwrap();
        let cmd_repeat =
            parse_args(["--without", "docker", "--without", "flutter", "claude"]).unwrap();
        assert_eq!(cmd_comma, cmd_repeat);
        match cmd_comma {
            CliCommand::Run(opts) => {
                assert_eq!(opts.without_toolchains, vec!["docker", "flutter"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }

        assert_eq!(
            parse_args(["--doctor", "--without", "docker"]).unwrap(),
            CliCommand::Doctor {
                with_toolchains: vec![],
                without_toolchains: vec!["docker".into()],
                profiles: vec![],
            }
        );

        assert_eq!(
            parse_args(["--without"]).unwrap_err(),
            CliError::MissingOptionValue("--without".into())
        );

        for empty_case in ["", "docker,,flutter", ",docker", "docker,"] {
            assert_eq!(
                parse_args(["--without", empty_case, "claude"]).unwrap_err(),
                CliError::EmptyName("--without".into())
            );
        }

        // Spaces are not trimmed
        match parse_args(["--without", "docker, flutter", "claude"]).unwrap() {
            CliCommand::Run(opts) => {
                assert_eq!(opts.without_toolchains, vec!["docker", " flutter"]);
            }
            _ => panic!("Expected CliCommand::Run"),
        }
    }

    #[test]
    fn test_preserves_command_line_order() {
        let args = ["--ro-dir", "/usr", "--dir", "/tmp", "claude", "--flag"];
        let cmd = parse_args(args).unwrap();
        match cmd {
            CliCommand::Run(opts) => {
                assert_eq!(
                    opts.extra_dirs,
                    vec![
                        ExtraDir::ReadOnly(PathBuf::from("/usr")),
                        ExtraDir::ReadWrite(PathBuf::from("/tmp")),
                    ]
                );
                assert_eq!(opts.agent_cmd, OsString::from("claude"));
                assert_eq!(opts.agent_args, vec![OsString::from("--flag")]);
                assert!(!opts.no_ssh);
            }
            _ => panic!("Expected CliCommand::Run"),
        }
    }

    #[test]
    fn test_parse_args_no_ssh() {
        let args = ["--no-ssh", "claude"];
        let cmd = parse_args(args).unwrap();
        match cmd {
            CliCommand::Run(opts) => {
                assert_eq!(opts.agent_cmd, OsString::from("claude"));
                assert!(opts.no_ssh);
            }
            _ => panic!("Expected CliCommand::Run"),
        }
    }

    #[test]
    fn test_parse_args_no_ssh_after_agent() {
        let args = ["git", "commit", "--no-ssh"];
        let cmd = parse_args(args).unwrap();
        match cmd {
            CliCommand::Run(opts) => {
                assert_eq!(opts.agent_cmd, OsString::from("git"));
                assert_eq!(
                    opts.agent_args,
                    vec![OsString::from("commit"), OsString::from("--no-ssh")]
                );
                assert!(!opts.no_ssh);
            }
            _ => panic!("Expected CliCommand::Run"),
        }
    }

    #[test]
    fn test_preserves_raw_os_string_bytes() {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let non_utf8_arg = OsString::from_vec(vec![b'x', 0xff]);
            let args = vec![OsString::from("claude"), non_utf8_arg.clone()];
            let cmd = parse_args(args).unwrap();
            match cmd {
                CliCommand::Run(opts) => {
                    assert_eq!(opts.agent_args[0], non_utf8_arg);
                }
                _ => panic!("Expected CliCommand::Run"),
            }
        }
    }

    #[test]
    fn test_missing_agent_command() {
        assert_eq!(
            parse_args::<_, OsString>([]).unwrap_err(),
            CliError::MissingAgentCommand
        );
        assert_eq!(
            parse_args(["--dir", "/tmp"]).unwrap_err(),
            CliError::MissingAgentCommand
        );
    }

    #[test]
    fn test_unknown_option() {
        assert_eq!(
            parse_args(["--bogus", "claude"]).unwrap_err(),
            CliError::UnknownOption("--bogus".into())
        );
    }

    #[test]
    fn test_missing_option_value() {
        assert_eq!(
            parse_args(["--dir"]).unwrap_err(),
            CliError::MissingOptionValue("--dir".into())
        );
        assert_eq!(
            parse_args(["--ro-dir"]).unwrap_err(),
            CliError::MissingOptionValue("--ro-dir".into())
        );
    }

    #[test]
    fn test_nonexistent_path() {
        let bad_path = "/nonexistent_path_xyz_123456";
        assert_eq!(
            parse_args(["--dir", bad_path, "claude"]).unwrap_err(),
            CliError::PathNotFound(PathBuf::from(bad_path))
        );
    }
}
