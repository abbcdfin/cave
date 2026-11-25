use crate::cli::{ExtraDir, RunOptions};
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountKind {
    BindReadWrite,
    BindReadOnly,
    Tmpfs,
    Proc,
    Dev,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub host_path: Option<PathBuf>,
    pub target_path: PathBuf,
    pub kind: MountKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountPlan {
    pub mounts: Vec<MountEntry>,
    pub set_env: Vec<(String, String)>,
    pub unset_env: Vec<String>,
    pub workdir: PathBuf,
    pub uid: u32,
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct TcpCheckConfig {
    pub addr: String,
    pub hint: String,
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct ToolchainConfig {
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub rw_cache: Vec<String>,
    #[serde(default)]
    pub runtime: Vec<String>,
    #[serde(default)]
    pub sockets: Vec<String>,
    #[serde(default)]
    pub check_tcp: Vec<TcpCheckConfig>,
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct UserToolchainConfig {
    #[serde(default)]
    pub default: Option<bool>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub rw_cache: Vec<String>,
    #[serde(default)]
    pub runtime: Vec<String>,
    #[serde(default)]
    pub sockets: Vec<String>,
    #[serde(default)]
    pub check_tcp: Vec<TcpCheckConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedToolchain {
    pub name: String,
    pub rw_cache: Vec<PathBuf>,
    pub runtime: Vec<PathBuf>,
    pub sockets: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStateEntry {
    pub path: PathBuf,
    pub kind: String,
    pub init: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProfile {
    pub name: String,
    pub state: Vec<ResolvedStateEntry>,
    pub runtime: Vec<PathBuf>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ConfigData {
    pub defaults: DefaultsConfig,
    #[serde(default)]
    pub profiles: HashMap<String, AgentProfileConfig>,
    #[serde(default)]
    pub toolchains: HashMap<String, ToolchainConfig>,
    #[serde(default)]
    pub sources: Vec<String>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct UserConfigData {
    #[serde(default)]
    pub defaults: Option<UserDefaultsConfig>,
    #[serde(default)]
    pub profiles: HashMap<String, UserAgentProfileConfig>,
    #[serde(default)]
    pub toolchains: HashMap<String, UserToolchainConfig>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct UserDefaultsConfig {
    #[serde(default)]
    pub ro_system: Vec<String>,
    #[serde(default)]
    pub ro_home: Vec<String>,
    #[serde(default)]
    pub rw_cache: Vec<String>,
    #[serde(default)]
    pub tmpfs: Vec<String>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct UserAgentProfileConfig {
    #[serde(default)]
    pub state: Vec<StateEntry>,
    #[serde(default)]
    pub runtime: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct DefaultsConfig {
    pub ro_system: Vec<String>,
    pub ro_home: Vec<String>,
    pub rw_cache: Vec<String>,
    pub tmpfs: Vec<String>,
}

/// Declared host state entry for an agent.
///
/// NOTE on single-file bind mounts vs kernel rename:
/// When a single file (e.g. `~/.claude.json`) is bind-mounted directly, Linux VFS treats
/// that path inside the mount namespace as an active mount point. Any process inside the
/// sandbox attempting an atomic file replacement via `rename(temp, target)` will receive
/// `EBUSY`. Claude Code updates config in-place (`open(O_WRONLY|O_TRUNC)`), which succeeds
/// on the existing inode. To prevent a 0-byte corrupt file on first run, `init` seeds
/// newly-created state files with valid initial content (e.g. `"{}"`).
#[derive(Debug, Deserialize, Clone)]
pub struct StateEntry {
    pub path: String,
    pub kind: String,
    pub init: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AgentProfileConfig {
    pub state: Vec<StateEntry>,
    pub runtime: Vec<String>,
}

pub static PROFILES_TOML: &str = include_str!("profiles.toml");

pub fn load_config() -> ConfigData {
    let mut config: ConfigData = toml::from_str(PROFILES_TOML).expect("Failed to parse embedded profiles.toml");
    config.sources = vec!["embedded profiles.toml".to_string()];
    config
}

pub fn user_config_path(home_dir: &Path) -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let is_matching_home = std::env::var_os("HOME").map(PathBuf::from).as_deref() == Some(home_dir);
        if !xdg.is_empty() && (is_matching_home || Path::new(&xdg).starts_with(home_dir)) {
            return PathBuf::from(xdg).join("cave").join("profiles.toml");
        }
    }
    home_dir.join(".config").join("cave").join("profiles.toml")
}

pub fn load_effective_config(home_dir: &Path) -> Result<ConfigData, String> {
    let mut config = load_config();
    let config_path = user_config_path(home_dir);

    if !config_path.exists() {
        return Ok(config);
    }

    let content = fs::read_to_string(&config_path)
        .map_err(|e| format!("Error reading user config file '{}': {}", config_path.display(), e))?;

    let user_config: UserConfigData = toml::from_str(&content)
        .map_err(|e| format!("Error parsing user config file '{}': {}", config_path.display(), e))?;

    merge_user_config(&mut config, user_config);
    config.sources.push(config_path.display().to_string());

    Ok(config)
}

pub fn merge_user_config(config: &mut ConfigData, user_config: UserConfigData) {
    if let Some(user_defaults) = user_config.defaults {
        for s in user_defaults.ro_system {
            if !config.defaults.ro_system.contains(&s) {
                config.defaults.ro_system.push(s);
            }
        }
        for s in user_defaults.tmpfs {
            if !config.defaults.tmpfs.contains(&s) {
                config.defaults.tmpfs.push(s);
            }
        }
        for rel in user_defaults.ro_home {
            // Downgrade: if present in rw_cache, remove from rw_cache
            config.defaults.rw_cache.retain(|x| x != &rel);
            if !config.defaults.ro_home.contains(&rel) {
                config.defaults.ro_home.push(rel);
            }
        }
        for rel in user_defaults.rw_cache {
            // If present in ro_home, remove from ro_home
            config.defaults.ro_home.retain(|x| x != &rel);
            if !config.defaults.rw_cache.contains(&rel) {
                config.defaults.rw_cache.push(rel);
            }
        }
    }

    for (name, user_prof) in user_config.profiles {
        let entry = config.profiles.entry(name).or_insert_with(|| AgentProfileConfig {
            state: Vec::new(),
            runtime: Vec::new(),
        });
        for s in user_prof.state {
            entry.runtime.retain(|x| x != &s.path);
            if !entry.state.iter().any(|x| x.path == s.path) {
                entry.state.push(s);
            }
        }
        for r in user_prof.runtime {
            // Downgrade: if present in state, remove from state
            entry.state.retain(|x| x.path != r);
            if !entry.runtime.contains(&r) {
                entry.runtime.push(r);
            }
        }
    }

    for (name, user_tc) in user_config.toolchains {
        let entry = config.toolchains.entry(name).or_default();
        if let Some(d) = user_tc.default {
            entry.default = d;
        }
        for req in user_tc.requires {
            if !entry.requires.contains(&req) {
                entry.requires.push(req);
            }
        }
        for rw in user_tc.rw_cache {
            // Move: if present in runtime, remove from runtime
            entry.runtime.retain(|x| x != &rw);
            if !entry.rw_cache.contains(&rw) {
                entry.rw_cache.push(rw);
            }
        }
        for ro in user_tc.runtime {
            // Move: if present in rw_cache, remove from rw_cache
            entry.rw_cache.retain(|x| x != &ro);
            if !entry.runtime.contains(&ro) {
                entry.runtime.push(ro);
            }
        }
        for sock in user_tc.sockets {
            if !entry.sockets.contains(&sock) {
                entry.sockets.push(sock);
            }
        }
        for tcp in user_tc.check_tcp {
            if !entry.check_tcp.iter().any(|x| x.addr == tcp.addr) {
                entry.check_tcp.push(tcp);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedToolchain {
    pub name: String,
    pub explicit: bool,
}

pub fn select_toolchains(
    with: &[String],
    without: &[String],
    config: &ConfigData,
) -> Result<Vec<SelectedToolchain>, String> {
    for name in with {
        if name.is_empty() || !config.toolchains.contains_key(name) {
            return Err(format!("Error: unknown toolchain '{name}'"));
        }
    }
    for name in without {
        if name.is_empty() || !config.toolchains.contains_key(name) {
            return Err(format!("Error: unknown toolchain '{name}'"));
        }
    }
    for name in with {
        if without.contains(name) {
            return Err(format!(
                "Error: toolchain '{name}' cannot be specified in both --with and --without"
            ));
        }
    }

    let mut default_names: Vec<String> = config
        .toolchains
        .iter()
        .filter(|(_, tc)| tc.default)
        .map(|(name, _)| name.clone())
        .collect();
    default_names.sort();

    let mut selected = Vec::new();
    for name in default_names {
        if !without.contains(&name) {
            let explicit = with.contains(&name);
            selected.push(SelectedToolchain { name, explicit });
        }
    }

    for name in with {
        if !selected.iter().any(|s| &s.name == name) {
            selected.push(SelectedToolchain {
                name: name.clone(),
                explicit: true,
            });
        }
    }

    Ok(selected)
}

pub fn agent_basename(agent_cmd: &OsStr) -> &str {
    Path::new(agent_cmd)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
}

pub fn select_profiles(
    agent_cmd: &OsStr,
    extra_profiles: &[String],
    config: &ConfigData,
) -> Result<Vec<String>, String> {
    for name in extra_profiles {
        if name.is_empty() || !config.profiles.contains_key(name) {
            return Err(format!("Error: unknown profile '{name}'"));
        }
    }

    let mut selected = Vec::new();
    let cmd_name = agent_basename(agent_cmd);
    if config.profiles.contains_key(cmd_name) {
        selected.push(cmd_name.to_string());
    }
    for name in extra_profiles {
        if !selected.contains(name) {
            selected.push(name.clone());
        }
    }
    Ok(selected)
}

/// Explicit host side-effect step: ensures declared state files/directories exist
/// before mounting so they can persist, seeding files with valid initial content.
pub fn prepare_host_state(resolved_profiles: &[ResolvedProfile]) -> std::io::Result<()> {
    for profile in resolved_profiles {
        for entry in &profile.state {
            if !entry.path.exists() {
                if entry.kind == "dir" {
                    fs::create_dir_all(&entry.path)?;
                } else if entry.kind == "file" {
                    if let Some(parent) = entry.path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&entry.path, entry.init.as_deref().unwrap_or(""))?;
                }
            }
        }
    }
    Ok(())
}

pub fn is_socket(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        fs::metadata(path)
            .map(|m| m.file_type().is_socket())
            .unwrap_or(false)
        }
    #[cfg(not(unix))]
    {
        false
    }
}

pub fn check_tcp_port(addr_str: &str, timeout_ms: u64) -> bool {
    let addrs: Vec<SocketAddr> = if let Ok(addr) = addr_str.parse::<SocketAddr>() {
        vec![addr]
    } else if let Ok(iter) = addr_str.to_socket_addrs() {
        iter.collect()
    } else {
        return false;
    };

    let timeout = Duration::from_millis(timeout_ms);
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return true;
        }
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
pub enum SshSocket {
    Unset,
    Stale(PathBuf),
    Valid(PathBuf),
}

pub fn resolve_ssh_socket() -> SshSocket {
    match std::env::var_os("SSH_AUTH_SOCK") {
        None => SshSocket::Unset,
        Some(val) if val.is_empty() => SshSocket::Unset,
        Some(val) => {
            let path = PathBuf::from(val);
            if path.exists() && is_socket(&path) {
                SshSocket::Valid(path)
            } else {
                SshSocket::Stale(path)
            }
        }
    }
}

pub fn normalize_path_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut components = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(Component::Normal(_)) = components.last() {
                    components.pop();
                } else if !components.iter().any(|c| matches!(c, Component::RootDir | Component::Prefix(_))) {
                    components.push(comp);
                }
            }
            _ => components.push(comp),
        }
    }
    components.into_iter().collect()
}

pub trait ExpansionLookup {
    fn lookup_var(&self, var: &str) -> Option<String>;
    fn lookup_bin(&self, bin: &str) -> Option<PathBuf>;
}

pub struct SystemLookup;

impl ExpansionLookup for SystemLookup {
    fn lookup_var(&self, var: &str) -> Option<String> {
        std::env::var(var).ok().filter(|v| !v.is_empty())
    }

    fn lookup_bin(&self, bin: &str) -> Option<PathBuf> {
        if let Some(p) = crate::bwrap::which_binary(bin) {
            fs::canonicalize(&p).ok().or(Some(p))
        } else {
            None
        }
    }
}

pub fn expand_string<L: ExpansionLookup + ?Sized>(template: &str, lookup: &L) -> Option<String> {
    let mut result = String::new();
    let mut rest = template;

    while let Some(start) = rest.find("${") {
        result.push_str(&rest[..start]);
        let after_start = &rest[start + 2..];
        let end = after_start.find('}')?;
        let inner = &after_start[..end];
        rest = &after_start[end + 1..];

        if let Some(bin_name) = inner.strip_prefix("bin:") {
            let bin_path = lookup.lookup_bin(bin_name)?;
            result.push_str(&bin_path.to_string_lossy());
        } else if let Some((var, default_val)) = inner.split_once(":-") {
            let val = lookup
                .lookup_var(var)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default_val.to_string());
            result.push_str(&val);
        } else {
            let val = lookup.lookup_var(inner).filter(|v| !v.is_empty())?;
            result.push_str(&val);
        }
    }
    result.push_str(rest);
    Some(result)
}

pub fn expand_entry<L: ExpansionLookup + ?Sized>(
    entry: &str,
    home: &Path,
    lookup: &L,
) -> Option<PathBuf> {
    let expanded = expand_string(entry, lookup)?;
    let path = if expanded.starts_with('/') {
        PathBuf::from(expanded)
    } else {
        home.join(expanded)
    };
    Some(normalize_path_lexical(&path))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryResolution {
    Found(PathBuf),
    Missing(PathBuf),
    Unresolved,
    InvalidRootOrHome(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingBehavior {
    /// Unresolved or missing on disk is fatal (toolchain `requires`).
    Fatal,
    /// Unresolved or missing on disk warns once and is skipped (toolchain `rw_cache`, `runtime`).
    WarnAndSkip,
    /// Unresolved warns once and is skipped; missing on disk is valid and created (profile `state`).
    Create,
    /// Unresolved warns once and is skipped; missing on disk is skipped silently (profile `runtime`).
    SkipSilently,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedToolchainEntry {
    pub raw: String,
    pub status: EntryResolution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProfileStateEntry {
    pub raw: String,
    pub kind: String,
    pub init: Option<String>,
    pub status: EntryResolution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileResolutionReport {
    pub name: String,
    pub state: Vec<ResolvedProfileStateEntry>,
    pub runtime: Vec<ResolvedToolchainEntry>,
}

impl ProfileResolutionReport {
    pub fn to_resolved_profile(&self) -> ResolvedProfile {
        ResolvedProfile {
            name: self.name.clone(),
            state: self
                .state
                .iter()
                .filter_map(|e| match &e.status {
                    EntryResolution::Found(p) | EntryResolution::Missing(p) => {
                        Some(ResolvedStateEntry {
                            path: p.clone(),
                            kind: e.kind.clone(),
                            init: e.init.clone(),
                        })
                    }
                    EntryResolution::Unresolved | EntryResolution::InvalidRootOrHome(_) => None,
                })
                .collect(),
            runtime: self
                .runtime
                .iter()
                .filter_map(|e| match &e.status {
                    EntryResolution::Found(p) => Some(p.clone()),
                    EntryResolution::Missing(_)
                    | EntryResolution::Unresolved
                    | EntryResolution::InvalidRootOrHome(_) => None,
                })
                .collect(),
        }
    }
}

pub fn validate_entry_status(
    owner_kind: &str,
    owner_name: &str,
    raw: &str,
    status: &EntryResolution,
    missing: MissingBehavior,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    match status {
        EntryResolution::Found(_) => Ok(()),
        EntryResolution::InvalidRootOrHome(p) => Err(format!(
            "Error: {owner_kind} '{owner_name}' entry '{raw}' resolves to '{}', which is invalid (cannot mount /, $HOME, or a folder containing $HOME).",
            p.display()
        )),
        EntryResolution::Unresolved => match missing {
            MissingBehavior::Fatal => Err(format!(
                "Error: {owner_kind} '{owner_name}' requires '{raw}', which could not be found."
            )),
            MissingBehavior::WarnAndSkip | MissingBehavior::Create | MissingBehavior::SkipSilently => {
                warnings.push(format!(
                    "Warning: {owner_kind} '{owner_name}' entry '{raw}' does not resolve; skipping."
                ));
                Ok(())
            }
        },
        EntryResolution::Missing(_) => match missing {
            MissingBehavior::Fatal => Err(format!(
                "Error: {owner_kind} '{owner_name}' requires '{raw}', which could not be found."
            )),
            MissingBehavior::WarnAndSkip => {
                warnings.push(format!(
                    "Warning: {owner_kind} '{owner_name}' entry '{raw}' does not resolve; skipping."
                ));
                Ok(())
            }
            MissingBehavior::Create | MissingBehavior::SkipSilently => Ok(()),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketResolution {
    UnixFound(PathBuf),
    UnixMissing(PathBuf),
    NonUnix(String),
    Unresolved,
    InvalidRootOrHome(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSocketEntry {
    pub raw: String,
    pub status: SocketResolution,
}

pub fn validate_socket_status(
    owner_name: &str,
    raw: &str,
    status: &SocketResolution,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    match status {
        SocketResolution::UnixFound(_) | SocketResolution::NonUnix(_) => Ok(()),
        SocketResolution::InvalidRootOrHome(p) => Err(format!(
            "Error: toolchain '{owner_name}' entry '{raw}' resolves to '{}', which is invalid (cannot mount /, $HOME, or a folder containing $HOME).",
            p.display()
        )),
        SocketResolution::Unresolved => {
            warnings.push(format!(
                "Warning: toolchain '{owner_name}' socket '{raw}' does not resolve; skipping."
            ));
            Ok(())
        }
        SocketResolution::UnixMissing(p) => {
            warnings.push(format!(
                "Warning: toolchain '{owner_name}' socket '{raw}' at '{}' is missing or not a socket; skipping.",
                p.display()
            ));
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainResolutionReport {
    pub name: String,
    pub requires: Vec<ResolvedToolchainEntry>,
    pub rw_cache: Vec<ResolvedToolchainEntry>,
    pub runtime: Vec<ResolvedToolchainEntry>,
    pub sockets: Vec<ResolvedSocketEntry>,
}

impl ToolchainResolutionReport {
    pub fn to_resolved_toolchain(&self) -> ResolvedToolchain {
        ResolvedToolchain {
            name: self.name.clone(),
            rw_cache: self
                .rw_cache
                .iter()
                .filter_map(|e| match &e.status {
                    EntryResolution::Found(p) => Some(p.clone()),
                    _ => None,
                })
                .collect(),
            runtime: self
                .runtime
                .iter()
                .filter_map(|e| match &e.status {
                    EntryResolution::Found(p) => Some(p.clone()),
                    _ => None,
                })
                .collect(),
            sockets: self
                .sockets
                .iter()
                .filter_map(|e| match &e.status {
                    SocketResolution::UnixFound(p) => Some(p.clone()),
                    _ => None,
                })
                .collect(),
        }
    }
}

fn find_invalid_root_or_home(normalized: &Path, home: &Path) -> Option<PathBuf> {
    let canonical_home = fs::canonicalize(home).ok();
    let covers_home = |p: &Path| {
        p == Path::new("/")
            || home.starts_with(p)
            || canonical_home.as_deref().is_some_and(|h| h.starts_with(p))
    };
    // Check the path as written and, when it exists, where it really points: a symlink to $HOME mounts $HOME
    let real = fs::canonicalize(normalized).ok();
    for candidate in std::iter::once(normalized).chain(real.as_deref()) {
        if covers_home(candidate) {
            return Some(candidate.to_path_buf());
        }
    }
    None
}

pub fn resolve_entry<L: ExpansionLookup + ?Sized>(
    entry: &str,
    home: &Path,
    lookup: &L,
) -> EntryResolution {
    let Some(expanded) = expand_string(entry, lookup) else {
        return EntryResolution::Unresolved;
    };
    let path = if expanded.starts_with('/') {
        PathBuf::from(expanded)
    } else {
        home.join(expanded)
    };
    let normalized = normalize_path_lexical(&path);
    if let Some(bad) = find_invalid_root_or_home(&normalized, home) {
        return EntryResolution::InvalidRootOrHome(bad);
    }
    if normalized.exists() {
        EntryResolution::Found(normalized)
    } else {
        EntryResolution::Missing(normalized)
    }
}

pub fn resolve_socket_entry<L: ExpansionLookup + ?Sized>(
    entry: &str,
    home: &Path,
    lookup: &L,
) -> SocketResolution {
    let Some(expanded) = expand_string(entry, lookup) else {
        return SocketResolution::Unresolved;
    };
    let Some((scheme, rest)) = expanded.split_once("://") else {
        return SocketResolution::Unresolved;
    };
    if scheme.is_empty() {
        return SocketResolution::Unresolved;
    }
    if scheme != "unix" {
        return SocketResolution::NonUnix(expanded);
    }
    if rest.is_empty() || !rest.starts_with('/') {
        return SocketResolution::Unresolved;
    }
    let normalized = normalize_path_lexical(&PathBuf::from(rest));
    if let Some(bad) = find_invalid_root_or_home(&normalized, home) {
        return SocketResolution::InvalidRootOrHome(bad);
    }
    if normalized.exists() && is_socket(&normalized) {
        let canonical = fs::canonicalize(&normalized).unwrap_or(normalized);
        SocketResolution::UnixFound(canonical)
    } else {
        SocketResolution::UnixMissing(normalized)
    }
}

pub fn resolve_toolchain<L: ExpansionLookup + ?Sized>(
    name: &str,
    tc: &ToolchainConfig,
    home: &Path,
    lookup: &L,
) -> ToolchainResolutionReport {
    let requires = tc
        .requires
        .iter()
        .map(|entry| ResolvedToolchainEntry {
            raw: entry.clone(),
            status: resolve_entry(entry, home, lookup),
        })
        .collect();

    let rw_cache = tc
        .rw_cache
        .iter()
        .map(|entry| ResolvedToolchainEntry {
            raw: entry.clone(),
            status: resolve_entry(entry, home, lookup),
        })
        .collect();

    let runtime = tc
        .runtime
        .iter()
        .map(|entry| ResolvedToolchainEntry {
            raw: entry.clone(),
            status: resolve_entry(entry, home, lookup),
        })
        .collect();

    let sockets = tc
        .sockets
        .iter()
        .map(|entry| ResolvedSocketEntry {
            raw: entry.clone(),
            status: resolve_socket_entry(entry, home, lookup),
        })
        .collect();

    ToolchainResolutionReport {
        name: name.to_string(),
        requires,
        rw_cache,
        runtime,
        sockets,
    }
}

pub fn resolve_profile<L: ExpansionLookup + ?Sized>(
    name: &str,
    profile: &AgentProfileConfig,
    home: &Path,
    lookup: &L,
) -> ProfileResolutionReport {
    let state = profile
        .state
        .iter()
        .map(|entry| ResolvedProfileStateEntry {
            raw: entry.path.clone(),
            kind: entry.kind.clone(),
            init: entry.init.clone(),
            status: resolve_entry(&entry.path, home, lookup),
        })
        .collect();

    let runtime = profile
        .runtime
        .iter()
        .map(|entry| ResolvedToolchainEntry {
            raw: entry.clone(),
            status: resolve_entry(entry, home, lookup),
        })
        .collect();

    ProfileResolutionReport {
        name: name.to_string(),
        state,
        runtime,
    }
}

/// Pure policy function: builds ordered mount plan without mutating the host filesystem or reading environment/config.
#[allow(clippy::too_many_arguments)]
pub fn build_mount_plan(
    options: &RunOptions,
    home_dir: &Path,
    cwd: &Path,
    uid: u32,
    config: &ConfigData,
    ssh_socket: Option<&Path>,
    resolved_profiles: &[ResolvedProfile],
    toolchains: &[ResolvedToolchain],
) -> MountPlan {
    let mut mounts = Vec::new();

    // 1. Kernel filesystems
    mounts.push(MountEntry {
        host_path: None,
        target_path: PathBuf::from("/proc"),
        kind: MountKind::Proc,
    });
    mounts.push(MountEntry {
        host_path: None,
        target_path: PathBuf::from("/dev"),
        kind: MountKind::Dev,
    });

    // 2. Read-only system paths
    for s in &config.defaults.ro_system {
        let p = PathBuf::from(s);
        if p.exists() {
            mounts.push(MountEntry {
                host_path: Some(p.clone()),
                target_path: p,
                kind: MountKind::BindReadOnly,
            });
        }
    }

    // 3. Private tmpfs mounts (/tmp, /run, /var/tmp, /etc/ssh/ssh_config.d)
    for s in &config.defaults.tmpfs {
        let p = PathBuf::from(s);
        if p.exists() {
            mounts.push(MountEntry {
                host_path: None,
                target_path: p,
                kind: MountKind::Tmpfs,
            });
        }
    }

    // 3a. Forward host SSH agent socket if available into private runtime dir
    if let Some(sock) = ssh_socket {
        mounts.push(MountEntry {
            host_path: Some(sock.to_path_buf()),
            target_path: PathBuf::from(format!("/run/user/{uid}/ssh-agent.sock")),
            kind: MountKind::BindReadOnly,
        });
    }

    // 4. DNS: bind the file /etc/resolv.conf points to, keeping /run private
    let resolv_conf = Path::new("/etc/resolv.conf");
    if resolv_conf.exists() {
        let resolved = fs::canonicalize(resolv_conf).unwrap_or_else(|_| resolv_conf.to_path_buf());
        mounts.push(MountEntry {
            host_path: Some(resolved),
            target_path: resolv_conf.to_path_buf(),
            kind: MountKind::BindReadOnly,
        });
    }

    // 5. Private $HOME tmpfs
    mounts.push(MountEntry {
        host_path: None,
        target_path: home_dir.to_path_buf(),
        kind: MountKind::Tmpfs,
    });

    // 6. Default toolchains in $HOME (Read-Only)
    for rel in &config.defaults.ro_home {
        let p = home_dir.join(rel);
        if p.exists() {
            mounts.push(MountEntry {
                host_path: Some(p.clone()),
                target_path: p,
                kind: MountKind::BindReadOnly,
            });
        }
    }

    // 7. Default shared tool caches in $HOME (Read-Write)
    for rel in &config.defaults.rw_cache {
        let p = home_dir.join(rel);
        if p.exists() {
            mounts.push(MountEntry {
                host_path: Some(p.clone()),
                target_path: p,
                kind: MountKind::BindReadWrite,
            });
        }
    }

    // 8. Agent Profiles (command's profile first, then --profile in order)
    for profile in resolved_profiles {
        // State paths (Read-Write)
        for entry in &profile.state {
            if entry.path.exists() {
                mounts.push(MountEntry {
                    host_path: Some(entry.path.clone()),
                    target_path: entry.path.clone(),
                    kind: MountKind::BindReadWrite,
                });
            }
        }
        // Runtime paths (Read-Only) - rendered after state so an RO subpath inside an RW state dir overrides it
        for p in &profile.runtime {
            if p.exists() {
                mounts.push(MountEntry {
                    host_path: Some(p.clone()),
                    target_path: p.clone(),
                    kind: MountKind::BindReadOnly,
                });
            }
        }
    }

    // 8b. Toolchains (in --with order)
    for tc in toolchains {
        // rw_cache (Read-Write) rendered before runtime
        for p in &tc.rw_cache {
            if p.exists() {
                mounts.push(MountEntry {
                    host_path: Some(p.clone()),
                    target_path: p.clone(),
                    kind: MountKind::BindReadWrite,
                });
            }
        }
        // runtime (Read-Only)
        for p in &tc.runtime {
            if p.exists() {
                mounts.push(MountEntry {
                    host_path: Some(p.clone()),
                    target_path: p.clone(),
                    kind: MountKind::BindReadOnly,
                });
            }
        }
        // sockets (Read-Only) rendered after runtime
        for p in &tc.sockets {
            if p.exists() {
                mounts.push(MountEntry {
                    host_path: Some(p.clone()),
                    target_path: p.clone(),
                    kind: MountKind::BindReadOnly,
                });
            }
        }
    }

    // 9. Current working directory (Read-Write at host path)
    let canonical_cwd = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let canonical_home = fs::canonicalize(home_dir).unwrap_or_else(|_| home_dir.to_path_buf());

    if canonical_cwd == canonical_home {
        eprintln!(
            "Warning: current working directory is {}, which exposes the entire host home directory, defeating sandbox boundaries.",
            canonical_cwd.display()
        );
    } else if canonical_cwd == Path::new("/") {
        eprintln!(
            "Warning: current working directory is /, which exposes the host root filesystem, defeating sandbox boundaries."
        );
    }

    mounts.push(MountEntry {
        host_path: Some(canonical_cwd.clone()),
        target_path: canonical_cwd.clone(),
        kind: MountKind::BindReadWrite,
    });

    // 10. Command-line overrides (--dir / --ro-dir in exact specified order)
    for extra in &options.extra_dirs {
        match extra {
            ExtraDir::ReadWrite(path) => {
                let canonical_path = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                mounts.push(MountEntry {
                    host_path: Some(canonical_path.clone()),
                    target_path: canonical_path,
                    kind: MountKind::BindReadWrite,
                });
            }
            ExtraDir::ReadOnly(path) => {
                let canonical_path = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                mounts.push(MountEntry {
                    host_path: Some(canonical_path.clone()),
                    target_path: canonical_path,
                    kind: MountKind::BindReadOnly,
                });
            }
        }
    }

    // Environment plan
    let mut set_env = Vec::new();
    set_env.push(("HOME".to_string(), home_dir.display().to_string()));
    set_env.push(("XDG_RUNTIME_DIR".to_string(), format!("/run/user/{uid}")));

    let mut unset_env = vec![
        "DBUS_SESSION_BUS_ADDRESS".to_string(),
    ];

    if ssh_socket.is_some() {
        set_env.push(("SSH_AUTH_SOCK".to_string(), format!("/run/user/{uid}/ssh-agent.sock")));
    } else {
        unset_env.push("SSH_AUTH_SOCK".to_string());
    }

    MountPlan {
        mounts,
        set_env,
        unset_env,
        workdir: canonical_cwd,
        uid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use tempfile::tempdir;

    #[test]
    fn test_load_config() {
        let config = load_config();
        assert!(config.defaults.ro_system.contains(&"/usr".to_string()));
        assert!(config.defaults.tmpfs.contains(&"/tmp".to_string()));
        assert!(config.profiles.contains_key("claude"));
        assert!(config.profiles.contains_key("codex"));
        assert!(config.profiles.contains_key("agy"));
        assert!(config.profiles.contains_key("aider"));
        assert!(config.profiles.contains_key("sh"));
        assert!(config.profiles.contains_key("bash"));
        assert!(config.toolchains.contains_key("flutter"));
        let docker = &config.toolchains["docker"];
        assert!(docker.default);
        assert_eq!(docker.requires, vec!["${bin:docker}"]);
        assert_eq!(
            docker.sockets,
            vec!["${DOCKER_HOST:-unix:///var/run/docker.sock}"]
        );
    }

    #[test]
    fn test_prepare_host_state_seeds_valid_json() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();

        // Initially absent
        assert!(!home.join(".claude").exists());
        let config = load_config();
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins: HashMap::new(),
        };
        let report = resolve_profile("claude", &config.profiles["claude"], &home, &lookup);
        prepare_host_state(&[report.to_resolved_profile()]).unwrap();

        // .claude is created as dir
        assert!(home.join(".claude").is_dir());
        // .claude.json is created as file and contains "{}"
        assert!(home.join(".claude.json").is_file());
        let content = fs::read_to_string(home.join(".claude.json")).unwrap();
        assert_eq!(content, "{}");
    }

    #[test]
    fn test_build_mount_plan_is_pure() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("claude"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let config = load_config();
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins: HashMap::new(),
        };
        let resolved = resolve_profile("claude", &config.profiles["claude"], &home, &lookup)
            .to_resolved_profile();
        // Calling build_mount_plan does not create missing files on host
        let _plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &[resolved], &[]);
        assert!(!home.join(".claude").exists());
        assert!(!home.join(".claude.json").exists());
    }

    #[test]
    fn test_command_line_mount_order_respected() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        let sub = cwd.join("sub");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&sub).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![
                ExtraDir::ReadOnly(cwd.clone()),
                ExtraDir::ReadWrite(sub.clone()),
            ],
            agent_cmd: OsString::from("sh"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let config = load_config();
        let sh_profile = resolve_profile("sh", &config.profiles["sh"], &home, &SystemLookup)
            .to_resolved_profile();
        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &[sh_profile], &[]);

        let canonical_cwd = fs::canonicalize(&cwd).unwrap();
        let canonical_sub = fs::canonicalize(&sub).unwrap();

        let cwd_ro_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == canonical_cwd && m.kind == MountKind::BindReadOnly)
            .expect("cwd RO mount should exist");

        let sub_rw_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == canonical_sub && m.kind == MountKind::BindReadWrite)
            .expect("sub RW mount should exist");

        assert!(
            sub_rw_idx > cwd_ro_idx,
            "sub RW mount ({sub_rw_idx}) must come after cwd RO mount ({cwd_ro_idx})"
        );
    }

    #[test]
    fn test_merge_user_config_append() {
        let mut config = load_config();
        let user_toml = r#"
            [defaults]
            ro_system = ["/opt/custom"]
            ro_home = [".custom_tool"]
            rw_cache = [".custom_cache"]
            tmpfs = ["/custom_tmp"]

            [profiles.claude]
            runtime = [".local/share/claude-extra"]

            [profiles.mybot]
            runtime = [".mybot/bin"]
            [[profiles.mybot.state]]
            path = ".mybot/data"
            kind = "dir"
        "#;
        let user_cfg: UserConfigData = toml::from_str(user_toml).unwrap();
        merge_user_config(&mut config, user_cfg);

        assert!(config.defaults.ro_system.contains(&"/opt/custom".to_string()));
        assert!(config.defaults.ro_home.contains(&".custom_tool".to_string()));
        assert!(config.defaults.rw_cache.contains(&".custom_cache".to_string()));
        assert!(config.defaults.tmpfs.contains(&"/custom_tmp".to_string()));

        let claude = config.profiles.get("claude").unwrap();
        assert!(claude.runtime.contains(&".local/share/claude-extra".to_string()));

        let mybot = config.profiles.get("mybot").unwrap();
        assert!(mybot.runtime.contains(&".mybot/bin".to_string()));
        assert!(mybot.state.iter().any(|s| s.path == ".mybot/data"));
    }

    #[test]
    fn test_merge_user_config_downgrade_by_redeclaration() {
        let mut config = load_config();
        assert!(config.defaults.rw_cache.contains(&".cache".to_string()));

        let user_toml = r#"
            [defaults]
            ro_home = [".cache"]
        "#;
        let user_cfg: UserConfigData = toml::from_str(user_toml).unwrap();
        merge_user_config(&mut config, user_cfg);

        assert!(config.defaults.ro_home.contains(&".cache".to_string()));
        assert!(!config.defaults.rw_cache.contains(&".cache".to_string()));
    }

    #[test]
    fn test_load_effective_config_malformed_has_location() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let cfg_dir = home.join(".config").join("cave");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(cfg_dir.join("profiles.toml"), "invalid [ toml syntax :::").unwrap();

        let res = load_effective_config(home);
        assert!(res.is_err());
        let err = res.err().unwrap();
        assert!(err.contains("Error parsing user config file"));
        assert!(err.contains("line"));
    }

    #[test]
    fn test_load_effective_config_absent_ok() {
        let dir = tempdir().unwrap();
        let res = load_effective_config(dir.path());
        assert!(res.is_ok());
        let cfg = res.unwrap();
        assert!(cfg.profiles.contains_key("claude"));
    }

    #[test]
    fn test_profile_mount_order_state_before_runtime() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let state_dir = home.join(".test_agent");
        let runtime_subpath = state_dir.join("bin");
        fs::create_dir_all(&runtime_subpath).unwrap();

        let cfg_dir = home.join(".config").join("cave");
        fs::create_dir_all(&cfg_dir).unwrap();
        let user_toml = r#"
            [profiles.test_agent]
            runtime = [".test_agent/bin"]
            [[profiles.test_agent.state]]
            path = ".test_agent"
            kind = "dir"
        "#;
        fs::write(cfg_dir.join("profiles.toml"), user_toml).unwrap();

        let cwd = PathBuf::from("/");
        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("test_agent"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let config = load_effective_config(home).expect("effective config loads");
        let selected = select_profiles(&opts.agent_cmd, &opts.profiles, &config).unwrap();
        let resolved: Vec<_> = selected
            .iter()
            .map(|n| resolve_profile(n, &config.profiles[n], home, &SystemLookup).to_resolved_profile())
            .collect();
        let plan = build_mount_plan(&opts, home, &cwd, 1000, &config, None, &resolved, &[]);

        let mut state_idx = None;
        let mut runtime_idx = None;

        for (idx, mount) in plan.mounts.iter().enumerate() {
            if mount.target_path == state_dir && mount.kind == MountKind::BindReadWrite {
                state_idx = Some(idx);
            }
            if mount.target_path == runtime_subpath && mount.kind == MountKind::BindReadOnly {
                runtime_idx = Some(idx);
            }
        }

        assert!(state_idx.is_some(), "State mount not found");
        assert!(runtime_idx.is_some(), "Runtime mount not found");
        assert!(
            state_idx.unwrap() < runtime_idx.unwrap(),
            "State (RW) must be mounted before Runtime (RO) so subpaths can be read-only"
        );
    }

    #[test]
    fn test_ssh_defaults_in_profiles_toml() {
        let config = load_config();
        assert!(config.defaults.ro_home.contains(&".ssh/config".to_string()));
        assert!(config.defaults.ro_home.contains(&".ssh/known_hosts".to_string()));
    }

    #[test]
    fn test_build_mount_plan_with_ssh_socket() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        let sock = dir.path().join("fake_agent.sock");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("claude"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let config = load_config();
        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, Some(&sock), &[], &[]);

        // 1. Target mount at /run/user/1000/ssh-agent.sock exists with BindReadOnly
        let target_sock = PathBuf::from("/run/user/1000/ssh-agent.sock");
        let sock_mount_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == target_sock && m.kind == MountKind::BindReadOnly)
            .expect("SSH socket bind mount must exist");

        assert_eq!(plan.mounts[sock_mount_idx].host_path, Some(sock.clone()));

        // 2. Mounted after /run tmpfs
        let run_tmpfs_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == Path::new("/run") && m.kind == MountKind::Tmpfs)
            .expect("/run tmpfs must exist");
        assert!(
            sock_mount_idx > run_tmpfs_idx,
            "SSH socket mount ({sock_mount_idx}) must come after /run tmpfs ({run_tmpfs_idx})"
        );

        // 3. Environment: SSH_AUTH_SOCK is in set_env and not in unset_env
        assert!(plan.set_env.contains(&(
            "SSH_AUTH_SOCK".to_string(),
            "/run/user/1000/ssh-agent.sock".to_string()
        )));
        assert!(!plan.unset_env.contains(&"SSH_AUTH_SOCK".to_string()));
    }

    #[test]
    fn test_build_mount_plan_without_ssh_socket() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("claude"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let config = load_config();
        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &[], &[]);

        let target_sock = PathBuf::from("/run/user/1000/ssh-agent.sock");
        assert!(!plan.mounts.iter().any(|m| m.target_path == target_sock));
        assert!(!plan.set_env.iter().any(|(k, _)| k == "SSH_AUTH_SOCK"));
        assert!(plan.unset_env.contains(&"SSH_AUTH_SOCK".to_string()));
    }

    #[test]
    fn test_build_mount_plan_with_no_ssh_flag() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        let sock = dir.path().join("fake_agent.sock");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("claude"),
            agent_args: vec![],
            no_ssh: true,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let config = load_config();
        // Caller (main.rs) passes None when no_ssh is true
        let ssh_socket = if opts.no_ssh { None } else { Some(sock.as_path()) };
        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, ssh_socket, &[], &[]);

        // When no_ssh is true, socket is NOT mounted and SSH_AUTH_SOCK is unset
        let target_sock = PathBuf::from("/run/user/1000/ssh-agent.sock");
        assert!(!plan.mounts.iter().any(|m| m.target_path == target_sock));
        assert!(!plan.set_env.iter().any(|(k, _)| k == "SSH_AUTH_SOCK"));
        assert!(plan.unset_env.contains(&"SSH_AUTH_SOCK".to_string()));
    }

    #[test]
    fn test_tmpfs_skips_missing_host_paths() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("claude"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let mut config = load_config();
        let missing_path = "/nonexistent/test_tmpfs_dir_abc123";
        config.defaults.tmpfs.push(missing_path.to_string());

        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &[], &[]);

        // Standard /tmp exists and is mounted
        assert!(plan.mounts.iter().any(|m| m.target_path == Path::new("/tmp") && m.kind == MountKind::Tmpfs));
        // Missing tmpfs path is skipped
        assert!(!plan.mounts.iter().any(|m| m.target_path == Path::new(missing_path)));
    }

    #[test]
    fn test_toolchain_config_parse() {
        let toml_str = r#"
            [defaults]
            ro_system = ["/usr"]
            ro_home = []
            rw_cache = []
            tmpfs = []

            [toolchains.mytool]
            requires = ["bin/mytool"]
            rw_cache = [".mytool/cache"]
            runtime = [".mytool/config"]
            check_tcp = [{ addr = "127.0.0.1:9999", hint = "run server" }]

            [toolchains.defaulttool]
            default = true
            requires = ["bin/defaulttool"]
            sockets = ["${DOCKER_HOST:-unix:///var/run/docker.sock}"]
        "#;
        let cfg: ConfigData = toml::from_str(toml_str).expect("toolchains parse cleanly");
        assert!(cfg.toolchains.contains_key("mytool"));
        let tc = &cfg.toolchains["mytool"];
        assert!(!tc.default);
        assert!(tc.sockets.is_empty());
        assert_eq!(tc.requires, vec!["bin/mytool"]);
        assert_eq!(tc.rw_cache, vec![".mytool/cache"]);
        assert_eq!(tc.runtime, vec![".mytool/config"]);
        assert_eq!(
            tc.check_tcp,
            vec![TcpCheckConfig {
                addr: "127.0.0.1:9999".into(),
                hint: "run server".into(),
            }]
        );

        let dtc = &cfg.toolchains["defaulttool"];
        assert!(dtc.default);
        assert_eq!(dtc.requires, vec!["bin/defaulttool"]);
        assert_eq!(dtc.sockets, vec!["${DOCKER_HOST:-unix:///var/run/docker.sock}"]);
    }

    #[test]
    fn test_merge_user_config_toolchains() {
        let mut config = ConfigData {
            defaults: DefaultsConfig {
                ro_system: vec![],
                ro_home: vec![],
                rw_cache: vec![],
                tmpfs: vec![],
            },
            profiles: HashMap::new(),
            toolchains: HashMap::new(),
            sources: vec![],
        };
        config.toolchains.insert(
            "test_tc".into(),
            ToolchainConfig {
                default: false,
                requires: vec!["req1".into()],
                rw_cache: vec!["cache1".into(), "moved_to_ro".into()],
                runtime: vec!["ro1".into(), "moved_to_rw".into()],
                sockets: vec!["unix:///run/s1.sock".into()],
                check_tcp: vec![],
            },
        );
        config.toolchains.insert(
            "keep_default".into(),
            ToolchainConfig {
                default: true,
                ..Default::default()
            },
        );
        config.toolchains.insert(
            "disable_default".into(),
            ToolchainConfig {
                default: true,
                ..Default::default()
            },
        );

        let mut user_config = UserConfigData::default();
        user_config.toolchains.insert(
            "test_tc".into(),
            UserToolchainConfig {
                default: Some(true),
                requires: vec!["req2".into()],
                rw_cache: vec!["moved_to_rw".into(), "new_cache".into()],
                runtime: vec!["moved_to_ro".into(), "new_ro".into()],
                sockets: vec!["unix:///run/s1.sock".into(), "unix:///run/s2.sock".into()],
                check_tcp: vec![TcpCheckConfig {
                    addr: "127.0.0.1:5037".into(),
                    hint: "start adb".into(),
                }],
            },
        );
        user_config.toolchains.insert(
            "keep_default".into(),
            UserToolchainConfig {
                default: None,
                runtime: vec!["extra".into()],
                ..Default::default()
            },
        );
        user_config.toolchains.insert(
            "disable_default".into(),
            UserToolchainConfig {
                default: Some(false),
                ..Default::default()
            },
        );

        merge_user_config(&mut config, user_config);

        let merged = &config.toolchains["test_tc"];
        assert!(merged.default);
        assert_eq!(merged.requires, vec!["req1", "req2"]);
        assert_eq!(
            merged.sockets,
            vec!["unix:///run/s1.sock", "unix:///run/s2.sock"]
        );
        // moved_to_rw moved from runtime into rw_cache
        assert!(!merged.runtime.contains(&"moved_to_rw".to_string()));
        assert!(merged.rw_cache.contains(&"moved_to_rw".to_string()));
        assert!(merged.rw_cache.contains(&"new_cache".to_string()));

        // moved_to_ro moved from rw_cache into runtime
        assert!(!merged.rw_cache.contains(&"moved_to_ro".to_string()));
        assert!(merged.runtime.contains(&"moved_to_ro".to_string()));
        assert!(merged.runtime.contains(&"new_ro".to_string()));

        assert_eq!(merged.check_tcp.len(), 1);
        assert_eq!(merged.check_tcp[0].addr, "127.0.0.1:5037");

        // Unspecified user default preserves built-in default = true
        assert!(config.toolchains["keep_default"].default);
        assert_eq!(config.toolchains["keep_default"].runtime, vec!["extra"]);
        // Explicit user default = false overrides built-in default = true
        assert!(!config.toolchains["disable_default"].default);
    }

    #[test]
    fn test_build_mount_plan_with_toolchains_literal() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        let tc_cache = home.join(".mytool").join("cache");
        let tc_runtime = home.join(".mytool").join("sdk");
        let tc_uncreated = home.join(".mytool").join("missing_cache");
        fs::create_dir_all(&tc_cache).unwrap();
        fs::create_dir_all(&tc_runtime).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("sh"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec!["mytool".into()],
            without_toolchains: vec![],
            profiles: vec![],
        };

        let mut config = load_config();
        config.toolchains.insert(
            "mytool".into(),
            ToolchainConfig {
                default: false,
                requires: vec![],
                rw_cache: vec![".mytool/cache".into(), ".mytool/missing_cache".into()],
                runtime: vec![".mytool/sdk".into()],
                sockets: vec![],
                check_tcp: vec![],
            },
        );

        let report = resolve_toolchain("mytool", &config.toolchains["mytool"], &home, &SystemLookup);
        let resolved_tc = report.to_resolved_toolchain();
        let sh_profile = resolve_profile("sh", &config.profiles["sh"], &home, &SystemLookup)
            .to_resolved_profile();
        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &[sh_profile], &[resolved_tc]);

        // Toolchain rw_cache mounted as BindReadWrite
        let cache_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == tc_cache && m.kind == MountKind::BindReadWrite)
            .expect("tc_cache mount must exist as BindReadWrite");

        // Toolchain runtime mounted as BindReadOnly
        let runtime_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == tc_runtime && m.kind == MountKind::BindReadOnly)
            .expect("tc_runtime mount must exist as BindReadOnly");

        // rw_cache mounted before runtime
        assert!(cache_idx < runtime_idx, "rw_cache must be mounted before runtime");

        // Uncreated cache path was NOT mounted and NOT created
        assert!(!plan.mounts.iter().any(|m| m.target_path == tc_uncreated));
        assert!(!tc_uncreated.exists(), "uncreated toolchain cache must never be created");

        // Toolchain mounted before working directory
        let canonical_cwd = fs::canonicalize(&cwd).unwrap();
        let cwd_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == canonical_cwd)
            .expect("cwd mount must exist");
        assert!(runtime_idx < cwd_idx, "toolchains must be mounted before cwd");
    }

    #[test]
    fn test_example_profiles_toml_is_valid() {
        let example_str = include_str!("../examples/profiles.toml");
        let parsed: Result<UserConfigData, _> = toml::from_str(example_str);
        assert!(parsed.is_ok(), "examples/profiles.toml failed to parse: {:?}", parsed.err());
        let user_cfg = parsed.unwrap();
        assert!(user_cfg.profiles.contains_key("myagent"));
    }

    struct MockLookup {
        vars: HashMap<String, String>,
        bins: HashMap<String, PathBuf>,
    }

    impl ExpansionLookup for MockLookup {
        fn lookup_var(&self, var: &str) -> Option<String> {
            self.vars.get(var).cloned()
        }

        fn lookup_bin(&self, bin: &str) -> Option<PathBuf> {
            self.bins.get(bin).cloned()
        }
    }

    #[test]
    fn test_expansion_variable_set_and_unset() {
        let mut vars = HashMap::new();
        vars.insert("MY_DIR".to_string(), "custom_dir".to_string());
        let lookup = MockLookup {
            vars,
            bins: HashMap::new(),
        };

        // Variable set
        assert_eq!(
            expand_string("${MY_DIR}/sub", &lookup),
            Some("custom_dir/sub".to_string())
        );

        // Variable unset without default fails
        assert_eq!(expand_string("${UNSET_VAR}/sub", &lookup), None);
    }

    #[test]
    fn test_expansion_default_values() {
        let mut vars = HashMap::new();
        vars.insert("SET_VAR".to_string(), "present".to_string());
        vars.insert("EMPTY_VAR".to_string(), "".to_string());
        let lookup = MockLookup {
            vars,
            bins: HashMap::new(),
        };

        // When set, uses variable value
        assert_eq!(
            expand_string("${SET_VAR:-fallback}", &lookup),
            Some("present".to_string())
        );

        // When unset, uses default value
        assert_eq!(
            expand_string("${UNSET_VAR:-fallback}", &lookup),
            Some("fallback".to_string())
        );

        // When empty, uses default value
        assert_eq!(
            expand_string("${EMPTY_VAR:-fallback}", &lookup),
            Some("fallback".to_string())
        );
    }

    #[test]
    fn test_expansion_bin_lookup_and_missing() {
        let mut bins = HashMap::new();
        bins.insert(
            "flutter".to_string(),
            PathBuf::from("/opt/flutter/bin/flutter"),
        );
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins,
        };

        // Found binary
        assert_eq!(
            expand_string("${bin:flutter}/../..", &lookup),
            Some("/opt/flutter/bin/flutter/../..".to_string())
        );

        // Missing binary fails
        assert_eq!(expand_string("${bin:nonexistent}", &lookup), None);
    }

    #[test]
    fn test_expand_entry_and_dot_dot_resolution() {
        let mut bins = HashMap::new();
        bins.insert(
            "flutter".to_string(),
            PathBuf::from("/opt/flutter/bin/flutter"),
        );
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins,
        };
        let home = Path::new("/home/testuser");

        // ${bin:flutter}/../.. resolves lexically to /opt/flutter
        let p = expand_entry("${bin:flutter}/../..", home, &lookup).unwrap();
        assert_eq!(p, PathBuf::from("/opt/flutter"));

        // $HOME-relative path resolution
        let p2 = expand_entry(".pub-cache", home, &lookup).unwrap();
        assert_eq!(p2, PathBuf::from("/home/testuser/.pub-cache"));

        // Host-absolute path
        let p3 = expand_entry("/etc/custom", home, &lookup).unwrap();
        assert_eq!(p3, PathBuf::from("/etc/custom"));
    }

    #[test]
    fn test_resolve_entry_invalid_root_and_home() {
        let home = Path::new("/home/testuser");
        let mut bins = HashMap::new();
        bins.insert(
            "mybin".to_string(),
            PathBuf::from("/home/testuser/bin/mybin"),
        );
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins,
        };

        // 1. Resolves directly to /
        assert_eq!(
            resolve_entry("/", home, &lookup),
            EntryResolution::InvalidRootOrHome(PathBuf::from("/"))
        );

        // 2. Resolves via .. to /
        assert_eq!(
            resolve_entry("/opt/../..", home, &lookup),
            EntryResolution::InvalidRootOrHome(PathBuf::from("/"))
        );

        // 3. Resolves to $HOME
        assert_eq!(
            resolve_entry("${bin:mybin}/../..", home, &lookup),
            EntryResolution::InvalidRootOrHome(PathBuf::from("/home/testuser"))
        );

        // 4. Resolves to folder containing $HOME (/home)
        assert_eq!(
            resolve_entry("${bin:mybin}/../../..", home, &lookup),
            EntryResolution::InvalidRootOrHome(PathBuf::from("/home"))
        );

        // 5. Resolves to another folder containing $HOME (/home via literal)
        assert_eq!(
            resolve_entry("/home", home, &lookup),
            EntryResolution::InvalidRootOrHome(PathBuf::from("/home"))
        );

        // 6. Valid path under $HOME (not containing $HOME, not /)
        assert_eq!(
            resolve_entry(".cache", home, &lookup),
            EntryResolution::Missing(PathBuf::from("/home/testuser/.cache"))
        );
    }

    #[test]
    fn test_resolve_entry_symlink_to_home_is_invalid() {
        let dir = tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let home = base.join("home");
        let sdk = base.join("sdk");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&sdk).unwrap();
        std::os::unix::fs::symlink(&home, home.join("to_home")).unwrap();
        std::os::unix::fs::symlink(&base, home.join("to_parent")).unwrap();
        std::os::unix::fs::symlink(&sdk, home.join("to_sdk")).unwrap();
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins: HashMap::new(),
        };

        // The path as written is under $HOME, but it points at $HOME or above it
        assert_eq!(
            resolve_entry("to_home", &home, &lookup),
            EntryResolution::InvalidRootOrHome(home.clone())
        );
        assert_eq!(
            resolve_entry("to_parent", &home, &lookup),
            EntryResolution::InvalidRootOrHome(base.clone())
        );
        // A symlink to an unrelated directory stays valid and mounts at the path as written
        assert_eq!(
            resolve_entry("to_sdk", &home, &lookup),
            EntryResolution::Found(home.join("to_sdk"))
        );
    }

    #[test]
    fn test_symlinked_binary_resolution() {
        let dir = tempdir().unwrap();
        let bin_dir = dir.path().join("real_bin");
        let symlink_dir = dir.path().join("symlink_dir");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&symlink_dir).unwrap();

        let real_binary = bin_dir.join("mybin");
        fs::write(&real_binary, "#!/bin/sh\n").unwrap();

        let symlink_path = symlink_dir.join("mybin");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real_binary, &symlink_path).unwrap();

        // SystemLookup canonicalizes the binary path
        let canonical = fs::canonicalize(&symlink_path).unwrap();
        assert_eq!(canonical, fs::canonicalize(&real_binary).unwrap());

        let mut bins = HashMap::new();
        bins.insert("mybin".to_string(), canonical);
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins,
        };

        let home = Path::new("/home/testuser");
        let expanded = expand_entry("${bin:mybin}/..", home, &lookup).unwrap();
        assert_eq!(expanded, fs::canonicalize(&bin_dir).unwrap());
    }

    #[test]
    fn test_check_tcp_port_listening_and_closed() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let addr = format!("127.0.0.1:{port}");

        // While listening, check_tcp_port returns true
        assert!(check_tcp_port(&addr, 50));

        // When closed, check_tcp_port returns false
        drop(listener);
        assert!(!check_tcp_port(&addr, 50));
    }

    #[test]
    fn test_resolve_socket_entry_and_mount_order() {
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        let sock_dir = dir.path().join("real_run");
        let tc_runtime = home.join(".mytool").join("sdk");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&sock_dir).unwrap();
        fs::create_dir_all(&tc_runtime).unwrap();

        let real_sock = sock_dir.join("docker.sock");
        let _listener = UnixListener::bind(&real_sock).unwrap();
        let link_sock = dir.path().join("link_docker.sock");
        symlink(&real_sock, &link_sock).unwrap();

        let regular_file = dir.path().join("not_a_socket");
        fs::write(&regular_file, "plain file").unwrap();

        let home_link = dir.path().join("home_link");
        symlink(&home, &home_link).unwrap();

        let mut vars = HashMap::new();
        vars.insert("LINK_SOCK".into(), format!("unix://{}", link_sock.display()));
        vars.insert("TCP_HOST".into(), "tcp://127.0.0.1:2375".into());
        vars.insert("SSH_HOST".into(), "ssh://user@host".into());
        vars.insert(
            "FILE_SOCK".into(),
            format!("unix://{}", regular_file.display()),
        );
        vars.insert("HOME_LINK".into(), format!("unix://{}", home_link.display()));
        let lookup = MockLookup {
            vars,
            bins: HashMap::new(),
        };

        // 1. Symlinked unix:// socket resolves to canonical host path
        let canonical_real_sock = fs::canonicalize(&real_sock).unwrap();
        assert_eq!(
            resolve_socket_entry("${LINK_SOCK}", &home, &lookup),
            SocketResolution::UnixFound(canonical_real_sock.clone())
        );

        // 2. Non-unix schemes skip silently
        let tcp_res = resolve_socket_entry("${TCP_HOST}", &home, &lookup);
        assert_eq!(
            tcp_res,
            SocketResolution::NonUnix("tcp://127.0.0.1:2375".into())
        );
        let ssh_res = resolve_socket_entry("${SSH_HOST}", &home, &lookup);
        assert_eq!(ssh_res, SocketResolution::NonUnix("ssh://user@host".into()));
        let mut warnings = Vec::new();
        validate_socket_status("docker", "${TCP_HOST}", &tcp_res, &mut warnings).unwrap();
        validate_socket_status("docker", "${SSH_HOST}", &ssh_res, &mut warnings).unwrap();
        assert!(warnings.is_empty());

        // 3. Missing unix:// socket and regular file warn once naming toolchain, entry, and path
        let missing_path = dir.path().join("absent.sock");
        let missing_raw = format!("unix://{}", missing_path.display());
        let missing_res = resolve_socket_entry(&missing_raw, &home, &lookup);
        assert_eq!(
            missing_res,
            SocketResolution::UnixMissing(missing_path.clone())
        );
        validate_socket_status("docker", &missing_raw, &missing_res, &mut warnings).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("docker"));
        assert!(warnings[0].contains(&missing_raw));
        assert!(warnings[0].contains(&missing_path.display().to_string()));

        let file_res = resolve_socket_entry("${FILE_SOCK}", &home, &lookup);
        assert_eq!(file_res, SocketResolution::UnixMissing(regular_file.clone()));
        validate_socket_status("docker", "${FILE_SOCK}", &file_res, &mut warnings).unwrap();
        assert_eq!(warnings.len(), 2);

        // 4. Schemeless, unresolved, empty unix://, and relative unix://path warn as unresolved
        for bad_raw in ["no_scheme", "${MISSING_VAR}", "unix://", "unix://rel/sock"] {
            let res = resolve_socket_entry(bad_raw, &home, &lookup);
            assert_eq!(res, SocketResolution::Unresolved, "expected Unresolved for {bad_raw}");
            let before = warnings.len();
            validate_socket_status("docker", bad_raw, &res, &mut warnings).unwrap();
            assert_eq!(warnings.len(), before + 1);
        }

        // 5. unix:/// and symlink to $HOME are fatal InvalidRootOrHome
        assert!(matches!(
            resolve_socket_entry("unix:///", &home, &lookup),
            SocketResolution::InvalidRootOrHome(_)
        ));
        let home_link_res = resolve_socket_entry("${HOME_LINK}", &home, &lookup);
        assert!(matches!(home_link_res, SocketResolution::InvalidRootOrHome(_)));
        assert!(validate_socket_status("docker", "${HOME_LINK}", &home_link_res, &mut warnings).is_err());

        // 6. Mount order: socket renders BindReadOnly after runtime and before cwd
        let tc = ToolchainConfig {
            default: false,
            requires: vec![],
            rw_cache: vec![],
            runtime: vec![".mytool/sdk".into()],
            sockets: vec!["${LINK_SOCK}".into(), "${TCP_HOST}".into()],
            check_tcp: vec![],
        };
        let resolved_tc = resolve_toolchain("mytool", &tc, &home, &lookup).to_resolved_toolchain();
        assert_eq!(resolved_tc.sockets, vec![canonical_real_sock.clone()]);

        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("sh"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec!["mytool".into()],
            without_toolchains: vec![],
            profiles: vec![],
        };
        let config = load_config();
        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &[], &[resolved_tc]);

        let runtime_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == tc_runtime && m.kind == MountKind::BindReadOnly)
            .expect("runtime mount must exist");
        let sock_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == canonical_real_sock && m.kind == MountKind::BindReadOnly)
            .expect("socket mount must exist as BindReadOnly");
        let canonical_cwd = fs::canonicalize(&cwd).unwrap();
        let cwd_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == canonical_cwd)
            .expect("cwd mount must exist");

        assert!(
            runtime_idx < sock_idx && sock_idx < cwd_idx,
            "socket ({sock_idx}) must mount after runtime ({runtime_idx}) and before cwd ({cwd_idx})"
        );
    }

    #[test]
    fn test_select_toolchains_order_dedup_without_and_conflicts() {
        let mut config = load_config();
        config.toolchains.retain(|_, tc| !tc.default);
        config.toolchains.insert(
            "beta".into(),
            ToolchainConfig {
                default: true,
                ..Default::default()
            },
        );
        config.toolchains.insert(
            "alpha".into(),
            ToolchainConfig {
                default: true,
                ..Default::default()
            },
        );
        config.toolchains.insert(
            "gamma".into(),
            ToolchainConfig {
                default: false,
                ..Default::default()
            },
        );

        // Default toolchains come first in sorted name order, then --with in CLI order
        let sel = select_toolchains(&["gamma".into(), "flutter".into()], &[], &config).unwrap();
        assert_eq!(
            sel,
            vec![
                SelectedToolchain {
                    name: "alpha".into(),
                    explicit: false
                },
                SelectedToolchain {
                    name: "beta".into(),
                    explicit: false
                },
                SelectedToolchain {
                    name: "gamma".into(),
                    explicit: true
                },
                SelectedToolchain {
                    name: "flutter".into(),
                    explicit: true
                },
            ]
        );

        // --without removes default; naming non-default in --without changes nothing
        let sel_wo =
            select_toolchains(&["gamma".into()], &["alpha".into(), "flutter".into()], &config)
                .unwrap();
        assert_eq!(
            sel_wo,
            vec![
                SelectedToolchain {
                    name: "beta".into(),
                    explicit: false
                },
                SelectedToolchain {
                    name: "gamma".into(),
                    explicit: true
                },
            ]
        );

        // Default toolchain also passed in --with stays at its default position, selected once, with explicit = true
        let sel_both =
            select_toolchains(&["beta".into(), "gamma".into(), "gamma".into()], &[], &config)
                .unwrap();
        assert_eq!(
            sel_both,
            vec![
                SelectedToolchain {
                    name: "alpha".into(),
                    explicit: false
                },
                SelectedToolchain {
                    name: "beta".into(),
                    explicit: true
                },
                SelectedToolchain {
                    name: "gamma".into(),
                    explicit: true
                },
            ]
        );

        // Unknown --without or --with exits with error
        let err_wo = select_toolchains(&[], &["unknown_tc".into()], &config).unwrap_err();
        assert!(err_wo.contains("unknown toolchain 'unknown_tc'"), "got: {err_wo}");
        let err_w = select_toolchains(&["unknown_tc".into()], &[], &config).unwrap_err();
        assert!(err_w.contains("unknown toolchain 'unknown_tc'"), "got: {err_w}");

        // Conflict between --with and --without is fatal
        let err_conflict =
            select_toolchains(&["alpha".into()], &["alpha".into()], &config).unwrap_err();
        assert!(err_conflict.contains("alpha"), "got: {err_conflict}");
    }

    #[test]
    fn test_select_profiles_order_dedup_and_unknown() {
        let config = load_config();

        // Command's profile comes first, then --profile names in order
        let selected = select_profiles(
            OsStr::new("claude"),
            &["codex".into(), "agy".into()],
            &config,
        )
        .unwrap();
        assert_eq!(selected, vec!["claude", "codex", "agy"]);

        // Profile named twice or matching command is applied once
        let dedup = select_profiles(
            OsStr::new("claude"),
            &["codex".into(), "claude".into(), "codex".into()],
            &config,
        )
        .unwrap();
        assert_eq!(dedup, vec!["claude", "codex"]);

        // Unknown command (e.g. tmux) selects only --profile names in order
        let wrapped = select_profiles(
            OsStr::new("tmux"),
            &["claude".into(), "codex".into(), "claude".into()],
            &config,
        )
        .unwrap();
        assert_eq!(wrapped, vec!["claude", "codex"]);

        // Unknown or untrimmed space profile fails naming the entry
        let err = select_profiles(OsStr::new("tmux"), &[" codex".into()], &config).unwrap_err();
        assert!(err.contains("' codex'"), "got: {err}");

        let err_empty = select_profiles(OsStr::new("tmux"), &["".into()], &config).unwrap_err();
        assert!(err_empty.contains("unknown profile ''"), "got: {err_empty}");
    }

    #[test]
    fn test_build_mount_plan_multi_profile_order_and_once() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = dir.path().join("project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let config = load_config();
        let opts = RunOptions {
            extra_dirs: vec![],
            agent_cmd: OsString::from("claude"),
            agent_args: vec![],
            no_ssh: false,
            with_toolchains: vec![],
            without_toolchains: vec![],
            profiles: vec!["codex".into(), "claude".into()],
        };
        let selected = select_profiles(&opts.agent_cmd, &opts.profiles, &config).unwrap();
        let lookup = MockLookup {
            vars: HashMap::new(),
            bins: HashMap::new(),
        };
        let resolved: Vec<_> = selected
            .iter()
            .map(|n| resolve_profile(n, &config.profiles[n], &home, &lookup).to_resolved_profile())
            .collect();
        prepare_host_state(&resolved).unwrap();

        assert!(home.join(".claude").is_dir());
        assert!(home.join(".claude.json").is_file());
        assert!(home.join(".codex").is_dir());

        let plan = build_mount_plan(&opts, &home, &cwd, 1000, &config, None, &resolved, &[]);

        let claude_mounts: Vec<_> = plan
            .mounts
            .iter()
            .enumerate()
            .filter(|(_, m)| m.target_path == home.join(".claude"))
            .collect();
        assert_eq!(claude_mounts.len(), 1, "claude state should be mounted exactly once");

        let codex_idx = plan
            .mounts
            .iter()
            .position(|m| m.target_path == home.join(".codex"))
            .expect("codex mount must exist");
        assert!(
            claude_mounts[0].0 < codex_idx,
            "command profile (claude) must mount before --profile (codex)"
        );
    }

    #[test]
    fn test_profile_resolution_uses_resolve_entry_and_missing_behaviors() {
        let dir = tempdir().unwrap();
        let base = fs::canonicalize(dir.path()).unwrap();
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(&home, home.join("link_to_home")).unwrap();

        let existing_runtime = home.join(".existing_runtime");
        fs::create_dir_all(&existing_runtime).unwrap();

        let profile = AgentProfileConfig {
            state: vec![
                StateEntry {
                    path: "${CUSTOM_STATE:-.default_state}".into(),
                    kind: "dir".into(),
                    init: None,
                },
                StateEntry {
                    path: "${UNSET_REQUIRED_VAR}/state".into(),
                    kind: "dir".into(),
                    init: None,
                },
            ],
            runtime: vec![
                ".existing_runtime".into(),
                ".optional_missing_runtime".into(),
                "${bin:missing_bin}/..".into(),
            ],
        };

        let mut vars = HashMap::new();
        vars.insert("CUSTOM_STATE".to_string(), "relocated_state".to_string());
        let lookup = MockLookup {
            vars,
            bins: HashMap::new(),
        };

        let report = resolve_profile("custom", &profile, &home, &lookup);
        let mut warnings = Vec::new();
        for s in &report.state {
            validate_entry_status(
                "profile",
                &report.name,
                &s.raw,
                &s.status,
                MissingBehavior::Create,
                &mut warnings,
            )
            .unwrap();
        }
        for r in &report.runtime {
            validate_entry_status(
                "profile",
                &report.name,
                &r.raw,
                &r.status,
                MissingBehavior::SkipSilently,
                &mut warnings,
            )
            .unwrap();
        }

        // Only unresolved entries emit a warning; missing state & missing runtime do not warn.
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("${UNSET_REQUIRED_VAR}/state"));
        assert!(warnings[1].contains("${bin:missing_bin}/.."));

        let resolved = report.to_resolved_profile();
        // Missing state entry is kept so prepare_host_state creates it; unresolved is skipped.
        assert_eq!(resolved.state.len(), 1);
        assert_eq!(resolved.state[0].path, home.join("relocated_state"));
        // Only existing runtime is mounted; missing runtime skipped silently.
        assert_eq!(resolved.runtime, vec![existing_runtime]);

        // Fatal InvalidRootOrHome checks: direct $HOME, /, ancestor /home, and symlink to $HOME
        let dangerous_vars = [
            home.to_string_lossy().to_string(),
            "/".to_string(),
            base.to_string_lossy().to_string(),
            home.join("link_to_home").to_string_lossy().to_string(),
        ];
        for bad_val in dangerous_vars {
            let mut bad_vars = HashMap::new();
            bad_vars.insert("CODEX_HOME".to_string(), bad_val.clone());
            let bad_lookup = MockLookup {
                vars: bad_vars,
                bins: HashMap::new(),
            };
            let config = load_config();
            let bad_report = resolve_profile("codex", &config.profiles["codex"], &home, &bad_lookup);
            let mut w = Vec::new();
            let err = validate_entry_status(
                "profile",
                "codex",
                &bad_report.state[0].raw,
                &bad_report.state[0].status,
                MissingBehavior::Create,
                &mut w,
            )
            .unwrap_err();
            assert!(
                err.contains("profile 'codex'") && err.contains("${CODEX_HOME:-.codex}"),
                "unexpected error for '{bad_val}': {err}"
            );
        }
    }

    #[test]
    fn test_merge_user_config_matches_by_written_text() {
        let mut config = load_config();
        // Re-declaring "${CODEX_HOME:-.codex}" matches and moves it from state to runtime
        let user_toml_match = r#"
            [profiles.codex]
            runtime = ["${CODEX_HOME:-.codex}"]
        "#;
        let user_cfg: UserConfigData = toml::from_str(user_toml_match).unwrap();
        merge_user_config(&mut config, user_cfg);
        let codex = &config.profiles["codex"];
        assert!(codex.state.is_empty(), "written text match should remove from state");
        assert!(codex.runtime.contains(&"${CODEX_HOME:-.codex}".to_string()));

        // Declaring ".codex" does NOT match "${CODEX_HOME:-.codex}"
        let mut config2 = load_config();
        let user_toml_nomatch = r#"
            [profiles.codex]
            runtime = [".codex"]
        "#;
        let user_cfg2: UserConfigData = toml::from_str(user_toml_nomatch).unwrap();
        merge_user_config(&mut config2, user_cfg2);
        assert!(
            config2.profiles["codex"]
                .state
                .iter()
                .any(|s| s.path == "${CODEX_HOME:-.codex}")
        );
    }
}
