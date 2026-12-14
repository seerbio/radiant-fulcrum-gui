use serde::{Deserialize, Serialize};

use crate::queue::{validate_queue, QueueStep};

#[derive(Serialize, Deserialize)]
struct SavedQueue {
    steps: Vec<QueueStep>,
}

fn encode_queue(steps: &[QueueStep]) -> Result<String, String> {
    if !steps.is_empty() {
        validate_queue(steps)?;
    }
    toml::to_string_pretty(&SavedQueue {
        steps: steps.to_vec(),
    })
    .map_err(|error| format!("Unable to encode queue: {error}"))
}

fn decode_queue(content: &str) -> Result<Vec<QueueStep>, String> {
    let saved: SavedQueue =
        toml::from_str(content).map_err(|error| format!("Unable to read saved queue: {error}"))?;
    if !saved.steps.is_empty() {
        validate_queue(&saved.steps)
            .map_err(|error| format!("Saved queue contains an invalid step: {error}"))?;
    }
    Ok(saved.steps)
}

#[cfg(any(feature = "desktop", test))]
mod queue_file {
    use super::*;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::Path;

    pub(super) fn load_at(path: &Path) -> Result<Option<Vec<QueueStep>>, String> {
        match fs::read_to_string(path) {
            Ok(content) => decode_queue(&content).map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!(
                "Unable to load queue from {}: {error}",
                path.display()
            )),
        }
    }

    pub(super) fn save_at(path: &Path, steps: &[QueueStep]) -> Result<(), String> {
        let content = encode_queue(steps)?;
        let parent = path
            .parent()
            .ok_or_else(|| "Unable to find the queue storage directory".to_string())?;
        fs::create_dir_all(parent)
            .map_err(|error| format!("Unable to create queue storage directory: {error}"))?;

        // Replace only a completely written queue, retaining the previous save on write failure.
        let temporary_path = parent.join(format!("queue.{}.tmp", uuid::Uuid::new_v4()));
        let result =
            fs::write(&temporary_path, content).and_then(|_| fs::rename(&temporary_path, path));
        if let Err(error) = result {
            let _ = fs::remove_file(&temporary_path);
            return Err(format!(
                "Unable to save queue to {}: {error}",
                path.display()
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LastFiles {
    pub library: Option<String>,
    pub fasta: Option<String>,
    pub config: Option<String>,
}

impl Default for LastFiles {
    fn default() -> Self {
        Self {
            library: None,
            fasta: None,
            config: None,
        }
    }
}

#[cfg(feature = "desktop")]
mod desktop_impl {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|p| p.join("radiant-fulcrum-gui").join("last_files.toml"))
    }

    pub fn load() -> LastFiles {
        config_path()
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<LastFiles>(&content).ok())
            .unwrap_or_default()
    }

    pub fn save(last_files: &LastFiles) {
        if let Some(path) = config_path() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(content) = toml::to_string_pretty(last_files) {
                let _ = fs::write(path, content);
            }
        }
    }

    fn queue_path() -> Result<PathBuf, String> {
        dirs::config_dir()
            .map(|path| path.join("radiant-fulcrum-gui").join("queue.toml"))
            .ok_or_else(|| "Unable to find the queue storage directory".to_string())
    }

    pub fn load_queue() -> Result<Option<Vec<QueueStep>>, String> {
        queue_file::load_at(&queue_path()?)
    }

    pub fn save_queue(steps: &[QueueStep]) -> Result<(), String> {
        queue_file::save_at(&queue_path()?, steps)
    }
}

#[cfg(all(target_arch = "wasm32", not(feature = "desktop")))]
mod web_impl {
    use super::*;

    const STORAGE_KEY: &str = "radiant_fulcrum_last_files";
    const QUEUE_STORAGE_KEY: &str = "radiant_fulcrum_queue";

    fn local_storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    pub fn load() -> LastFiles {
        local_storage()
            .and_then(|storage| storage.get_item(STORAGE_KEY).ok()?)
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    pub fn save(last_files: &LastFiles) {
        if let Some(storage) = local_storage() {
            if let Ok(json) = serde_json::to_string(last_files) {
                let _ = storage.set_item(STORAGE_KEY, &json);
            }
        }
    }

    fn queue_storage() -> Result<web_sys::Storage, String> {
        web_sys::window()
            .ok_or_else(|| "Queue storage is unavailable without a browser window".to_string())?
            .local_storage()
            .map_err(|error| format!("Unable to access browser queue storage: {error:?}"))?
            .ok_or_else(|| "Browser queue storage is unavailable".to_string())
    }

    pub fn load_queue() -> Result<Option<Vec<QueueStep>>, String> {
        match queue_storage()?
            .get_item(QUEUE_STORAGE_KEY)
            .map_err(|error| format!("Unable to load queue from browser storage: {error:?}"))?
        {
            Some(content) => decode_queue(&content).map(Some),
            None => Ok(None),
        }
    }

    pub fn save_queue(steps: &[QueueStep]) -> Result<(), String> {
        let content = encode_queue(steps)?;
        queue_storage()?
            .set_item(QUEUE_STORAGE_KEY, &content)
            .map_err(|error| format!("Unable to save queue in browser storage: {error:?}"))
    }
}

#[cfg(all(not(feature = "desktop"), not(target_arch = "wasm32")))]
mod server_impl {
    use super::*;

    pub fn load() -> LastFiles {
        LastFiles::default()
    }

    pub fn save(_last_files: &LastFiles) {}

    pub fn load_queue() -> Result<Option<Vec<QueueStep>>, String> {
        Ok(None)
    }

    pub fn save_queue(_steps: &[QueueStep]) -> Result<(), String> {
        Err("Save the queue from the desktop app or browser".to_string())
    }
}

#[cfg(feature = "desktop")]
pub use desktop_impl::{load, load_queue, save, save_queue};

#[cfg(all(target_arch = "wasm32", not(feature = "desktop")))]
pub use web_impl::{load, load_queue, save, save_queue};

#[cfg(all(not(feature = "desktop"), not(target_arch = "wasm32")))]
pub use server_impl::{load, load_queue, save, save_queue};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RunConfig, SearchMode};
    use std::fs;
    use std::path::PathBuf;

    fn step(id: &str, mode: SearchMode) -> QueueStep {
        QueueStep {
            id: id.to_string(),
            config: RunConfig {
                library: "/data/Spectral libraries/測定.tsv".to_string(),
                fasta: "/data/proteins.fasta".to_string(),
                config: Some("/data/custom.toml".to_string()),
                search_mode: mode,
                fdr_thresh: "0.005".to_string(),
                threads: "12".to_string(),
                results_dir: Some(format!("/results/{id}")),
                mzml_files: vec![
                    "/data/sample one.mzML".to_string(),
                    "/data/sample two.mzML".to_string(),
                ],
                img: Some("seerbio/radiant-fulcrum:customer".to_string()),
                check_image_updates: true,
            },
        }
    }

    fn temporary_path() -> PathBuf {
        std::env::temp_dir()
            .join(format!("radiant-queue-test-{}", uuid::Uuid::new_v4()))
            .join("queue.toml")
    }

    #[test]
    fn queue_round_trip_preserves_order_and_every_setting() {
        let mut first = step("step-one", SearchMode::Mbr);
        first.config.check_image_updates = false;
        let mut second = step("step-two", SearchMode::LibraryFree);
        second.config.config = None;
        second.config.img = None;
        second.config.fdr_thresh = "0.01".to_string();
        second.config.threads = "4".to_string();
        let steps = vec![second, first];

        let encoded = encode_queue(&steps).unwrap();
        assert_eq!(decode_queue(&encoded).unwrap(), steps);
    }

    #[test]
    fn empty_queue_can_be_saved_and_loaded() {
        assert!(decode_queue(&encode_queue(&[]).unwrap())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn invalid_or_corrupt_saved_queues_are_reported() {
        assert!(decode_queue("steps = [").is_err());
        assert!(decode_queue("").is_err());

        let mut invalid = step("invalid", SearchMode::Mbr);
        invalid.config.threads = "-1".to_string();
        let content = toml::to_string(&SavedQueue {
            steps: vec![invalid.clone()],
        })
        .unwrap();
        assert!(decode_queue(&content).is_err());
        assert!(encode_queue(&[invalid]).is_err());
    }

    #[test]
    fn queue_file_distinguishes_missing_save_from_saved_empty_queue() {
        let path = temporary_path();
        assert_eq!(queue_file::load_at(&path).unwrap(), None);
        assert!(!path.exists());

        queue_file::save_at(&path, &[]).unwrap();
        assert_eq!(queue_file::load_at(&path).unwrap(), Some(Vec::new()));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn queue_file_round_trip_replaces_saved_order_and_allows_clearing() {
        let path = temporary_path();
        let first = step("first", SearchMode::Mbr);
        let second = step("second", SearchMode::LibraryFree);
        assert_eq!(queue_file::load_at(&path).unwrap(), None);

        queue_file::save_at(&path, &[first.clone(), second.clone()]).unwrap();
        queue_file::save_at(&path, &[second.clone(), first.clone()]).unwrap();
        assert_eq!(
            queue_file::load_at(&path).unwrap(),
            Some(vec![second, first])
        );
        queue_file::save_at(&path, &[]).unwrap();
        assert_eq!(queue_file::load_at(&path).unwrap(), Some(Vec::new()));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn invalid_save_preserves_the_previous_queue() {
        let path = temporary_path();
        let original = step("saved", SearchMode::Mbr);
        queue_file::save_at(&path, &[original.clone()]).unwrap();
        let mut invalid = original.clone();
        invalid.config.library.clear();

        assert!(queue_file::save_at(&path, &[invalid]).is_err());
        assert_eq!(queue_file::load_at(&path).unwrap(), Some(vec![original]));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn queue_file_io_failures_and_corruption_are_reported() {
        let path = temporary_path();
        fs::create_dir_all(&path).unwrap();
        assert!(queue_file::load_at(&path).is_err());
        assert!(queue_file::save_at(&path, &[]).is_err());
        fs::remove_dir_all(&path).unwrap();

        fs::write(&path, "corrupt queue").unwrap();
        assert!(queue_file::load_at(&path).is_err());
        let blocked_path = path.join("queue.toml");
        assert!(queue_file::save_at(&blocked_path, &[]).is_err());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
