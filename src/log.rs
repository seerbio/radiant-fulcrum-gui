/// The visible console and the last complete snapshot of the current backend job.
///
/// Clearing only removes visible text. The next poll appends output received since
/// the clear, so the backend's accumulated output cannot restore cleared lines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConsoleLog {
    text: String,
    observed_output: String,
}

impl ConsoleLog {
    pub fn start_job(&mut self, header: &str) {
        self.observed_output.clear();
        self.append(header);
    }

    pub fn apply_output(&mut self, full_output: &str) {
        if full_output == self.observed_output {
            return;
        }
        // An older poll must not resurrect output already hidden by Clear Log.
        if self.observed_output.starts_with(full_output) {
            return;
        }
        let suffix = full_output
            .strip_prefix(&self.observed_output)
            .unwrap_or(full_output);
        if self.observed_output.is_empty() {
            self.append(suffix);
        } else if self.text.is_empty() {
            self.text.push_str(suffix.trim_start_matches('\n'));
        } else {
            self.text.push_str(suffix);
        }
        self.observed_output = full_output.to_string();
    }

    pub fn clear(&mut self) {
        self.text.clear();
    }

    pub fn append(&mut self, message: &str) {
        if message.is_empty() {
            return;
        }
        if !self.text.is_empty() && !self.text.ends_with('\n') && !message.starts_with('\n') {
            self.text.push('\n');
        }
        self.text.push_str(message);
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

/// Returns false when the native save dialog is cancelled.
#[cfg(feature = "desktop")]
pub async fn save_log(text: String) -> Result<bool, String> {
    let filename = format!(
        "radiant-fulcrum-{}.log",
        chrono::Local::now().format("%Y-%m-%d-%H%M%S")
    );
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Save console log")
        .set_file_name(filename)
        .add_filter("Log files", &["log", "txt"])
        .save_file()
        .await
    else {
        return Ok(false);
    };
    write_log_file(&file, &text).await?;
    Ok(true)
}

#[cfg(all(not(target_arch = "wasm32"), any(feature = "desktop", test)))]
async fn write_log_file(file: &rfd::FileHandle, text: &str) -> Result<(), String> {
    file.write(text.as_bytes())
        .await
        .map_err(|error| format!("Unable to save log to {}: {error}", file.path().display()))
}

#[cfg(all(target_arch = "wasm32", not(feature = "desktop")))]
pub async fn save_log(text: String) -> Result<bool, String> {
    let content = serde_json::to_string(&text)
        .map_err(|error| format!("Unable to prepare console log: {error}"))?;
    let script = format!(
        r#"
        const blob = new Blob([{content}], {{ type: "text/plain;charset=utf-8" }});
        const url = URL.createObjectURL(blob);
        const link = document.createElement("a");
        try {{
            link.href = url;
            link.download = "radiant-fulcrum.log";
            document.body.appendChild(link);
            link.click();
        }} finally {{
            link.remove();
            setTimeout(() => URL.revokeObjectURL(url), 1000);
        }}
        return true;
        "#
    );
    dioxus::document::eval(&script)
        .join::<bool>()
        .await
        .map_err(|error| format!("Unable to download console log: {error}"))
}

#[cfg(all(not(feature = "desktop"), not(target_arch = "wasm32")))]
pub async fn save_log(_text: String) -> Result<bool, String> {
    Err("Save the log from the desktop app or browser".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_appends_only_new_output_and_keeps_status_messages() {
        let mut log = ConsoleLog::default();
        log.start_job("Starting step 1");
        log.apply_output("line one");
        log.append("Queue saved.");
        log.apply_output("line one\nline two");
        log.apply_output("line one\nline two");
        assert_eq!(
            log.text(),
            "Starting step 1\nline one\nQueue saved.\nline two"
        );
    }

    #[test]
    fn clear_during_polling_never_restores_old_output() {
        let mut log = ConsoleLog::default();
        log.start_job("Starting");
        log.apply_output("old line");
        log.clear();
        log.apply_output("old line");
        assert_eq!(log.text(), "");
        log.apply_output("old line\nnew line");
        assert_eq!(log.text(), "new line");
        log.apply_output("old line");
        assert_eq!(log.text(), "new line");
    }

    #[test]
    fn clear_and_poll_preserve_unicode_boundaries() {
        let mut log = ConsoleLog::default();
        log.apply_output("測定 🧬");
        log.clear();
        log.apply_output("測定 🧬\n次のステップ ✅");
        assert_eq!(log.text(), "次のステップ ✅");
        log.apply_output("測定 🧬\n次のステップ ✅\n終了");
        assert_eq!(log.text(), "次のステップ ✅\n終了");
    }

    #[test]
    fn subsequent_jobs_keep_history_and_restart_the_output_snapshot() {
        let mut log = ConsoleLog::default();
        log.start_job("Step 1");
        log.apply_output("same output");
        log.append("Step 1 complete");
        log.start_job("Step 2");
        log.apply_output("same output");
        log.append("Queue complete");
        assert_eq!(
            log.text(),
            "Step 1\nsame output\nStep 1 complete\nStep 2\nsame output\nQueue complete"
        );
    }

    #[test]
    fn clear_between_jobs_removes_all_history() {
        let mut log = ConsoleLog::default();
        log.start_job("Step 1");
        log.apply_output("old output");
        log.clear();
        log.start_job("Step 2");
        log.apply_output("new output");
        assert_eq!(log.text(), "Step 2\nnew output");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn saving_log_writes_exact_visible_unicode_text() {
        let directory =
            std::env::temp_dir().join(format!("radiant-log-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("console.log");
        let mut log = ConsoleLog::default();
        log.start_job("Step 1");
        log.apply_output("hidden output");
        log.clear();
        log.apply_output("hidden output\n測定 complete 🧬");
        log.append("Queue complete.");
        let file = rfd::FileHandle::from(path.clone());

        futures_lite::future::block_on(write_log_file(&file, log.text())).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "測定 complete 🧬\nQueue complete."
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn saving_log_reports_write_failures() {
        let directory =
            std::env::temp_dir().join(format!("radiant-log-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let file = rfd::FileHandle::from(directory.clone());

        let error = futures_lite::future::block_on(write_log_file(&file, "log text")).unwrap_err();
        assert!(error.contains("Unable to save log"));
        assert!(error.contains(directory.to_str().unwrap()));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
