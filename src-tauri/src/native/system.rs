use serde::Serialize;
use std::{
    os::windows::process::CommandExt,
    process::Stdio,
    time::{Duration, Instant},
};

pub fn launch_ollama(host: &str) -> Result<std::process::Child, String> {
    let executable =
        ollama_executable().ok_or("Ollama is not installed. Install it, then try again.")?;
    std::process::Command::new(executable)
        .arg("serve")
        .env("OLLAMA_HOST", host)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start Ollama: {error}"))
}

pub fn ollama_executable() -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        let root = std::path::PathBuf::from(root);
        candidates.push(root.join("Programs/Ollama/ollama.exe"));
        candidates.push(root.join("Ollama/ollama.exe"));
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(key) {
            candidates.push(std::path::PathBuf::from(root).join("Ollama/ollama.exe"));
        }
    }
    let paths = std::env::var_os("PATH").unwrap_or_default();
    candidates.extend(
        std::env::split_paths(&paths)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("ollama.exe")),
    );
    candidates.into_iter().find(|path| path.is_file())
}

pub fn run_ollama_installer(installer: &std::path::Path) -> Result<std::process::Child, String> {
    std::process::Command::new(installer)
        .spawn()
        .map_err(|error| format!("Could not open the Ollama installer: {error}"))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    pub name: String,
    pub usage: f64,
    pub memory_used: u64,
    pub memory_total: u64,
}

pub fn nvidia() -> Option<Vec<Gpu>> {
    let path =
        std::path::Path::new(&std::env::var_os("SystemRoot")?).join("System32/nvidia-smi.exe");
    if !path.is_file() {
        return None;
    }
    let mut child = std::process::Command::new(path)
        .args([
            "--query-gpu=name,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(900);
    loop {
        if child.try_wait().ok()?.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let devices: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.rsplitn(4, ',').map(str::trim);
            let memory_total = fields
                .next()?
                .parse::<u64>()
                .ok()?
                .checked_mul(1024 * 1024)?;
            let memory_used = fields
                .next()?
                .parse::<u64>()
                .ok()?
                .checked_mul(1024 * 1024)?;
            let usage = fields.next()?.parse::<f64>().ok()?;
            let name = fields.next()?.trim_matches('"').to_string();
            Some(Gpu {
                name,
                usage,
                memory_used,
                memory_total,
            })
        })
        .collect();
    (!devices.is_empty()).then_some(devices)
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = root
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .map_err(|e| e.to_string())?;
    if enabled {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        key.set_value(
            "LinguaPlay",
            &format!("\"{}\" --tray", executable.display()),
        )
        .map_err(|e| e.to_string())
    } else {
        match key.delete_value("LinguaPlay") {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
