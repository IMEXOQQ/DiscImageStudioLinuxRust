use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Local;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl LogLevel {
    pub fn parse_env() -> Self {
        match std::env::var("RUST_LOG")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "error" => Self::Error,
            "warn" => Self::Warn,
            "debug" => Self::Debug,
            "trace" => Self::Trace,
            _ => Self::Info,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

struct LoggerState {
    path: PathBuf,
    min_level: LogLevel,
    file: Option<File>,
}

static LOGGER: OnceLock<Mutex<LoggerState>> = OnceLock::new();
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ROTATED_FILES: usize = 5;

pub fn logs_dir() -> PathBuf {
    let base = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("disc-image-studio").join("logs");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn init_logger(app_name: &str, custom_path: Option<&Path>) -> PathBuf {
    let path = custom_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| logs_dir().join(format!("{}.log", app_name)));
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    rotate_if_oversized(&path);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let min_level = LogLevel::parse_env();

    let lock = LOGGER.get_or_init(|| {
        Mutex::new(LoggerState {
            path: path.clone(),
            min_level,
            file: None,
        })
    });
    if let Ok(mut guard) = lock.lock() {
        guard.path = path.clone();
        guard.min_level = min_level;
        guard.file = file;
    }
    log_info("app", &format!("Logger initialized ({})", path.display()));
    path
}

fn rotate_if_oversized(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    for i in (1..MAX_ROTATED_FILES).rev() {
        let src = rotated_path(path, i);
        let dst = rotated_path(path, i + 1);
        if src.exists() {
            let _ = fs::rename(&src, &dst);
        }
    }
    let _ = fs::rename(path, rotated_path(path, 1));
}

fn rotated_path(base: &Path, idx: usize) -> PathBuf {
    let name = base
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app.log");
    base.with_file_name(format!("{}.{}", name, idx))
}

pub fn current_log_path() -> PathBuf {
    if let Some(lock) = LOGGER.get() {
        if let Ok(guard) = lock.lock() {
            return guard.path.clone();
        }
    }
    logs_dir().join("disc-image-studio.log")
}

pub fn log_event(level: LogLevel, component: &str, message: &str) {
    let Some(lock) = LOGGER.get() else {
        return;
    };
    let Ok(mut guard) = lock.lock() else {
        return;
    };
    if level > guard.min_level {
        return;
    }
    let path_clone = guard.path.clone();
    if let Ok(meta) = fs::metadata(&path_clone) {
        if meta.len() >= MAX_LOG_BYTES {
            guard.file = None;
            rotate_if_oversized(&path_clone);
            guard.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path_clone)
                .ok();
        }
    }
    if let Some(ref mut f) = guard.file {
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let clean = message.replace('\r', " ").replace('\n', " | ");
        let _ = writeln!(f, "[{}] [{}] [{}] {}", ts, level.as_str(), component, clean);
        let _ = f.flush();
    }
}

pub fn log_error(component: &str, message: &str) {
    log_event(LogLevel::Error, component, message);
}

pub fn log_warn(component: &str, message: &str) {
    log_event(LogLevel::Warn, component, message);
}

pub fn log_info(component: &str, message: &str) {
    log_event(LogLevel::Info, component, message);
}

pub fn log_debug(component: &str, message: &str) {
    log_event(LogLevel::Debug, component, message);
}

pub fn read_recent_logs(max_lines: usize) -> Vec<String> {
    let path = current_log_path();
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    let mut lines = Vec::new();
    let mut buf = Vec::new();
    while let Ok(n) = reader.read_until(b'\n', &mut buf) {
        if n == 0 {
            break;
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        lines.push(String::from_utf8_lossy(&buf).into_owned());
        buf.clear();
    }
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].to_vec()
}
