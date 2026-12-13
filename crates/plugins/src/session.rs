use super::*;
use std::os::unix::{ffi::OsStrExt, process::CommandExt};

pub fn run_id() -> Result<String> {
    live::process::new_run_id().map_err(|error| PlatformError::Execution(error.to_string()))
}

pub fn execute(
    package: &Path,
    manifest: &PluginManifest,
    input: &Path,
    config: &Path,
    output: &Path,
    timeout: Duration,
) -> Result<()> {
    if timeout.is_zero() {
        return Err(PlatformError::Execution("timeout must be positive".into()));
    }
    let io = |error: std::io::Error| PlatformError::Execution(error.to_string());
    let exe = resolve_program(package, &manifest.entrypoint.program)?;
    let stdout = File::create(output.join(".lemon-plugin-stdout.log")).map_err(io)?;
    let stderr = File::create(output.join(".lemon-plugin-stderr.log")).map_err(io)?;
    let mut child = Command::new(exe)
        .current_dir(package)
        .args(&manifest.entrypoint.args)
        .arg("--input")
        .arg(input)
        .arg("--config")
        .arg(config)
        .arg("--output")
        .arg(output)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0)
        .spawn()
        .map_err(io)?;
    let started = Instant::now();
    let result = loop {
        match live::process::observe_exit(&child) {
            Ok(Some((true, _))) => break Ok(()),
            Ok(Some((false, code))) => break Err(format!("process exited with status {code}")),
            Err(error) => break Err(error),
            Ok(None) if started.elapsed() >= timeout => {
                break Err("session analysis timed out".into())
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
        }
    };
    let stopped = live::process::reap(&mut child);
    result.and(stopped).map_err(PlatformError::Execution)
}

pub fn validate(output: &Path, manifest: &PluginManifest) -> Result<PluginResult> {
    let path = output.join("plugin-result.json");
    if !path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err(PlatformError::Result(
            "plugin-result.json must be a regular file".into(),
        ));
    }
    let result = validate_result(output, manifest)?;
    match result.status {
        PluginStatus::Failed => {
            return Err(PlatformError::Result(result.error.unwrap_or_default()))
        }
        PluginStatus::CompletedWithWarnings
            if !result.warnings.iter().any(|w| !w.trim().is_empty()) =>
        {
            return Err(PlatformError::Result(
                "completed_with_warnings requires warnings".into(),
            ));
        }
        _ => {}
    }
    let fields: serde_json::Value = read_limited_json(&path).map_err(PlatformError::Result)?;
    for key in ["artifacts", "warnings"] {
        if !fields.get(key).is_some_and(serde_json::Value::is_array) {
            return Err(PlatformError::Result(format!(
                "successful result requires {key}"
            )));
        }
    }
    for artifact in &result.artifacts {
        let path = output.join(&artifact.path);
        if matches!(
            artifact.path.as_str(),
            "plugin-result.json" | "run-manifest.json"
        ) || !path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
        {
            return Err(PlatformError::Result(format!(
                "invalid artifact {:?}",
                artifact.path
            )));
        }
    }
    Ok(result)
}

/// A concurrent run or an existing result must never be replaced.
pub fn publish(staging: &Path, output: &Path) -> Result<()> {
    let path = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes())
            .map_err(|error| PlatformError::Output(error.to_string()))
    };
    let from = path(staging)?;
    let to = path(output)?;
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if status != 0 {
        return Err(PlatformError::Output(format!(
            "publish {}: {}",
            output.display(),
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}
