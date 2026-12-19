/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::fmt;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use service_manager::*;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::ffi::OsString;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;

/// Service label used for systemd and launchd
pub const SERVICE_LABEL: &str = "bunnylol";

/// Service name used in systemctl/journalctl/launchctl commands
pub const SERVICE_NAME: &str = "bunnylol";

/// Log file written by the launchd service (launchd has no journal)
pub const LAUNCHD_LOG_PATH: &str = "/var/log/bunnylol.log";

/// PID file written by the launchd service so newsyslog can signal it on rotation
pub const LAUNCHD_PID_PATH: &str = "/var/run/bunnylol.pid";

/// newsyslog rule that rotates the launchd service log
pub const NEWSYSLOG_CONF_PATH: &str = "/etc/newsyslog.d/bunnylol.conf";

/// Minimum seconds between launchd restarts (launchd's equivalent of a restart delay)
#[cfg(any(target_os = "macos", test))]
const LAUNCHD_THROTTLE_SECS: u32 = 5;

// ============================================================================
// Error Types
// ============================================================================

#[derive(Debug)]
pub enum ServiceError {
    ServiceManagerError(String),
    BinaryNotFound,
    ServiceStartFailed(String),
    ConfigError(String),
    IoError(std::io::Error),
    UnsupportedPlatform,
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServiceError::ServiceManagerError(msg) => {
                write!(f, "service manager error: {}", msg)
            }
            ServiceError::BinaryNotFound => {
                write!(
                    f,
                    "bunnylol binary not found in PATH\n\n\
                    Please install bunnylol first:\n  \
                    cargo install bunnylol\n\n\
                    Or install from the current directory:\n  \
                    cargo install --path ."
                )
            }
            ServiceError::ServiceStartFailed(msg) => {
                write!(f, "service installed but failed to start: {}", msg)
            }
            ServiceError::ConfigError(msg) => {
                write!(f, "config error: {}", msg)
            }
            ServiceError::IoError(e) => {
                write!(f, "I/O error: {}", e)
            }
            ServiceError::UnsupportedPlatform => {
                write!(
                    f,
                    "Native service installation is only supported on Linux (systemd) and macOS (launchd).\n\n\
                    For Windows, please use Docker instead:\n  \
                    docker compose up -d\n\n\
                    Or run the server directly:\n  \
                    bunnylol serve"
                )
            }
        }
    }
}

impl std::error::Error for ServiceError {}

impl From<std::io::Error> for ServiceError {
    fn from(err: std::io::Error) -> Self {
        ServiceError::IoError(err)
    }
}

// ============================================================================
// Service Configuration
// ============================================================================

/// Configuration for service installation
pub struct ServiceConfig {
    pub port: u16,
    pub address: String,
    pub log_level: String,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            port: 8000,
            address: "127.0.0.1".to_string(), // Localhost only by default (secure)
            log_level: "normal".to_string(),
        }
    }
}

// ============================================================================
// Platform Details
// ============================================================================

#[cfg(target_os = "linux")]
const PLATFORM_DESCRIPTION: &str = "Linux (systemd)";
#[cfg(target_os = "macos")]
const PLATFORM_DESCRIPTION: &str = "macOS (launchd)";

/// Path of the service definition file created by the service manager
#[cfg(target_os = "linux")]
fn service_file_path() -> String {
    format!("/etc/systemd/system/{}.service", SERVICE_NAME)
}

#[cfg(target_os = "macos")]
fn service_file_path() -> String {
    format!("/Library/LaunchDaemons/{}.plist", SERVICE_LABEL)
}

/// Custom service definition contents, or `None` to use the service manager's default
#[cfg(target_os = "linux")]
fn service_file_contents(_binary_path: &std::path::Path) -> Option<String> {
    None
}

/// launchd needs a custom plist: the service-manager default has no log file
/// and marks KeepAlive services as disabled.
#[cfg(target_os = "macos")]
fn service_file_contents(binary_path: &std::path::Path) -> Option<String> {
    Some(launchd_plist(&binary_path.to_string_lossy()))
}

#[cfg(any(target_os = "macos", test))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Build the launchd plist for the bunnylol daemon.
///
/// Mirrors the systemd unit: starts at boot, runs `bunnylol serve` as root,
/// restarts only on non-zero exit, and throttles restarts to every 5 seconds.
#[cfg(any(target_os = "macos", test))]
fn launchd_plist(binary_path: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{binary}</string>
		<string>serve</string>
		<string>--pid-file</string>
		<string>{pid}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>{throttle}</integer>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#,
        label = xml_escape(SERVICE_LABEL),
        binary = xml_escape(binary_path),
        throttle = LAUNCHD_THROTTLE_SECS,
        log = xml_escape(LAUNCHD_LOG_PATH),
        pid = xml_escape(LAUNCHD_PID_PATH),
    )
}

/// Build the newsyslog rule for the launchd service log.
///
/// newsyslog only rotates by renaming, and the daemon's stdout/stderr stay
/// open on the old file. So after rotating it sends SIGHUP (signal 1), which
/// Rocket does not handle: the daemon dies, launchd sees a failed exit and
/// restarts it, and launchd reopens the fresh log file.
#[cfg(any(target_os = "macos", test))]
fn newsyslog_conf() -> String {
    format!(
        "# Rotates the bunnylol launchd service log. Managed by `bunnylol service install`.\n\
         # logfilename          [owner:group]  mode count size(KB) when flags [/pid_file] [sig_num]\n\
         {log}  root:wheel     600  5     1024     *    Z     {pid}  1\n",
        log = LAUNCHD_LOG_PATH,
        pid = LAUNCHD_PID_PATH,
    )
}

/// Create launchd-specific files: an owner-only log file (it contains search
/// queries) and the newsyslog rotation rule.
#[cfg(target_os = "macos")]
fn install_platform_files() -> Result<(), ServiceError> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(LAUNCHD_LOG_PATH)?;
    // Tighten permissions on a log file left by an earlier install
    std::fs::set_permissions(LAUNCHD_LOG_PATH, std::fs::Permissions::from_mode(0o600))?;
    println!("✓ Log file (owner-only): {}", LAUNCHD_LOG_PATH);

    std::fs::write(NEWSYSLOG_CONF_PATH, newsyslog_conf())?;
    println!("✓ Log rotation rule: {}", NEWSYSLOG_CONF_PATH);

    Ok(())
}

#[cfg(target_os = "linux")]
fn install_platform_files() -> Result<(), ServiceError> {
    Ok(())
}

/// Remove launchd-specific files. The log file is kept, like journald logs.
#[cfg(target_os = "macos")]
fn uninstall_platform_files() {
    for path in [NEWSYSLOG_CONF_PATH, LAUNCHD_PID_PATH] {
        match std::fs::remove_file(path) {
            Ok(()) => println!("✓ Removed {}", path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => println!("⚠ Warning: Could not remove {}: {}", path, e),
        }
    }
}

#[cfg(target_os = "linux")]
fn uninstall_platform_files() {}

/// launchd domain target for the system daemon, e.g. `system/bunnylol`
#[cfg(target_os = "macos")]
fn launchd_service_target() -> String {
    format!("system/{}", SERVICE_LABEL)
}

/// Whether the daemon's job is loaded into launchd (running or not)
#[cfg(target_os = "macos")]
fn launchd_job_loaded() -> bool {
    Command::new("launchctl")
        .args(["print", &launchd_service_target()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Load the installed plist into launchd's system domain
#[cfg(target_os = "macos")]
fn launchd_load_job() -> Result<(), ServiceError> {
    let plist = service_file_path();
    if !std::path::Path::new(&plist).exists() {
        return Err(ServiceError::ServiceManagerError(format!(
            "service is not installed ({} not found)",
            plist
        )));
    }

    run_command(Command::new("launchctl").args(["bootstrap", "system", &plist]))
}

/// Run a command inheriting stdio, failing if it exits non-zero
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_command(cmd: &mut Command) -> Result<(), ServiceError> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let status = cmd
        .status()
        .map_err(|e| ServiceError::ServiceManagerError(format!("{}: {}", program, e)))?;

    if !status.success() {
        return Err(ServiceError::ServiceManagerError(format!(
            "{} exited with code {}",
            program,
            status.code().unwrap_or(-1)
        )));
    }

    Ok(())
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Common helper to set up service manager with label (systemd or launchd)
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn setup_manager() -> Result<(Box<dyn ServiceManager>, ServiceLabel), ServiceError> {
    let mut manager = <dyn ServiceManager>::native()
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;

    manager.set_level(ServiceLevel::System).map_err(|e| {
        ServiceError::ServiceManagerError(format!("Failed to set service level: {}", e))
    })?;

    let label: ServiceLabel = SERVICE_LABEL
        .parse()
        .map_err(|e| ServiceError::ServiceManagerError(format!("Invalid label: {}", e)))?;

    Ok((manager, label))
}

// ============================================================================
// Service Lifecycle Functions
// ============================================================================

/// Install bunnylol as a system service (systemd on Linux, launchd on macOS)
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn install_service(config: ServiceConfig) -> Result<(), ServiceError> {
    println!("Installing bunnylol system service...");
    println!("Platform: {}", PLATFORM_DESCRIPTION);
    println!();

    let binary_path = which::which("bunnylol").map_err(|_| ServiceError::BinaryNotFound)?;
    println!("✓ Found bunnylol binary: {}", binary_path.display());
    println!("✓ Service file will be created at: {}", service_file_path());

    // Create or update config file at /etc/bunnylol/config.toml
    let system_config_path = PathBuf::from("/etc/bunnylol/config.toml");

    // Create directory if needed
    std::fs::create_dir_all("/etc/bunnylol")
        .map_err(|e| ServiceError::ConfigError(format!("Failed to create /etc/bunnylol: {}", e)))?;

    use crate::config::BunnylolConfig;

    if system_config_path.exists() {
        println!("✓ Found existing config file: /etc/bunnylol/config.toml");

        // Load existing config
        let mut existing_config = BunnylolConfig::load().map_err(|e| {
            ServiceError::ConfigError(format!("Failed to load existing config: {}", e))
        })?;

        let current_address = existing_config.server.address.clone();
        println!("  Current address: {}", current_address);
        println!("  New address:     {}", config.address);

        if current_address == config.address {
            println!("✓ Config already has correct address, no changes needed");
        } else {
            // Update only the address field, preserve everything else
            existing_config.server.address = config.address.clone();

            println!("✓ Updating address in config file (preserving other settings)...");
            if let Err(e) = existing_config.write_to_file(&system_config_path) {
                return Err(ServiceError::ConfigError(format!(
                    "Failed to write config: {}",
                    e
                )));
            }
        }
    } else {
        println!("✓ Creating system config file: /etc/bunnylol/config.toml");

        // Create new config with provided ServiceConfig settings
        let mut default_config = BunnylolConfig::default();
        default_config.server.port = config.port;
        default_config.server.address = config.address.clone();
        default_config.server.log_level = config.log_level.clone();

        // Write config file
        if let Err(e) = default_config.write_to_file(&system_config_path) {
            return Err(ServiceError::ConfigError(format!(
                "Failed to write config: {}",
                e
            )));
        }
    }

    println!();

    println!("Service configuration:");
    println!("  Label:       {}", SERVICE_LABEL);
    println!("  Binary:      {}", binary_path.display());
    println!("  Command:     bunnylol serve");
    println!("  Config:      /etc/bunnylol/config.toml");
    println!(
        "    Port:      {} (can be changed in config file)",
        config.port
    );
    println!(
        "    Address:   {} (can be changed in config file)",
        config.address
    );
    println!(
        "    Log level: {} (can be changed in config file)",
        config.log_level
    );
    #[cfg(target_os = "macos")]
    println!(
        "  Logs:        {} (rotated at 1 MB, 5 kept)",
        LAUNCHD_LOG_PATH
    );
    println!("  Run as:      root");
    println!("  Autostart:   enabled");
    println!();

    install_platform_files()?;

    let (manager, label) = setup_manager()?;

    let args = vec![OsString::from("serve")];

    let environment = vec![];

    println!("Creating service file...");
    let install_ctx = ServiceInstallCtx {
        label: label.clone(),
        contents: service_file_contents(&binary_path),
        program: binary_path,
        args,
        username: None,
        working_directory: None,
        environment: Some(environment),
        autostart: true,
        restart_policy: RestartPolicy::OnFailure {
            delay_secs: Some(5),
            max_retries: Some(5),
            reset_after_secs: None,
        },
    };

    manager
        .install(install_ctx)
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;

    println!("✓ Service file created and registered");

    println!();
    println!("Starting service...");

    manager
        .start(ServiceStartCtx { label })
        .map_err(|e| ServiceError::ServiceStartFailed(e.to_string()))?;

    println!("✓ Service started");

    println!();
    println!("🎉 Bunnylol server installed successfully!");
    println!();
    println!(
        "Server URL (from config): http://{}:{}",
        config.address, config.port
    );
    println!(
        "Add to browser search: http://{}:{}/?cmd=%s",
        config.address, config.port
    );
    println!();
    println!("To change port/address, edit: /etc/bunnylol/config.toml");
    println!("Then restart the service: sudo bunnylol service restart");

    println!();
    println!("Manage service:");
    println!("  bunnylol service status");
    println!("  bunnylol service logs");
    println!("  bunnylol service restart");
    println!("  bunnylol service uninstall");

    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn install_service(_config: ServiceConfig) -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

/// Uninstall bunnylol service (systemd on Linux, launchd on macOS)
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn uninstall_service() -> Result<(), ServiceError> {
    println!("Uninstalling bunnylol system service...");
    println!("Service file: {}", service_file_path());
    println!();

    let (manager, label) = setup_manager()?;

    println!("Stopping service...");
    let stop_ctx = ServiceStopCtx {
        label: label.clone(),
    };

    match manager.stop(stop_ctx) {
        Ok(_) => println!("✓ Service stopped"),
        Err(e) => {
            let err_msg = e.to_string().to_lowercase();
            if err_msg.contains("not found")
                || err_msg.contains("not loaded")
                || err_msg.contains("could not be found")
                || err_msg.contains("could not find")
            {
                println!("ℹ Service was not running")
            } else {
                println!("⚠ Warning: Could not stop service: {}", e)
            }
        }
    }

    println!("Removing service file...");

    manager
        .uninstall(ServiceUninstallCtx { label })
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;

    println!("✓ Service file removed");
    uninstall_platform_files();
    println!();
    println!("✓ Bunnylol service uninstalled successfully");

    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn uninstall_service() -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

/// Start the bunnylol service (Linux systemd)
#[cfg(target_os = "linux")]
pub fn start_service() -> Result<(), ServiceError> {
    let (manager, label) = setup_manager()?;

    manager
        .start(ServiceStartCtx { label })
        .map_err(|e| ServiceError::ServiceStartFailed(e.to_string()))?;

    println!("✓ Service started");
    Ok(())
}

/// Start the bunnylol service (macOS launchd)
///
/// `stop` unloads the job, so load it again if needed; loading starts it
/// because of RunAtLoad.
#[cfg(target_os = "macos")]
pub fn start_service() -> Result<(), ServiceError> {
    if launchd_job_loaded() {
        run_command(Command::new("launchctl").args(["kickstart", &launchd_service_target()]))
    } else {
        launchd_load_job()
    }
    .map_err(|e| ServiceError::ServiceStartFailed(e.to_string()))?;

    println!("✓ Service started");
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn start_service() -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

/// Stop the bunnylol service (Linux systemd)
#[cfg(target_os = "linux")]
pub fn stop_service() -> Result<(), ServiceError> {
    let (manager, label) = setup_manager()?;

    manager
        .stop(ServiceStopCtx { label })
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;

    println!("✓ Service stopped");
    Ok(())
}

/// Stop the bunnylol service (macOS launchd)
///
/// `launchctl stop` leaves the job loaded, so launchd can restart it if it
/// exits with a failure (e.g. while crash-looping). Unloading with `bootout`
/// keeps it stopped. The plist stays in place, so it still starts at boot,
/// like `systemctl stop`.
#[cfg(target_os = "macos")]
pub fn stop_service() -> Result<(), ServiceError> {
    if !launchd_job_loaded() {
        println!("ℹ Service was not running");
        return Ok(());
    }

    run_command(Command::new("launchctl").args(["bootout", &launchd_service_target()]))?;

    println!("✓ Service stopped");
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn stop_service() -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

/// Restart the bunnylol service (Linux systemd)
#[cfg(target_os = "linux")]
pub fn restart_service() -> Result<(), ServiceError> {
    println!("Restarting bunnylol service...");

    let (manager, label) = setup_manager()?;

    manager
        .stop(ServiceStopCtx {
            label: label.clone(),
        })
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;
    println!("✓ Service stopped");

    manager
        .start(ServiceStartCtx { label })
        .map_err(|e| ServiceError::ServiceStartFailed(e.to_string()))?;
    println!("✓ Service started");

    Ok(())
}

/// Restart the bunnylol service (macOS launchd)
///
/// `kickstart -k` kills and relaunches the job in one step, avoiding a race
/// between `launchctl stop` and `launchctl start`. If `stop` unloaded the
/// job, load it again instead.
#[cfg(target_os = "macos")]
pub fn restart_service() -> Result<(), ServiceError> {
    println!("Restarting bunnylol service...");

    if launchd_job_loaded() {
        run_command(Command::new("launchctl").args(["kickstart", "-k", &launchd_service_target()]))
    } else {
        launchd_load_job()
    }
    .map_err(|e| ServiceError::ServiceStartFailed(e.to_string()))?;
    println!("✓ Service restarted");

    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn restart_service() -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

/// Get the status of the bunnylol service (Linux systemd)
#[cfg(target_os = "linux")]
pub fn service_status() -> Result<(), ServiceError> {
    let cmd = Command::new("systemctl")
        .args(["status", SERVICE_NAME])
        .status()
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;

    if !cmd.success() {
        eprintln!(
            "\nNote: Service may not be running (exit code: {})",
            cmd.code().unwrap_or(-1)
        );
    }

    Ok(())
}

/// Get the status of the bunnylol service (macOS launchd)
#[cfg(target_os = "macos")]
pub fn service_status() -> Result<(), ServiceError> {
    let cmd = Command::new("launchctl")
        .args(["print", &launchd_service_target()])
        .status()
        .map_err(|e| ServiceError::ServiceManagerError(e.to_string()))?;

    if !cmd.success() {
        eprintln!(
            "\nNote: Service may not be installed or loaded (exit code: {})",
            cmd.code().unwrap_or(-1)
        );
    }

    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn service_status() -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

/// View logs for the bunnylol service (Linux systemd)
#[cfg(target_os = "linux")]
pub fn service_logs(follow: bool, lines: u32) -> Result<(), ServiceError> {
    let mut cmd = Command::new("journalctl");
    cmd.args(["-u", SERVICE_NAME, "-n", &lines.to_string()]);
    if follow {
        cmd.arg("-f");
    }

    run_command(&mut cmd)
}

/// View logs for the bunnylol service (macOS launchd)
#[cfg(target_os = "macos")]
pub fn service_logs(follow: bool, lines: u32) -> Result<(), ServiceError> {
    if !std::path::Path::new(LAUNCHD_LOG_PATH).exists() {
        return Err(ServiceError::ServiceManagerError(format!(
            "log file not found: {} (is the service installed?)",
            LAUNCHD_LOG_PATH
        )));
    }

    let mut cmd = Command::new("tail");
    cmd.args(["-n", &lines.to_string()]);
    if follow {
        // -F keeps following across log rotation
        cmd.arg("-F");
    }
    cmd.arg(LAUNCHD_LOG_PATH);

    run_command(&mut cmd)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn service_logs(
    #[allow(unused_variables)] follow: bool,
    #[allow(unused_variables)] lines: u32,
) -> Result<(), ServiceError> {
    Err(ServiceError::UnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_launchd_plist_runs_serve_with_logs_and_restart_on_failure() {
        let plist = launchd_plist("/usr/local/bin/bunnylol");

        assert!(plist.contains("<key>Label</key>\n\t<string>bunnylol</string>"));
        assert!(plist.contains(
            "<array>\n\t\t<string>/usr/local/bin/bunnylol</string>\n\t\t<string>serve</string>\n"
        ));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(plist.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert!(
            plist.contains("<key>StandardOutPath</key>\n\t<string>/var/log/bunnylol.log</string>")
        );
        assert!(
            plist
                .contains("<key>StandardErrorPath</key>\n\t<string>/var/log/bunnylol.log</string>")
        );
        // Disabled would stop launchd from starting the daemon at boot.
        assert!(!plist.contains("Disabled"));
    }

    #[test]
    fn test_launchd_plist_writes_pid_file_for_log_rotation() {
        let plist = launchd_plist("/usr/local/bin/bunnylol");
        assert!(plist.contains(
            "<string>serve</string>\n\t\t<string>--pid-file</string>\n\t\t<string>/var/run/bunnylol.pid</string>"
        ));
    }

    #[test]
    fn test_newsyslog_conf_rotates_log_and_signals_daemon() {
        let conf = newsyslog_conf();
        let rule = conf
            .lines()
            .find(|line| !line.starts_with('#'))
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .unwrap();
        assert_eq!(
            rule,
            [
                "/var/log/bunnylol.log",
                "root:wheel",
                "600",
                "5",
                "1024",
                "*",
                "Z",
                "/var/run/bunnylol.pid",
                "1"
            ]
        );
    }

    #[test]
    fn test_launchd_plist_escapes_binary_path() {
        let plist = launchd_plist("/Users/a&b/<bin>/bunnylol");
        assert!(plist.contains("<string>/Users/a&amp;b/&lt;bin&gt;/bunnylol</string>"));
    }
}
