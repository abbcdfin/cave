use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

struct HermeticFixture {
    _temp_dir: TempDir,
    fake_home: PathBuf,
    working_dir: PathBuf,
    sibling_project: PathBuf,
    host_tmp_marker: PathBuf,
    fake_claude_bin: PathBuf,
    fake_agy_bin: PathBuf,
    fake_aider_bin: PathBuf,
}

impl HermeticFixture {
    fn new() -> Self {
        cave::bwrap::check_bwrap_available().expect("bwrap is required for boundary tests");

        let temp_dir = tempfile::tempdir().expect("Failed to create tempdir for fixture");
        let root = temp_dir.path();

        let fake_home = root.join("fake_home");
        let working_dir = root.join("working_dir");
        let sibling_project = root.join("sibling_project");

        fs::create_dir_all(&fake_home).unwrap();
        fs::create_dir_all(&working_dir).unwrap();
        fs::create_dir_all(&sibling_project).unwrap();

        // Fake home contents
        let ssh_dir = fake_home.join(".ssh");
        fs::create_dir_all(&ssh_dir).unwrap();
        fs::write(ssh_dir.join("id_rsa"), "SECRET_KEY").unwrap();

        let config_dir = fake_home.join(".config").join("gcloud");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("credentials"), "TOKEN").unwrap();

        // Initialize declared claude state using policy::prepare_host_state
        let default_config = cave::policy::load_config();
        struct EmptyLookup;
        impl cave::policy::ExpansionLookup for EmptyLookup {
            fn lookup_var(&self, _var: &str) -> Option<String> {
                None
            }
            fn lookup_bin(&self, _bin: &str) -> Option<PathBuf> {
                None
            }
        }
        let claude_report = cave::policy::resolve_profile(
            "claude",
            &default_config.profiles["claude"],
            &fake_home,
            &EmptyLookup,
        );
        cave::policy::prepare_host_state(&[claude_report.to_resolved_profile()]).unwrap();

        let cache_dir = fake_home.join(".cache");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(cache_dir.join("cache.txt"), "cached data").unwrap();

        fs::write(fake_home.join(".gitconfig"), "[user]\n  name = Test User\n").unwrap();

        // Working dir contents
        fs::write(working_dir.join("project_file.txt"), "hello project").unwrap();
        // Symlink pointing to outside sensitive directory
        symlink(&ssh_dir, working_dir.join("link_to_ssh")).unwrap();

        // Fake claude agent binary (symlink to sh so it can execute scripts while triggering claude profile)
        let fake_claude_bin = working_dir.join("claude");
        symlink("/bin/sh", &fake_claude_bin).unwrap();

        // Fake agy agent binary (symlink to sh so it can execute scripts while triggering agy profile)
        let fake_agy_bin = working_dir.join("agy");
        symlink("/bin/sh", &fake_agy_bin).unwrap();

        // Fake aider agent binary (symlink to sh so it can execute scripts while triggering aider profile)
        let fake_aider_bin = working_dir.join("aider");
        symlink("/bin/sh", &fake_aider_bin).unwrap();

        // Host gemini state and IDE directories
        let gemini_dir = fake_home.join(".gemini");
        fs::create_dir_all(&gemini_dir).unwrap();
        fs::write(gemini_dir.join("GEMINI.md"), "# Gemini settings").unwrap();

        let agy_bin_dir = gemini_dir.join("antigravity-cli").join("bin");
        fs::create_dir_all(&agy_bin_dir).unwrap();
        fs::write(agy_bin_dir.join("tool.sh"), "#!/bin/sh\necho tool").unwrap();

        let antigravity_dir = fake_home.join(".antigravity");
        fs::create_dir_all(&antigravity_dir).unwrap();
        fs::write(antigravity_dir.join("extensions.json"), "extensions").unwrap();

        let config_antigravity_dir = fake_home.join(".config").join("Antigravity");
        fs::create_dir_all(&config_antigravity_dir).unwrap();
        fs::write(config_antigravity_dir.join("cookies"), "cookies").unwrap();

        // Host aider state
        let aider_dir = fake_home.join(".aider");
        fs::create_dir_all(&aider_dir).unwrap();
        fs::write(aider_dir.join("analytics.json"), "{}").unwrap();
        fs::write(fake_home.join(".aider.conf.yml"), "model: sonnet\n").unwrap();

        // Sibling project
        fs::write(sibling_project.join("secret_sibling.txt"), "sibling data").unwrap();

        // Host /tmp marker
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let marker_name = format!("cave_test_host_tmp_marker_{}_{}.txt", std::process::id(), nanos);
        let host_tmp_marker = PathBuf::from("/tmp").join(marker_name);
        fs::write(&host_tmp_marker, "host marker").unwrap();

        HermeticFixture {
            _temp_dir: temp_dir,
            fake_home,
            working_dir,
            sibling_project,
            host_tmp_marker,
            fake_claude_bin,
            fake_agy_bin,
            fake_aider_bin,
        }
    }

    fn run_cave(&self, args: &[&str], script: &str) -> std::process::Output {
        self.run_cave_agent("sh", args, script)
    }

    fn run_cave_agent(&self, agent: &str, args: &[&str], script: &str) -> std::process::Output {
        let cave_bin = env!("CARGO_BIN_EXE_cave");
        let mut cmd = Command::new(cave_bin);
        // Automatically inject set -eu into every test script
        let wrapped_script = format!("set -eu\n{}\necho '__SENTINEL_DONE__'", script);
        cmd.args(args)
            .arg(agent)
            .arg("-c")
            .arg(&wrapped_script)
            .current_dir(&self.working_dir)
            .env("HOME", &self.fake_home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("SSH_AUTH_SOCK")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            // Keep default fixture deterministic regardless of host /usr/bin/docker and /run/docker.sock
            .env("DOCKER_HOST", "tcp://127.0.0.1:1")
            .env("TEST_HOST_VAR", "preserved_value")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmp/fake_dbus");

        cmd.output().expect("Failed to execute cave binary")
    }

    fn assert_success_with_sentinel(&self, output: &std::process::Output) {
        assert!(
            output.status.success(),
            "Process failed. Exit code: {:?}\nStdout: {}\nStderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("__SENTINEL_DONE__"),
            "Command did not execute through to sentinel! Stdout: {}\nStderr: {}",
            stdout,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for HermeticFixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.host_tmp_marker);
    }
}

#[test]
fn test_harness_catches_failure() {
    let fixture = HermeticFixture::new();
    let output1 = fixture.run_cave(&[], "exit 1");
    assert!(!output1.status.success());
    assert!(!String::from_utf8_lossy(&output1.stdout).contains("__SENTINEL_DONE__"));

    let output2 = fixture.run_cave(&[], "false");
    assert!(!output2.status.success());
    assert!(!String::from_utf8_lossy(&output2.stdout).contains("__SENTINEL_DONE__"));

    let output3 = fixture.run_cave(&[], "if true; then exit 42; fi");
    assert_eq!(output3.status.code(), Some(42));
    assert!(!String::from_utf8_lossy(&output3.stdout).contains("__SENTINEL_DONE__"));
}

#[test]
fn test_outside_allowed_directories_are_hidden() {
    let fixture = HermeticFixture::new();
    let script = r#"
        if [ -e "$HOME/.ssh" ]; then echo "Failure: ~/.ssh is visible"; exit 1; fi
        if [ -e "$HOME/.config" ]; then echo "Failure: ~/.config is visible"; exit 1; fi
        if [ -e "$SIBLING" ]; then echo "Failure: sibling project is visible"; exit 1; fi
    "#;

    let output = fixture.run_cave(
        &[],
        &format!("SIBLING='{}' {}", fixture.sibling_project.display(), script),
    );
    fixture.assert_success_with_sentinel(&output);
}

#[test]
fn test_symlinks_pointing_outside_dangle() {
    let fixture = HermeticFixture::new();
    let script = r#"
        if [ ! -L link_to_ssh ]; then echo "Failure: link_to_ssh is not a symlink"; exit 1; fi
        if [ -e link_to_ssh ]; then echo "Failure: link_to_ssh target resolved when it should dangle"; exit 1; fi
    "#;

    let output = fixture.run_cave(&[], script);
    fixture.assert_success_with_sentinel(&output);
}

#[test]
fn test_read_only_boundaries() {
    let fixture = HermeticFixture::new();
    let ro_dir = fixture._temp_dir.path().join("extra_ro");
    fs::create_dir_all(&ro_dir).unwrap();

    let script = r#"
        if touch /usr/test_ro_file 2>/dev/null; then echo "Failure: /usr was writable"; exit 1; fi
        if touch /etc/test_ro_file 2>/dev/null; then echo "Failure: /etc was writable"; exit 1; fi
        if touch /var/test_ro_file 2>/dev/null; then echo "Failure: /var was writable"; exit 1; fi
        if touch "$HOME/.gitconfig" 2>/dev/null; then echo "Failure: ~/.gitconfig was writable"; exit 1; fi
        if touch "$EXTRA_RO/test_ro_file" 2>/dev/null; then echo "Failure: EXTRA_RO was writable"; exit 1; fi
    "#;

    let ro_arg = format!("{}", ro_dir.display());
    let output = fixture.run_cave(
        &["--ro-dir", &ro_arg],
        &format!("EXTRA_RO='{}' {}", ro_dir.display(), script),
    );
    fixture.assert_success_with_sentinel(&output);

    // Host verification: verify nothing was created on the host
    assert!(!ro_dir.join("test_ro_file").exists());
}

#[test]
fn test_read_write_working_dir_and_allowed_paths() {
    let fixture = HermeticFixture::new();
    let extra_dir = fixture._temp_dir.path().join("extra_rw");
    fs::create_dir_all(&extra_dir).unwrap();

    let script = r#"
        echo "working" > project_new.txt
        echo "extra" > "$EXTRA_RW/extra_new.txt"
        echo "cache" > "$HOME/.cache/new_cache.txt"
        echo "claude" > "$HOME/.claude/new_claude.txt"
    "#;

    let extra_arg = format!("{}", extra_dir.display());
    let claude_agent = format!("{}", fixture.fake_claude_bin.display());
    let output = fixture.run_cave_agent(
        &claude_agent,
        &["--dir", &extra_arg],
        &format!("EXTRA_RW='{}' {}", extra_dir.display(), script),
    );
    fixture.assert_success_with_sentinel(&output);

    // Verify written files actually exist on host
    assert_eq!(
        fs::read_to_string(fixture.working_dir.join("project_new.txt")).unwrap(),
        "working\n"
    );
    assert_eq!(
        fs::read_to_string(extra_dir.join("extra_new.txt")).unwrap(),
        "extra\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.fake_home.join(".cache").join("new_cache.txt")).unwrap(),
        "cache\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.fake_home.join(".claude").join("new_claude.txt")).unwrap(),
        "claude\n"
    );
}

#[test]
fn test_private_temporary_and_run_filesystems() {
    let fixture = HermeticFixture::new();
    let script = r#"
        if [ -e "$HOST_MARKER" ]; then echo "Failure: host tmp marker is visible"; exit 1; fi
        echo "sandboxed" > /tmp/sandboxed_tmp.txt
        echo "scratch" > /var/tmp/sandboxed_scratch.txt
        UID_VAL="$(id -u)"
        if [ ! -d "/run/user/$UID_VAL" ]; then echo "Failure: /run/user/$UID does not exist"; exit 1; fi
        if [ -n "$(ls -A "/run/user/$UID_VAL")" ]; then echo "Failure: /run/user/$UID is not empty"; exit 1; fi
        PERMS="$(stat -c %a "/run/user/$UID_VAL")"
        if [ "$PERMS" != "700" ]; then echo "Failure: /run/user/$UID permissions are $PERMS (expected 700)"; exit 1; fi
    "#;

    let output = fixture.run_cave(
        &[],
        &format!("HOST_MARKER='{}' {}", fixture.host_tmp_marker.display(), script),
    );
    fixture.assert_success_with_sentinel(&output);

    // Hidden Docker socket assertion moves under --without docker (without DOCKER_HOST override)
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let hidden_sock_out = Command::new(cave_bin)
        .args([
            "--without",
            "docker",
            "sh",
            "-c",
            r#"
            set -eu
            if [ -e /run/docker.sock ]; then echo "Failure: /run/docker.sock is visible"; exit 1; fi
            if [ -e /var/run/docker.sock ]; then echo "Failure: /var/run/docker.sock is visible"; exit 1; fi
            echo '__SENTINEL_DONE__'
            "#,
        ])
        .current_dir(&fixture.working_dir)
        .env("HOME", &fixture.fake_home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("DOCKER_HOST")
        .output()
        .expect("Failed to execute cave --without docker");
    fixture.assert_success_with_sentinel(&hidden_sock_out);

    // Host /tmp and /var/tmp must NOT have the sandbox files
    assert!(!Path::new("/tmp/sandboxed_tmp.txt").exists());
    assert!(!Path::new("/var/tmp/sandboxed_scratch.txt").exists());
}

#[test]
fn test_overrides_dir_tmp_and_ro_working_dir() {
    let fixture = HermeticFixture::new();

    // 1. --dir /tmp should expose the host /tmp marker
    let output_tmp = fixture.run_cave(
        &["--dir", "/tmp"],
        &format!("if [ ! -f '{}' ]; then echo 'Host marker missing with --dir /tmp'; exit 1; fi", fixture.host_tmp_marker.display()),
    );
    fixture.assert_success_with_sentinel(&output_tmp);

    // 2. --ro-dir . should make working dir read-only
    let output_ro_cwd = fixture.run_cave(
        &["--ro-dir", "."],
        "if touch write_attempt 2>/dev/null; then echo 'Write succeeded on read-only CWD'; exit 1; fi",
    );
    fixture.assert_success_with_sentinel(&output_ro_cwd);
}

#[test]
fn test_cli_version_output() {
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let output = Command::new(cave_bin)
        .arg("--version")
        .output()
        .expect("Failed to execute cave --version");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected_prefix = format!("cave {}", env!("CARGO_PKG_VERSION"));
    assert!(
        stdout.starts_with(&expected_prefix),
        "Expected output to start with '{expected_prefix}', got: {stdout}"
    );
}

#[test]
fn test_environment_variables_sanitization() {
    let fixture = HermeticFixture::new();
    let script = r#"
        if [ "$TEST_HOST_VAR" != "preserved_value" ]; then echo "Host variable not preserved"; exit 1; fi
        if [ -n "${SSH_AUTH_SOCK:-}" ]; then echo "SSH_AUTH_SOCK was not unset"; exit 1; fi
        if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then echo "DBUS_SESSION_BUS_ADDRESS was not unset"; exit 1; fi
        UID_VAL="$(id -u)"
        if [ "$XDG_RUNTIME_DIR" != "/run/user/$UID_VAL" ]; then echo "XDG_RUNTIME_DIR is wrong: $XDG_RUNTIME_DIR"; exit 1; fi
    "#;

    let output = fixture.run_cave(&[], script);
    fixture.assert_success_with_sentinel(&output);
}

#[test]
fn test_process_namespace_isolation() {
    let fixture = HermeticFixture::new();
    let host_pid = std::process::id();
    let script = format!(
        r#"
        # Host runner PID must not exist in sandbox /proc
        if [ -d "/proc/{host_pid}" ]; then
            echo "Failure: host runner PID {host_pid} is visible in sandbox /proc";
            exit 1;
        fi
        "#
    );

    let output = fixture.run_cave(&[], &script);
    fixture.assert_success_with_sentinel(&output);
}

#[test]
fn test_killing_cave_kills_agent_process() {
    let fixture = HermeticFixture::new();
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let unique_tag = format!("cave_canary_{}_{}", std::process::id(), nanos % 100_000);

    // Spawn cave running a background sleep carrying our unique tag
    let mut child = Command::new(cave_bin)
        .arg("sh")
        .arg("-c")
        .arg(format!("exec sleep 120 # {}", unique_tag))
        .current_dir(&fixture.working_dir)
        .env("HOME", &fixture.fake_home)
        .env_remove("XDG_CONFIG_HOME")
        .env("DOCKER_HOST", "tcp://127.0.0.1:1")
        .spawn()
        .expect("Failed to spawn cave");

    // Poll on host to verify the inner sleep process IS actually running
    let mut started = false;
    for _ in 0..50 {
        let pgrep = Command::new("pgrep")
            .arg("-f")
            .arg(&unique_tag)
            .output();
        if let Ok(out) = pgrep {
            started = out.status.success() && !out.stdout.is_empty();
            if started {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(started, "Agent process with tag '{}' failed to start on host", unique_tag);

    // Kill the cave process
    child.kill().expect("Failed to kill cave child process");
    let _ = child.wait();

    // Poll on host to verify the child process is reaped
    let mut terminated = false;
    let mut last_leak_info = String::new();
    for _ in 0..40 {
        let pgrep_after = Command::new("pgrep")
            .arg(&unique_tag)
            .output()
            .expect("Failed to run pgrep");
        if !pgrep_after.status.success() || pgrep_after.stdout.is_empty() {
            terminated = true;
            break;
        }

        // Verify if any matched PID is still actively running (not a Zombie 'Z' / Dead 'X')
        let pids_str = String::from_utf8_lossy(&pgrep_after.stdout);
        let mut any_alive = false;
        let mut alive_pids = Vec::new();
        for pid_str in pids_str.lines() {
            let pid_str = pid_str.trim();
            if pid_str.is_empty() {
                continue;
            }
            if let Ok(stat) = fs::read_to_string(format!("/proc/{}/stat", pid_str)) {
                // The 3rd field in /proc/[pid]/stat is the process state (e.g. R, S, D, Z, X)
                if let Some(state) = stat.split_whitespace().nth(2) {
                    if state != "Z" && state != "X" {
                        any_alive = true;
                        alive_pids.push(format!("{pid_str} (state {state})"));
                    }
                } else {
                    any_alive = true;
                    alive_pids.push(pid_str.to_string());
                }
            }
        }
        if !any_alive {
            terminated = true;
            break;
        }
        last_leak_info = alive_pids.join(", ");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        terminated,
        "Agent process with tag '{}' leaked on host after cave was killed! Matches:\n{}",
        unique_tag,
        last_leak_info
    );
}

#[test]
fn test_non_utf8_arguments_pass_unmangled() {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;

        let fixture = HermeticFixture::new();
        let raw_bytes = vec![b'x', 0xff, b'y'];
        let non_utf8_arg = OsString::from_vec(raw_bytes.clone());

        let cave_bin = env!("CARGO_BIN_EXE_cave");
        let output = Command::new(cave_bin)
            .arg("python3")
            .arg("-c")
            .arg("import sys; sys.stdout.buffer.write(sys.argv[1].encode('utf-8', 'surrogateescape'))")
            .arg(non_utf8_arg)
            .current_dir(&fixture.working_dir)
            .env("HOME", &fixture.fake_home)
            .output()
            .expect("Failed to run cave with non-utf8 argument");

        assert!(output.status.success(), "Process failed: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(output.stdout, raw_bytes);
    }
}

#[test]
fn test_agy_profile_boundary() {
    let fixture = HermeticFixture::new();

    let script = r#"
        # 1. ~/.gemini is read-write, including antigravity-cli/bin for agentapi script creation
        echo "cave agy write test" > "$HOME/.gemini/test_write.txt"
        test -f "$HOME/.gemini/test_write.txt"
        echo "agentapi script" > "$HOME/.gemini/antigravity-cli/bin/agentapi"
        test -f "$HOME/.gemini/antigravity-cli/bin/agentapi"

        # 2. ~/.antigravity and ~/.config/Antigravity are hidden
        if test -e "$HOME/.antigravity"; then
            echo "FAIL: ~/.antigravity is visible!"
            exit 1
        fi
        if test -e "$HOME/.config/Antigravity"; then
            echo "FAIL: ~/.config/Antigravity is visible!"
            exit 1
        fi

        # 3. ~/.ssh is hidden
        if test -e "$HOME/.ssh"; then
            echo "FAIL: ~/.ssh is visible!"
            exit 1
        fi
    "#;

    let output = fixture.run_cave_agent(fixture.fake_agy_bin.to_str().unwrap(), &[], script);
    fixture.assert_success_with_sentinel(&output);

    // Verify on host that the write to ~/.gemini persisted
    let host_write = fixture.fake_home.join(".gemini").join("test_write.txt");
    assert!(host_write.exists(), "Host ~/.gemini state was not written!");
    let content = fs::read_to_string(host_write).unwrap();
    assert_eq!(content.trim(), "cave agy write test");

    let host_agentapi = fixture.fake_home.join(".gemini").join("antigravity-cli").join("bin").join("agentapi");
    assert!(host_agentapi.exists(), "Host agentapi was not written!");
}

#[test]
fn test_aider_profile_boundary() {
    let fixture = HermeticFixture::new();

    // Host fixture has existing user config
    fs::write(fixture.fake_home.join(".aider.conf.yml"), "initial_conf: true\n").unwrap();

    let script = r#"
        # 1. ~/.aider.conf.yml is read-only runtime
        test -f "$HOME/.aider.conf.yml"
        if echo "verbose: true" >> "$HOME/.aider.conf.yml" 2>/dev/null; then
            echo "FAIL: ~/.aider.conf.yml should be read-only!"
            exit 1
        fi

        # 2. ~/.aider is read-write state
        echo "session" > "$HOME/.aider/session.txt"
        test -f "$HOME/.aider/session.txt"

        # 3. Sensitive directories stay hidden
        if test -e "$HOME/.ssh"; then
            echo "FAIL: ~/.ssh is visible!"
            exit 1
        fi
    "#;

    let output = fixture.run_cave_agent(fixture.fake_aider_bin.to_str().unwrap(), &[], script);
    fixture.assert_success_with_sentinel(&output);

    // Verify on host that conf was NOT modified, but session was created
    let host_conf = fixture.fake_home.join(".aider.conf.yml");
    let conf_content = fs::read_to_string(host_conf).unwrap();
    assert_eq!(conf_content.trim(), "initial_conf: true");

    let host_session = fixture.fake_home.join(".aider").join("session.txt");
    assert!(host_session.exists());
}

#[test]
fn test_shell_profile_silences_unknown_warning() {
    let fixture = HermeticFixture::new();

    let output = fixture.run_cave_agent("sh", &[], "true");
    assert!(output.status.success());

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("Warning: no profile for agent 'sh'"),
        "stderr should NOT contain warning for configured shell 'sh', got: {stderr}"
    );
}

#[test]
fn test_unknown_agent_warning_emitted_to_stderr() {
    let fixture = HermeticFixture::new();

    let fake_unknown_bin = fixture.working_dir.join("unknown_agent_xyz");
    symlink("/bin/sh", &fake_unknown_bin).unwrap();

    let output = fixture.run_cave_agent(fake_unknown_bin.to_str().unwrap(), &[], "true");
    assert!(output.status.success(), "Process failed with unknown agent: {:?}", output);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Warning: no profile for agent 'unknown_agent_xyz'; $HOME is ephemeral and state will not persist. Use --dir to mount host paths."),
        "Expected unknown agent warning on stderr, got: {stderr}"
    );
}

#[test]
fn test_user_config_file_layering_boundary() {
    let fixture = HermeticFixture::new();

    // 1. Create a user config file inside fake_home: ~/.config/cave/profiles.toml
    let cave_cfg_dir = fixture.fake_home.join(".config").join("cave");
    fs::create_dir_all(&cave_cfg_dir).unwrap();
    let user_toml = r#"
        [defaults]
        ro_home = [".custom_allowed_tool"]
    "#;
    fs::write(cave_cfg_dir.join("profiles.toml"), user_toml).unwrap();

    // 2. Create the target path on host inside fake_home
    let custom_tool_dir = fixture.fake_home.join(".custom_allowed_tool");
    fs::create_dir_all(&custom_tool_dir).unwrap();
    fs::write(custom_tool_dir.join("tool.txt"), "user config allowed tool").unwrap();

    let script = r#"
        # 1. Path added only by user config file is mounted read-only
        test -f "$HOME/.custom_allowed_tool/tool.txt"
        if echo "write test" >> "$HOME/.custom_allowed_tool/tool.txt" 2>/dev/null; then
            echo "FAIL: .custom_allowed_tool should be read-only!"
            exit 1
        fi

        # 2. ~/.config/cave/ is not visible inside the sandbox
        if test -e "$HOME/.config/cave"; then
            echo "FAIL: ~/.config/cave is visible inside sandbox!"
            exit 1
        fi
    "#;

    let output = fixture.run_cave(&[], script);
    fixture.assert_success_with_sentinel(&output);
}

#[test]
fn test_user_config_malformed_fails_fatal() {
    let fixture = HermeticFixture::new();

    let cave_cfg_dir = fixture.fake_home.join(".config").join("cave");
    fs::create_dir_all(&cave_cfg_dir).unwrap();
    fs::write(cave_cfg_dir.join("profiles.toml"), "bad = [ toml").unwrap();

    let output = fixture.run_cave(&[], "true");
    assert!(!output.status.success(), "cave should fail with malformed user config");
    assert_eq!(output.status.code(), Some(1));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Error parsing user config file"), "stderr was: {stderr}");
    assert!(stderr.contains("line"), "stderr was: {stderr}");
}

#[test]
fn test_doctor_command_outputs_diagnostics() {
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let output = Command::new(cave_bin)
        .arg("--doctor")
        .output()
        .expect("Failed to execute cave --doctor");

    assert!(output.status.success(), "cave --doctor failed: {:?}", output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("bubblewrap found"));
    assert!(stdout.contains("/var/run is a symlink"));
    assert!(stdout.contains("--without docker"));
    assert!(stdout.contains("sandbox /etc/resolv.conf contains configured nameserver"));
    assert!(stdout.contains("Loaded configuration sources:"));
    assert!(stdout.contains("Effective merged configuration:"));
    assert!(stdout.contains("[claude]"));
    assert!(stdout.contains("[agy]"));
    assert!(stdout.contains("[aider]"));
    assert!(stdout.contains("[docker] (on by default)"));
    assert!(stdout.contains("default:   true"));
    assert!(stdout.contains("sockets:   [\"${DOCKER_HOST:-unix:///var/run/docker.sock}\"]"));
}

#[test]
fn test_real_aider_version_execution() {
    // If aider is installed on the host (e.g. via uv in ~/.local/bin), verify it runs under cave
    let which_aider = Command::new("which")
        .arg("aider")
        .output();

    if let Ok(out) = which_aider {
        if !out.status.success() {
            println!("aider not found on PATH, skipping test_real_aider_version_execution");
            return;
        }
        let aider_path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !aider_path.is_empty() && Path::new(&aider_path).exists() {
            let cave_bin = env!("CARGO_BIN_EXE_cave");
            let cave_output = Command::new(cave_bin)
                .arg("aider")
                .arg("--version")
                .output()
                .expect("Failed to run cave aider --version");

            assert!(
                cave_output.status.success(),
                "cave aider --version failed: status={:?}, stderr={}",
                cave_output.status,
                String::from_utf8_lossy(&cave_output.stderr)
            );
            let version_stdout = String::from_utf8_lossy(&cave_output.stdout);
            assert!(
                version_stdout.contains("aider"),
                "Expected 'aider' in version output, got: {version_stdout}"
            );
        }
    }
}

struct AgentChildGuard {
    child: std::process::Child,
}

impl Drop for AgentChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn test_ssh_agent_forwarding_and_isolation() {
    // 1. Verify required host tools
    for tool in &["ssh-agent", "ssh-keygen", "ssh-add"] {
        let res = Command::new("which").arg(tool).output();
        if res.is_err() || !res.unwrap().status.success() {
            println!("{tool} not found on PATH, skipping test_ssh_agent_forwarding_and_isolation");
            return;
        }
    }

    let temp_dir = tempfile::tempdir().expect("Failed to create tempdir");
    let root = temp_dir.path();
    let agent_sock = root.join("agent.sock");
    let test_home = root.join("test_home");
    let working_dir = root.join("working_dir");

    fs::create_dir_all(test_home.join(".ssh")).unwrap();
    fs::create_dir_all(&working_dir).unwrap();

    fs::write(test_home.join(".ssh").join("config"), "# host ssh config\n").unwrap();
    fs::write(test_home.join(".ssh").join("known_hosts"), "# host known hosts\n").unwrap();

    // Generate throwaway ed25519 key
    let key_file = test_home.join(".ssh").join("id_ed25519");
    let keygen_out = Command::new("ssh-keygen")
        .args(["-t", "ed25519", "-N", "", "-f"])
        .arg(&key_file)
        .args(["-C", "cave-test-key"])
        .output()
        .expect("Failed to run ssh-keygen");
    assert!(keygen_out.status.success(), "ssh-keygen failed: {}", String::from_utf8_lossy(&keygen_out.stderr));

    // Start ephemeral ssh-agent
    let agent_child = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&agent_sock)
        .spawn()
        .expect("Failed to spawn ssh-agent");
    let _agent_guard = AgentChildGuard { child: agent_child };

    // Wait for agent socket to appear
    let mut ready = false;
    for _ in 0..50 {
        if agent_sock.exists() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "ssh-agent socket failed to appear at {}", agent_sock.display());

    // Add key to agent
    let add_out = Command::new("ssh-add")
        .env("SSH_AUTH_SOCK", &agent_sock)
        .arg(&key_file)
        .output()
        .expect("Failed to run ssh-add");
    assert!(add_out.status.success(), "ssh-add failed: {}", String::from_utf8_lossy(&add_out.stderr));

    let cave_bin = env!("CARGO_BIN_EXE_cave");

    // Case 1: Forwarded agent inside cave shows key fingerprint, private key is hidden, config/known_hosts are RO
    let test_script = r#"
        set -eu
        # 1. ssh-add -l inside cave lists key with comment
        ssh-add -l > /tmp/keys.txt
        grep "cave-test-key" /tmp/keys.txt

        # 2. Private key ~/.ssh/id_ed25519 is strictly hidden
        if [ -e "$HOME/.ssh/id_ed25519" ]; then
            echo "LEAK: private key is visible inside sandbox!"
            exit 1
        fi

        # 3. ~/.ssh/config and known_hosts are visible and read-only
        if [ ! -f "$HOME/.ssh/config" ]; then
            echo "FAIL: ~/.ssh/config is missing"
            exit 1
        fi
        if touch "$HOME/.ssh/config" 2>/dev/null; then
            echo "FAIL: ~/.ssh/config was writable"
            exit 1
        fi

        if [ ! -f "$HOME/.ssh/known_hosts" ]; then
            echo "FAIL: ~/.ssh/known_hosts is missing"
            exit 1
        fi
        if touch "$HOME/.ssh/known_hosts" 2>/dev/null; then
            echo "FAIL: ~/.ssh/known_hosts was writable"
            exit 1
        fi

        # 5. ssh configuration parses cleanly inside sandbox (verifies /etc/ssh/ssh_config.d tmpfs masking)
        ssh -G localhost > /dev/null

        echo "__SENTINEL_DONE__"
    "#;

    let out1 = Command::new(cave_bin)
        .arg("sh")
        .arg("-c")
        .arg(test_script)
        .current_dir(&working_dir)
        .env("HOME", &test_home)
        .env("SSH_AUTH_SOCK", &agent_sock)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert!(
        out1.status.success(),
        "Case 1 failed: status={:?}\nstdout: {}\nstderr: {}",
        out1.status,
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(String::from_utf8_lossy(&out1.stdout).contains("__SENTINEL_DONE__"));

    // Case 2: --no-ssh flag disables agent forwarding; ssh-add -l exits 2
    let out2 = Command::new(cave_bin)
        .arg("--no-ssh")
        .arg("sh")
        .arg("-c")
        .arg("ssh-add -l")
        .current_dir(&working_dir)
        .env("HOME", &test_home)
        .env("SSH_AUTH_SOCK", &agent_sock)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(
        out2.status.code(),
        Some(2),
        "Expected ssh-add -l to exit 2 with --no-ssh, got {:?}\nstdout: {}\nstderr: {}",
        out2.status.code(),
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr)
    );

    // Case 3: Stale socket (missing file) warns on stderr and ssh-add -l exits 2
    let stale_path = root.join("missing.sock");
    let out3 = Command::new(cave_bin)
        .arg("sh")
        .arg("-c")
        .arg("ssh-add -l")
        .current_dir(&working_dir)
        .env("HOME", &test_home)
        .env("SSH_AUTH_SOCK", &stale_path)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(out3.status.code(), Some(2));
    let stderr3 = String::from_utf8_lossy(&out3.stderr);
    assert!(
        stderr3.contains("Warning: SSH_AUTH_SOCK points to a missing socket; ssh-agent not forwarded."),
        "Expected stale socket warning, got: {stderr3}"
    );

    // Case 4: Stale socket (regular file, not a socket) warns on stderr and ssh-add -l exits 2
    let regular_file = root.join("not_a_socket.txt");
    fs::write(&regular_file, "plain file").unwrap();
    let out4 = Command::new(cave_bin)
        .arg("sh")
        .arg("-c")
        .arg("ssh-add -l")
        .current_dir(&working_dir)
        .env("HOME", &test_home)
        .env("SSH_AUTH_SOCK", &regular_file)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(out4.status.code(), Some(2));
    let stderr4 = String::from_utf8_lossy(&out4.stderr);
    assert!(
        stderr4.contains("Warning: SSH_AUTH_SOCK points to a missing socket; ssh-agent not forwarded."),
        "Expected stale socket warning for regular file, got: {stderr4}"
    );
}

#[test]
fn test_toolchain_flutter_boundary_and_isolation() {
    let fixture = HermeticFixture::new();
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let test_home = &fixture.fake_home;
    let working_dir = &fixture.working_dir;

    // Set up sensitive files in fake home that must remain hidden
    let gradle_dir = test_home.join(".gradle");
    fs::create_dir_all(&gradle_dir).unwrap();
    fs::write(gradle_dir.join("gradle.properties"), "SECRET_SIGNING_PASSWORD=12345\n").unwrap();

    let android_dir = test_home.join(".android");
    fs::create_dir_all(&android_dir).unwrap();
    fs::write(android_dir.join("adbkey"), "PRIVATE_ADB_KEY\n").unwrap();

    // Set up a runtime file (e.g. .config/flutter) and .android/debug.keystore
    let config_flutter = test_home.join(".config").join("flutter");
    fs::create_dir_all(&config_flutter).unwrap();
    fs::write(config_flutter.join("settings"), "test-settings\n").unwrap();
    fs::write(android_dir.join("debug.keystore"), "FAKE_KEYSTORE\n").unwrap();

    // Set up a fake Flutter SDK outside HOME
    let sdk_dir = fixture._temp_dir.path().join("fake_flutter_sdk");
    let sdk_bin = sdk_dir.join("bin");
    fs::create_dir_all(&sdk_bin).unwrap();
    let real_flutter = sdk_bin.join("flutter");
    fs::write(&real_flutter, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&real_flutter).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&real_flutter, perms).unwrap();
    }

    // Set up flutter sentinel package packages/flutter_tools in fake SDK
    let flutter_tools = sdk_dir.join("packages").join("flutter_tools");
    fs::create_dir_all(&flutter_tools).unwrap();
    fs::write(flutter_tools.join("marker"), "sentinel").unwrap();

    // Reach flutter through a symlink on PATH
    let symlink_bin_dir = fixture._temp_dir.path().join("path_bin");
    fs::create_dir_all(&symlink_bin_dir).unwrap();
    let flutter_symlink = symlink_bin_dir.join("flutter");
    symlink(&real_flutter, &flutter_symlink).unwrap();

    let test_path = format!("{}:{}", symlink_bin_dir.display(), std::env::var("PATH").unwrap_or_default());

    // Case 1: Active toolchain --with flutter
    // - SDK is writable
    // - runtime entry (.config/flutter) is read-only
    // - ~/.gradle/gradle.properties and ~/.android/adbkey are NOT visible
    let test_script = r#"
        # 1. Check SDK is writable (touching a file in the SDK succeeds)
        touch "$SDK_DIR/can_write.txt"
        if [ ! -f "$SDK_DIR/can_write.txt" ]; then
            echo "Failure: SDK directory is not writable"
            exit 1
        fi

        # 2. Check runtime entry is read-only (touching file under .config/flutter fails)
        if touch "$HOME/.config/flutter/fail_write.txt" 2>/dev/null; then
            echo "Failure: .config/flutter was writable, expected read-only"
            exit 1
        fi

        # 3. Check .gradle/gradle.properties is not visible
        if [ -e "$HOME/.gradle/gradle.properties" ]; then
            echo "Failure: .gradle/gradle.properties is visible"
            exit 1
        fi

        # 4. Check .android/adbkey is not visible
        if [ -e "$HOME/.android/adbkey" ]; then
            echo "Failure: .android/adbkey is visible"
            exit 1
        fi

        # But .android/debug.keystore IS visible and read-only
        if [ ! -f "$HOME/.android/debug.keystore" ]; then
            echo "Failure: .android/debug.keystore should be mounted"
            exit 1
        fi
        if touch "$HOME/.android/debug.keystore" 2>/dev/null; then
            echo "Failure: .android/debug.keystore was writable, expected read-only"
            exit 1
        fi

        echo "__SENTINEL_DONE__"
    "#;

    let out1 = Command::new(cave_bin)
        .arg("--with")
        .arg("flutter")
        .arg("sh")
        .arg("-c")
        .arg(format!("SDK_DIR='{}' {}", sdk_dir.display(), test_script))
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &test_path)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert!(
        out1.status.success(),
        "Case 1 failed: status={:?}\nstdout: {}\nstderr: {}",
        out1.status,
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(String::from_utf8_lossy(&out1.stdout).contains("__SENTINEL_DONE__"));

    // Case 2: Missing flutter exits 1 naming the entry (independent of host)
    let isolated_bin = fixture._temp_dir.path().join("isolated_bin");
    fs::create_dir_all(&isolated_bin).unwrap();
    let host_bwrap = cave::bwrap::which_binary("bwrap").expect("bwrap on host");
    let _ = symlink(&host_bwrap, isolated_bin.join("bwrap"));
    let host_sh = cave::bwrap::which_binary("sh").expect("sh on host");
    let _ = symlink(&host_sh, isolated_bin.join("sh"));

    let out2 = Command::new(cave_bin)
        .arg("--with")
        .arg("flutter")
        .arg("sh")
        .arg("-c")
        .arg("true")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &isolated_bin)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(out2.status.code(), Some(1));
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr2.contains("${bin:flutter}"),
        "Expected error naming '${{bin:flutter}}', got: {stderr2}"
    );

    // Case 3: Unknown --with name exits 1
    let out3 = Command::new(cave_bin)
        .arg("--with")
        .arg("nonexistent_toolchain_xyz")
        .arg("sh")
        .arg("-c")
        .arg("true")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &test_path)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(out3.status.code(), Some(1));
    let stderr3 = String::from_utf8_lossy(&out3.stderr);
    assert!(
        stderr3.contains("unknown toolchain 'nonexistent_toolchain_xyz'"),
        "Expected error naming unknown toolchain, got: {stderr3}"
    );

    // Case 4: Plain flutter script at $HOME/bin/flutter (1b: flutter not in SDK exits 1 before running)
    let home_bin = test_home.join("bin");
    fs::create_dir_all(&home_bin).unwrap();
    let home_flutter = home_bin.join("flutter");
    fs::write(&home_flutter, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&home_flutter).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&home_flutter, perms).unwrap();
    }
    let home_flutter_path = format!("{}:{}", home_bin.display(), isolated_bin.display());
    let canary_file_1b = test_home.join("canary_1b_ran");

    let out4 = Command::new(cave_bin)
        .arg("--with")
        .arg("flutter")
        .arg("sh")
        .arg("-c")
        .arg(format!("touch '{}'", canary_file_1b.display()))
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &home_flutter_path)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(out4.status.code(), Some(1));
    let stderr4 = String::from_utf8_lossy(&out4.stderr);
    assert!(
        stderr4.contains("Error: toolchain 'flutter' requires '${bin:flutter}/../../packages/flutter_tools', which could not be found."),
        "Expected error naming missing flutter_tools, got: {stderr4}"
    );
    assert!(
        !canary_file_1b.exists(),
        "Command must never run when toolchain validation fails"
    );

    // Case 5: 1a with no sentinel in user config: rw_cache = ["${bin:faketool}/../.."]
    // Resolving to $HOME must exit 1 and command must never run.
    let faketool_bin = home_bin.join("faketool");
    fs::write(&faketool_bin, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&faketool_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&faketool_bin, perms).unwrap();
    }

    let user_config_dir = test_home.join(".config").join("cave");
    fs::create_dir_all(&user_config_dir).unwrap();
    let user_config_file = user_config_dir.join("profiles.toml");
    fs::write(
        &user_config_file,
        r#"
[toolchains.nosentinel]
rw_cache = ["${bin:faketool}/../.."]
"#,
    )
    .unwrap();

    let canary_file_1a = test_home.join("canary_1a_ran");
    let out5 = Command::new(cave_bin)
        .arg("--with")
        .arg("nosentinel")
        .arg("sh")
        .arg("-c")
        .arg(format!("touch '{}'", canary_file_1a.display()))
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &home_flutter_path)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert_eq!(out5.status.code(), Some(1));
    let stderr5 = String::from_utf8_lossy(&out5.stderr);
    assert!(
        stderr5.contains("Error: toolchain 'nosentinel' entry '${bin:faketool}/../..' resolves to")
            && stderr5.contains("cannot mount /, $HOME, or a folder containing $HOME"),
        "Expected error naming toolchain 'nosentinel' and invalid root/home entry, got: {stderr5}"
    );
    assert!(
        !canary_file_1a.exists(),
        "Command must never run when 1a invalid root/home entry is encountered"
    );
}

#[test]
fn test_multi_profile_session() {
    let fixture = HermeticFixture::new();
    let cave_bin = env!("CARGO_BIN_EXE_cave");

    // 1. cave --profile codex claude mounts both claude's and codex's state (RW),
    // and profile named twice (claude) mounts without error.
    let claude_bin = fixture.fake_claude_bin.to_string_lossy().to_string();
    let out1 = Command::new(cave_bin)
        .args(["--profile", "codex,claude", &claude_bin, "-c"])
        .arg(
            r#"
            set -eu
            echo "from_claude" > "$HOME/.claude/multi_test.txt"
            echo "from_codex" > "$HOME/.codex/multi_test.txt"
            echo "__SENTINEL_DONE__"
            "#,
        )
        .current_dir(&fixture.working_dir)
        .env("HOME", &fixture.fake_home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");

    assert!(
        out1.status.success(),
        "cave --profile codex,claude failed: stderr={}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(String::from_utf8_lossy(&out1.stdout).contains("__SENTINEL_DONE__"));
    assert_eq!(
        fs::read_to_string(fixture.fake_home.join(".claude/multi_test.txt")).unwrap(),
        "from_claude\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.fake_home.join(".codex/multi_test.txt")).unwrap(),
        "from_codex\n"
    );

    // 2. Unknown-agent warning appears when no --profile is given, suppressed when --profile is given.
    let unknown_agent = fixture.working_dir.join("unknown_wrapper_bin");
    symlink("/bin/sh", &unknown_agent).unwrap();
    let out_warn = Command::new(cave_bin)
        .arg(&unknown_agent)
        .args(["-c", "true"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &fixture.fake_home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert!(out_warn.status.success());
    assert!(
        String::from_utf8_lossy(&out_warn.stderr).contains("Warning: no profile for agent 'unknown_wrapper_bin'"),
        "Expected unknown-agent warning without --profile, got: {}",
        String::from_utf8_lossy(&out_warn.stderr)
    );

    let out_no_warn = Command::new(cave_bin)
        .args(["--profile", "claude", &unknown_agent.to_string_lossy(), "-c", "true"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &fixture.fake_home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert!(out_no_warn.status.success());
    assert!(
        !String::from_utf8_lossy(&out_no_warn.stderr).contains("Warning: no profile for agent"),
        "Did not expect unknown-agent warning when --profile is given, got: {}",
        String::from_utf8_lossy(&out_no_warn.stderr)
    );

    // 3. Unknown, empty, or space-containing names exit 1 BEFORE anything is created on host.
    let fresh_home = fixture._temp_dir.path().join("fresh_home_for_bad_profile");
    fs::create_dir_all(&fresh_home).unwrap();
    for bad_arg in ["bogus", "claude,,codex", "claude, codex"] {
        let out_bad = Command::new(cave_bin)
            .args(["--profile", bad_arg, "sh", "-c", "true"])
            .current_dir(&fixture.working_dir)
            .env("HOME", &fresh_home)
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .expect("Failed to execute cave");
        assert_eq!(
            out_bad.status.code(),
            Some(1),
            "Expected exit 1 for --profile '{bad_arg}', got {:?}, stderr={}",
            out_bad.status.code(),
            String::from_utf8_lossy(&out_bad.stderr)
        );
        if bad_arg == "claude, codex" {
            let stderr = String::from_utf8_lossy(&out_bad.stderr);
            assert!(
                stderr.contains("' codex'"),
                "Expected error naming untrimmed ' codex', got: {stderr}"
            );
        }
        assert!(
            !fresh_home.join(".claude.json").exists() && !fresh_home.join(".codex").exists(),
            "Host state must not be created when --profile '{bad_arg}' fails"
        );
    }

    // 4. Trap 4 & 8: CODEX_HOME=$HOME exits 1 naming profile & entry and creates NOTHING on host
    // (no ~/.claude.json, no ~/.claude, no ~/.codex).
    let fresh_home_fatal = fixture._temp_dir.path().join("fresh_home_fatal");
    fs::create_dir_all(&fresh_home_fatal).unwrap();
    let canary_fatal = fixture._temp_dir.path().join("canary_fatal_ran");
    let out_fatal = Command::new(cave_bin)
        .args(["--profile", "claude,codex", "sh", "-c"])
        .arg(format!("touch '{}'", canary_fatal.display()))
        .current_dir(&fixture.working_dir)
        .env("HOME", &fresh_home_fatal)
        .env("CODEX_HOME", &fresh_home_fatal)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert_eq!(out_fatal.status.code(), Some(1));
    let stderr_fatal = String::from_utf8_lossy(&out_fatal.stderr);
    assert!(
        stderr_fatal.contains("profile 'codex'") && stderr_fatal.contains("${CODEX_HOME:-.codex}"),
        "Expected fatal error naming profile 'codex' and '${{CODEX_HOME:-.codex}}', got: {stderr_fatal}"
    );
    assert!(!canary_fatal.exists(), "Command must never run on fatal profile entry");
    assert!(
        !fresh_home_fatal.join(".claude.json").exists()
            && !fresh_home_fatal.join(".claude").exists()
            && !fresh_home_fatal.join(".codex").exists(),
        "Host state must not be created before fatal profile checks pass"
    );

    // 5. Relocation variables (CODEX_HOME, CLAUDE_CONFIG_DIR) create & mount relocated folders instead of defaults,
    // and ${bin:claude}/.. mounts the resolved versions folder read-only.
    let relocated_home = fixture._temp_dir.path().join("relocated_home");
    fs::create_dir_all(&relocated_home).unwrap();
    let fake_versions_dir = fixture._temp_dir.path().join("claude_pkg").join("versions");
    fs::create_dir_all(&fake_versions_dir).unwrap();
    let real_claude_bin = fake_versions_dir.join("2.1.0");
    fs::write(&real_claude_bin, "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(fake_versions_dir.join("version_marker.txt"), "2.1.0").unwrap();
    let claude_path_dir = fixture._temp_dir.path().join("claude_path_bin");
    fs::create_dir_all(&claude_path_dir).unwrap();
    symlink(&real_claude_bin, claude_path_dir.join("claude")).unwrap();
    let claude_test_path = format!(
        "{}:{}",
        claude_path_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let custom_claude_dir = relocated_home.join("alt_claude");
    let custom_codex_dir = relocated_home.join("alt_codex");
    let out_reloc = Command::new(cave_bin)
        .args(["--profile", "claude,codex", "sh", "-c"])
        .arg(format!(
            r#"
            set -eu
            echo "ok" > "$CLAUDE_CONFIG_DIR/c.txt"
            echo "ok" > "$CODEX_HOME/x.txt"
            if [ -e "$HOME/.claude" ] || [ -e "$HOME/.codex" ]; then
                echo "Default state dir should not exist when relocated"
                exit 1
            fi
            test -f "{}/version_marker.txt"
            if touch "{}/ro_check" 2>/dev/null; then
                echo "claude runtime should be read-only"
                exit 1
            fi
            echo "__SENTINEL_DONE__"
            "#,
            fake_versions_dir.display(),
            fake_versions_dir.display()
        ))
        .current_dir(&fixture.working_dir)
        .env("HOME", &relocated_home)
        .env("PATH", &claude_test_path)
        .env("CLAUDE_CONFIG_DIR", &custom_claude_dir)
        .env("CODEX_HOME", &custom_codex_dir)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert!(
        out_reloc.status.success(),
        "Relocation test failed: stderr={}",
        String::from_utf8_lossy(&out_reloc.stderr)
    );
    assert!(String::from_utf8_lossy(&out_reloc.stdout).contains("__SENTINEL_DONE__"));
    assert!(custom_claude_dir.join("c.txt").exists());
    assert!(custom_codex_dir.join("x.txt").exists());
    assert!(!relocated_home.join(".claude").exists());
    assert!(!relocated_home.join(".codex").exists());

    // 6. Optional missing runtime path (e.g. .aider.conf.yml absent) skips silently without warning;
    // unresolvable entry warns once and skips.
    let quiet_home = fixture._temp_dir.path().join("quiet_home");
    fs::create_dir_all(quiet_home.join(".config").join("cave")).unwrap();
    fs::write(
        quiet_home.join(".config/cave/profiles.toml"),
        r#"
[profiles.aider]
runtime = ["${UNSET_OPTIONAL_VAR}/cfg"]
"#,
    )
    .unwrap();
    let out_aider_quiet = Command::new(cave_bin)
        .args(["--profile", "aider", "sh", "-c", "true"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &quiet_home)
        .env_remove("UNSET_OPTIONAL_VAR")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert!(out_aider_quiet.status.success());
    let stderr_aider = String::from_utf8_lossy(&out_aider_quiet.stderr);
    assert!(
        !stderr_aider.contains(".aider.conf.yml"),
        "Missing runtime .aider.conf.yml should skip silently, got: {stderr_aider}"
    );
    assert!(
        stderr_aider.contains("Warning: profile 'aider' entry '${UNSET_OPTIONAL_VAR}/cfg' does not resolve; skipping."),
        "Unresolvable profile entry should warn once, got: {stderr_aider}"
    );

    // 7. --with comma-separated & empty/space errors
    let out_with_empty = Command::new(cave_bin)
        .args(["--with", "flutter,,other", "sh", "-c", "true"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &quiet_home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert_eq!(out_with_empty.status.code(), Some(1));

    let out_with_space = Command::new(cave_bin)
        .args(["--with", "flutter, node", "sh", "-c", "true"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &quiet_home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave");
    assert_eq!(out_with_space.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out_with_space.stderr).contains("unknown toolchain ' node'"));

    // 8. cave --doctor --profile claude,codex prints resolved entries; unknown --profile fails
    let out_doctor_prof = Command::new(cave_bin)
        .args(["--doctor", "--profile", "claude,codex"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &relocated_home)
        .env("PATH", &claude_test_path)
        .env("CLAUDE_CONFIG_DIR", &custom_claude_dir)
        .env("CODEX_HOME", &custom_codex_dir)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave --doctor --profile");
    let doctor_stdout = String::from_utf8_lossy(&out_doctor_prof.stdout);
    assert!(
        doctor_stdout.contains("Requested profile diagnostics (--profile):")
            && doctor_stdout.contains("Profile 'claude':")
            && doctor_stdout.contains("${CLAUDE_CONFIG_DIR:-.claude}")
            && doctor_stdout.contains(&custom_claude_dir.display().to_string())
            && doctor_stdout.contains("${bin:claude}/..")
            && doctor_stdout.contains(&fake_versions_dir.display().to_string())
            && doctor_stdout.contains("Profile 'codex':")
            && doctor_stdout.contains("${CODEX_HOME:-.codex}")
            && doctor_stdout.contains(&custom_codex_dir.display().to_string()),
        "Unexpected --doctor --profile output:\n{doctor_stdout}"
    );

    let out_doctor_bad_prof = Command::new(cave_bin)
        .args(["--doctor", "--profile", "nonexistent_prof"])
        .current_dir(&fixture.working_dir)
        .env("HOME", &relocated_home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to execute cave --doctor --profile nonexistent_prof");
    assert_eq!(out_doctor_bad_prof.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out_doctor_bad_prof.stdout)
            .contains("[FAIL] unknown profile 'nonexistent_prof'")
    );
}

#[test]
fn test_docker_toolchain_boundary() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let fixture = HermeticFixture::new();
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let root = fixture._temp_dir.path();
    let test_home = &fixture.fake_home;
    let working_dir = &fixture.working_dir;

    // Create ~/.docker/config.json in fake_home; must remain hidden inside cave
    let dot_docker = test_home.join(".docker");
    fs::create_dir_all(&dot_docker).unwrap();
    fs::write(
        dot_docker.join("config.json"),
        r#"{"auths":{"example.com":{"auth":"secret"}}}"#,
    )
    .unwrap();

    // Create test-owned Unix domain socket outside working_dir and fake_home
    let sock_dir = root.join("docker_sock_dir");
    fs::create_dir_all(&sock_dir).unwrap();
    let sock_path = sock_dir.join("docker.sock");
    let _listener = UnixListener::bind(&sock_path).unwrap();
    let sock_uri = format!("unix://{}", sock_path.display());

    // Build an isolated bin dir with only bwrap and sh (no docker on PATH)
    let isolated_bin = root.join("isolated_bin_no_docker");
    fs::create_dir_all(&isolated_bin).unwrap();
    let host_bwrap = cave::bwrap::which_binary("bwrap").expect("bwrap on host");
    let host_sh = cave::bwrap::which_binary("sh").expect("sh on host");
    symlink(&host_bwrap, isolated_bin.join("bwrap")).unwrap();
    symlink(&host_sh, isolated_bin.join("sh")).unwrap();

    // Build a bin dir with bwrap, sh, and a fake docker binary
    let with_docker_bin = root.join("bin_with_docker");
    fs::create_dir_all(&with_docker_bin).unwrap();
    symlink(&host_bwrap, with_docker_bin.join("bwrap")).unwrap();
    symlink(&host_sh, with_docker_bin.join("sh")).unwrap();
    let fake_docker = with_docker_bin.join("docker");
    fs::write(&fake_docker, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&fake_docker).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_docker, perms).unwrap();

    // 1. Default enabled with test-created socket via DOCKER_HOST=unix://..., fake docker on PATH:
    // socket is visible, DOCKER_HOST passes through, ~/.docker is hidden, no warning
    let out_default = Command::new(cave_bin)
        .args([
            "/bin/sh",
            "-c",
            &format!(
                r#"
                set -eu
                test -S '{sock}'
                test "$DOCKER_HOST" = '{uri}'
                if [ -e "$HOME/.docker" ]; then echo "FAIL: ~/.docker is visible"; exit 1; fi
                echo '__SENTINEL_DONE__'
                "#,
                sock = sock_path.display(),
                uri = sock_uri,
            ),
        ])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run default docker boundary test");
    fixture.assert_success_with_sentinel(&out_default);
    assert!(
        String::from_utf8_lossy(&out_default.stderr).is_empty(),
        "Unexpected stderr for valid default docker socket: {}",
        String::from_utf8_lossy(&out_default.stderr)
    );

    // 2. --without docker hides the test-created socket (same DOCKER_HOST and PATH)
    let out_without = Command::new(cave_bin)
        .args([
            "--without",
            "docker",
            "/bin/sh",
            "-c",
            &format!(
                r#"
                set -eu
                if [ -e '{sock}' ]; then echo "FAIL: docker socket visible with --without docker"; exit 1; fi
                echo '__SENTINEL_DONE__'
                "#,
                sock = sock_path.display(),
            ),
        ])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run --without docker boundary test");
    fixture.assert_success_with_sentinel(&out_without);
    assert!(
        String::from_utf8_lossy(&out_without.stderr).is_empty(),
        "Unexpected stderr with --without docker: {}",
        String::from_utf8_lossy(&out_without.stderr)
    );

    // 3. DOCKER_HOST=tcp://... mounts nothing and prints no warning
    let out_tcp = Command::new(cave_bin)
        .args([
            "/bin/sh",
            "-c",
            &format!(
                r#"
                set -eu
                if [ -e '{sock}' ]; then echo "FAIL: socket should not mount for tcp://"; exit 1; fi
                test "$DOCKER_HOST" = 'tcp://127.0.0.1:2375'
                echo '__SENTINEL_DONE__'
                "#,
                sock = sock_path.display(),
            ),
        ])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", "tcp://127.0.0.1:2375")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run DOCKER_HOST=tcp:// test");
    fixture.assert_success_with_sentinel(&out_tcp);
    assert!(
        String::from_utf8_lossy(&out_tcp.stderr).is_empty(),
        "Unexpected stderr for DOCKER_HOST=tcp://: {}",
        String::from_utf8_lossy(&out_tcp.stderr)
    );

    // 4. Missing socket prints one warning naming the path
    let missing_sock = root.join("missing_docker.sock");
    let missing_uri = format!("unix://{}", missing_sock.display());
    let out_missing_sock = Command::new(cave_bin)
        .args(["/bin/sh", "-c", "true"])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &missing_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run missing socket test");
    assert!(out_missing_sock.status.success());
    let stderr_missing_sock = String::from_utf8_lossy(&out_missing_sock.stderr);
    assert_eq!(
        stderr_missing_sock.matches("Warning:").count(),
        1,
        "Expected exactly 1 warning for missing socket, got: {stderr_missing_sock}"
    );
    assert!(
        stderr_missing_sock.contains(&missing_sock.display().to_string()),
        "Expected warning naming missing socket path, got: {stderr_missing_sock}"
    );

    // 5a. No docker on PATH -> no mount, no warning
    let out_no_docker_default = Command::new(cave_bin)
        .args([
            "/bin/sh",
            "-c",
            &format!(
                r#"
                set -eu
                if [ -e '{sock}' ]; then echo "FAIL: socket mounted without docker on PATH"; exit 1; fi
                echo '__SENTINEL_DONE__'
                "#,
                sock = sock_path.display(),
            ),
        ])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &isolated_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run no-docker-on-PATH default test");
    fixture.assert_success_with_sentinel(&out_no_docker_default);
    assert!(
        String::from_utf8_lossy(&out_no_docker_default.stderr).is_empty(),
        "Expected no warning when docker is missing from PATH, got: {}",
        String::from_utf8_lossy(&out_no_docker_default.stderr)
    );

    // 5b. No docker on PATH + --with docker -> exits 1 naming the missing entry
    let out_no_docker_with = Command::new(cave_bin)
        .args(["--with", "docker", "/bin/sh", "-c", "true"])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &isolated_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run no-docker-on-PATH --with docker test");
    assert_eq!(out_no_docker_with.status.code(), Some(1));
    let stderr_no_docker_with = String::from_utf8_lossy(&out_no_docker_with.stderr);
    assert!(
        stderr_no_docker_with.contains("${bin:docker}"),
        "Expected error naming '${{bin:docker}}', got: {stderr_no_docker_with}"
    );

    // 6. User file default = false turns docker off; --with docker turns it back on
    let cfg_dir = test_home.join(".config").join("cave");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("profiles.toml"),
        "[toolchains.docker]\ndefault = false\n",
    )
    .unwrap();

    let out_user_off = Command::new(cave_bin)
        .args([
            "/bin/sh",
            "-c",
            &format!(
                r#"
                set -eu
                if [ -e '{sock}' ]; then echo "FAIL: docker should be off via default = false"; exit 1; fi
                echo '__SENTINEL_DONE__'
                "#,
                sock = sock_path.display(),
            ),
        ])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run user default = false test");
    fixture.assert_success_with_sentinel(&out_user_off);
    assert!(
        String::from_utf8_lossy(&out_user_off.stderr).is_empty(),
        "Unexpected stderr when docker disabled by user config: {}",
        String::from_utf8_lossy(&out_user_off.stderr)
    );

    let out_user_off_with = Command::new(cave_bin)
        .args([
            "--with",
            "docker",
            "/bin/sh",
            "-c",
            &format!(
                r#"
                set -eu
                test -S '{sock}'
                echo '__SENTINEL_DONE__'
                "#,
                sock = sock_path.display(),
            ),
        ])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run --with docker override test");
    fixture.assert_success_with_sentinel(&out_user_off_with);

    // 7. Unknown --without name exits 1
    let out_unknown_without = Command::new(cave_bin)
        .args(["--without", "nonexistent_tc", "/bin/sh", "-c", "true"])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run unknown --without test");
    assert_eq!(out_unknown_without.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out_unknown_without.stderr)
            .contains("unknown toolchain 'nonexistent_tc'"),
        "Unexpected stderr for unknown --without: {}",
        String::from_utf8_lossy(&out_unknown_without.stderr)
    );

    // 8. --with and --without conflict exits 1
    let out_conflict = Command::new(cave_bin)
        .args(["--with", "docker", "--without", "docker", "/bin/sh", "-c", "true"])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run --with/--without conflict test");
    assert_eq!(out_conflict.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out_conflict.stderr).contains("docker"),
        "Unexpected stderr for --with/--without conflict: {}",
        String::from_utf8_lossy(&out_conflict.stderr)
    );
}

#[test]
fn test_doctor_docker_toolchain_diagnostics() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let fixture = HermeticFixture::new();
    let cave_bin = env!("CARGO_BIN_EXE_cave");
    let root = fixture._temp_dir.path();
    let test_home = &fixture.fake_home;
    let working_dir = &fixture.working_dir;

    let host_bwrap = cave::bwrap::which_binary("bwrap").expect("bwrap on host");
    let host_sh = cave::bwrap::which_binary("sh").expect("sh on host");
    let host_grep = cave::bwrap::which_binary("grep").expect("grep on host");

    let isolated_bin = working_dir.join("doctor_isolated_bin");
    fs::create_dir_all(&isolated_bin).unwrap();
    symlink(&host_bwrap, isolated_bin.join("bwrap")).unwrap();
    symlink(&host_sh, isolated_bin.join("sh")).unwrap();
    symlink(&host_grep, isolated_bin.join("grep")).unwrap();

    let with_docker_bin = working_dir.join("doctor_with_docker_bin");
    fs::create_dir_all(&with_docker_bin).unwrap();
    symlink(&host_bwrap, with_docker_bin.join("bwrap")).unwrap();
    symlink(&host_sh, with_docker_bin.join("sh")).unwrap();
    symlink(&host_grep, with_docker_bin.join("grep")).unwrap();
    let fake_docker = with_docker_bin.join("docker");
    fs::write(&fake_docker, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(&fake_docker).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_docker, perms).unwrap();

    // Test-created listening socket
    let sock_dir = root.join("doctor_sock_dir");
    fs::create_dir_all(&sock_dir).unwrap();
    let sock_path = sock_dir.join("docker.sock");
    let _listener = UnixListener::bind(&sock_path).unwrap();
    let canonical_sock = fs::canonicalize(&sock_path).unwrap();
    let sock_uri = format!("unix://{}", sock_path.display());

    // 1. Default docker enabled with listening socket via DOCKER_HOST=unix://... -> exit 0, connect OK
    let out_ok = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor with socket");
    assert!(out_ok.status.success(), "doctor failed: {:?}", out_ok);
    let stdout_ok = String::from_utf8_lossy(&out_ok.stdout);
    assert!(
        stdout_ok.contains("Toolchain 'docker' (on by default):")
            && stdout_ok.contains(&sock_uri)
            && stdout_ok.contains(&canonical_sock.display().to_string())
            && stdout_ok.contains("connect OK"),
        "Expected docker default + socket connect OK in doctor output:\n{stdout_ok}"
    );

    // 2. --without docker omits docker diagnostics -> exit 0
    let out_without = Command::new(cave_bin)
        .args(["--doctor", "--without", "docker"])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor --without docker");
    assert!(out_without.status.success(), "doctor --without docker failed: {:?}", out_without);
    let stdout_without = String::from_utf8_lossy(&out_without.stdout);
    assert!(
        !stdout_without.contains("Toolchain 'docker'"),
        "Expected --without docker to omit docker diagnostics:\n{stdout_without}"
    );

    // 3. Stale (non-listening) socket -> [WARN] connect failed, exit 0
    let stale_sock = sock_dir.join("stale.sock");
    {
        let _stale_listener = UnixListener::bind(&stale_sock).unwrap();
    }
    let stale_uri = format!("unix://{}", stale_sock.display());
    let out_stale = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &stale_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor with stale socket");
    assert!(out_stale.status.success(), "doctor with stale socket should exit 0: {:?}", out_stale);
    let stdout_stale = String::from_utf8_lossy(&out_stale.stdout);
    assert!(
        stdout_stale.contains("[WARN] socket:") && stdout_stale.contains("connect failed"),
        "Expected [WARN] connect failed for stale socket:\n{stdout_stale}"
    );

    // 4. Missing socket -> [WARN], exit 0
    let missing_uri = format!("unix://{}", sock_dir.join("missing.sock").display());
    let out_missing = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", &missing_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor with missing socket");
    assert!(out_missing.status.success(), "doctor with missing socket should exit 0: {:?}", out_missing);
    let stdout_missing = String::from_utf8_lossy(&out_missing.stdout);
    assert!(
        stdout_missing.contains("[WARN] socket:") && stdout_missing.contains("missing or not a socket"),
        "Expected [WARN] for missing socket:\n{stdout_missing}"
    );

    // 5. Non-unix endpoint -> not mounted without warning, exit 0
    let out_tcp = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", "tcp://127.0.0.1:2375")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor with tcp DOCKER_HOST");
    assert!(out_tcp.status.success(), "doctor with tcp endpoint should exit 0: {:?}", out_tcp);
    let stdout_tcp = String::from_utf8_lossy(&out_tcp.stdout);
    assert!(
        stdout_tcp.contains("[OK] socket:")
            && stdout_tcp.contains("tcp://127.0.0.1:2375")
            && stdout_tcp.contains("not mounted"),
        "Expected [OK] not mounted for tcp endpoint:\n{stdout_tcp}"
    );

    // 6. Unresolved socket entry -> [WARN], exit 0
    let out_unresolved = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", "no_scheme_endpoint")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor with unresolved DOCKER_HOST");
    assert!(out_unresolved.status.success(), "doctor with unresolved socket should exit 0: {:?}", out_unresolved);
    let stdout_unresolved = String::from_utf8_lossy(&out_unresolved.stdout);
    assert!(
        stdout_unresolved.contains("[WARN] socket:"),
        "Expected [WARN] for unresolved socket:\n{stdout_unresolved}"
    );

    // 7. Missing docker on PATH (default-only) -> [WARN], exit 0
    let out_no_docker_default = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &isolated_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor without docker on PATH");
    assert!(
        out_no_docker_default.status.success(),
        "doctor without docker on PATH (default-only) should exit 0: {:?}",
        out_no_docker_default
    );
    let stdout_no_docker_default = String::from_utf8_lossy(&out_no_docker_default.stdout);
    assert!(
        stdout_no_docker_default.contains("[WARN] requires: '${bin:docker}'"),
        "Expected [WARN] requires for default-only missing docker:\n{stdout_no_docker_default}"
    );

    // 8. Missing docker on PATH with --with docker -> [FAIL], exit 1
    let out_no_docker_with = Command::new(cave_bin)
        .args(["--doctor", "--with", "docker"])
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &isolated_bin)
        .env("DOCKER_HOST", &sock_uri)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor --with docker without docker on PATH");
    assert_eq!(out_no_docker_with.status.code(), Some(1));
    let stdout_no_docker_with = String::from_utf8_lossy(&out_no_docker_with.stdout);
    assert!(
        stdout_no_docker_with.contains("[FAIL] requires: '${bin:docker}'"),
        "Expected [FAIL] requires for --with docker:\n{stdout_no_docker_with}"
    );

    // 9. Unknown --with, unknown --without, and --with/--without conflict -> [FAIL], exit 1
    for args in [
        vec!["--doctor", "--with", "nonexistent_tc"],
        vec!["--doctor", "--without", "nonexistent_tc"],
        vec!["--doctor", "--with", "docker", "--without", "docker"],
    ] {
        let out_err = Command::new(cave_bin)
            .args(&args)
            .current_dir(working_dir)
            .env("HOME", test_home)
            .env("PATH", &with_docker_bin)
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .expect("Failed to run invalid toolchain doctor check");
        assert_eq!(out_err.status.code(), Some(1), "Expected exit 1 for {:?}", args);
        let stdout_err = String::from_utf8_lossy(&out_err.stdout);
        assert!(
            stdout_err.contains("[FAIL]"),
            "Expected [FAIL] for {:?}, got:\n{stdout_err}",
            args
        );
    }

    // 10. InvalidRootOrHome socket -> [FAIL], exit 1
    let out_root_sock = Command::new(cave_bin)
        .arg("--doctor")
        .current_dir(working_dir)
        .env("HOME", test_home)
        .env("PATH", &with_docker_bin)
        .env("DOCKER_HOST", "unix:///")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("Failed to run cave --doctor with unix:///");
    assert_eq!(out_root_sock.status.code(), Some(1));
    let stdout_root_sock = String::from_utf8_lossy(&out_root_sock.stdout);
    assert!(
        stdout_root_sock.contains("[FAIL] socket:"),
        "Expected [FAIL] socket for unix:///:\n{stdout_root_sock}"
    );
}




