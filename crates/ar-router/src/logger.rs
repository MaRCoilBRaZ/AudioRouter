use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::win::local_timestamp_string;

pub const LOG_ROTATE_BYTES: u64 = 1_048_576; // 1 MiB

/// Append-only file logger writing local-time lines to `config_dir/logs/router.log`
/// with automatic size rotation to `router.log.1`.
pub struct RouterLogger {
    log_path: PathBuf,
    rotate_path: PathBuf,
    max_bytes: u64,
    current_bytes: u64,
    writer: Option<BufWriter<File>>,
}

impl RouterLogger {
    pub fn open(config_dir: &Path) -> Self {
        Self::open_with_limit(config_dir, LOG_ROTATE_BYTES)
    }

    pub fn open_with_limit(config_dir: &Path, max_bytes: u64) -> Self {
        let logs_dir = config_dir.join("logs");
        let log_path = logs_dir.join("router.log");
        let rotate_path = logs_dir.join("router.log.1");
        let mut logger = Self {
            log_path,
            rotate_path,
            max_bytes: max_bytes.max(1024),
            current_bytes: 0,
            writer: None,
        };
        logger.ensure_open();
        logger
    }

    pub fn info(&mut self, msg: &str) {
        self.write_line("INFO", msg);
    }

    pub fn warn(&mut self, msg: &str) {
        self.write_line("WARN", msg);
    }

    pub fn error(&mut self, msg: &str) {
        self.write_line("ERROR", msg);
    }

    fn write_line(&mut self, level: &str, msg: &str) {
        let ts = local_timestamp_string();
        let line = format!("{ts} [{level}] {msg}\n");
        let len = line.len() as u64;

        self.ensure_open();
        if self.current_bytes > 0 && self.current_bytes.saturating_add(len) > self.max_bytes {
            self.rotate();
        }

        if let Some(w) = self.writer.as_mut() {
            if w.write_all(line.as_bytes()).is_ok() && w.flush().is_ok() {
                self.current_bytes = self.current_bytes.saturating_add(len);
            }
        }
    }

    fn ensure_open(&mut self) {
        if self.writer.is_some() {
            return;
        }
        if let Some(parent) = self.log_path.parent()
            && fs::create_dir_all(parent).is_err()
        {
            return;
        }
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            self.current_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.writer = Some(BufWriter::new(file));
        }
    }

    fn rotate(&mut self) {
        if let Some(mut w) = self.writer.take() {
            let _ = w.flush();
        }
        let _ = fs::remove_file(&self.rotate_path);
        let _ = fs::rename(&self.log_path, &self.rotate_path);
        self.current_bytes = 0;
        self.ensure_open();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn rotates_log_at_size_limit() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ar-router-log-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();

        let mut logger = RouterLogger::open_with_limit(&dir, 1024);
        let payload = "x".repeat(120);
        for i in 0..15 {
            logger.info(&format!("entry {i}: {payload}"));
        }
        drop(logger);

        let cur = dir.join("logs").join("router.log");
        let rot = dir.join("logs").join("router.log.1");
        assert!(cur.exists());
        assert!(rot.exists());
        assert!(fs::metadata(&cur).unwrap().len() <= 1024);
        assert!(fs::metadata(&rot).unwrap().len() > 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
