use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum SearchMode {
    LibraryFree,
    Mbr,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RunConfig {
    pub library: String,
    pub fasta: String,
    pub config: Option<String>,
    pub search_mode: SearchMode,
    pub fdr_thresh: String,
    pub threads: String,
    pub results_dir: Option<String>,
    pub mzml_files: Vec<String>,
    pub img: Option<String>,
    pub check_image_updates: bool,
}

impl RunConfig {
    /// Validate values shared by the form, saved queues, and execution endpoints.
    /// Paths belong to the machine executing the job, so filesystem access is
    /// left to the runner rather than checked by the browser.
    pub fn validate(&self) -> Result<(), String> {
        if self.library.trim().is_empty() {
            return Err("Library is required.".to_string());
        }
        if self.fasta.trim().is_empty() {
            return Err("FASTA is required.".to_string());
        }
        if self
            .results_dir
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
        {
            return Err("Results Directory is required.".to_string());
        }
        if self.mzml_files.is_empty() || self.mzml_files.iter().any(|path| path.trim().is_empty()) {
            return Err(
                "At least one mzML file is required, and file paths cannot be blank.".to_string(),
            );
        }
        let fdr = self
            .fdr_thresh
            .trim()
            .parse::<f64>()
            .map_err(|_| "FDR Threshold must be a number between 0 and 1.".to_string())?;
        if !fdr.is_finite() || !(0.0..=1.0).contains(&fdr) {
            return Err("FDR Threshold must be a finite number between 0 and 1.".to_string());
        }
        self.threads
            .trim()
            .parse::<usize>()
            .map_err(|_| "Threads must be a nonnegative whole number.".to_string())?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn valid_test_config(name: &str) -> RunConfig {
    RunConfig {
        library: format!("{name}.tsv"),
        fasta: "proteins.fasta".to_string(),
        config: None,
        search_mode: SearchMode::LibraryFree,
        fdr_thresh: "0.01".to_string(),
        threads: "0".to_string(),
        results_dir: Some(format!("results/{name}")),
        mzml_files: vec!["sample.mzML".to_string()],
        img: None,
        check_image_updates: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_numeric_boundaries() {
        let mut config = valid_test_config("step");
        for fdr in ["0", "0.01", "1"] {
            config.fdr_thresh = fdr.to_string();
            assert!(config.validate().is_ok());
        }
        config.threads = "4".to_string();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_invalid_numbers_before_execution() {
        let mut config = valid_test_config("step");
        for fdr in ["", "NaN", "inf", "-0.01", "1.01", "text"] {
            config.fdr_thresh = fdr.to_string();
            assert!(config.validate().is_err(), "accepted FDR {fdr}");
        }
        config.fdr_thresh = "0.01".to_string();
        for threads in ["", "-1", "1.5", "NaN", "text"] {
            config.threads = threads.to_string();
            assert!(config.validate().is_err(), "accepted threads {threads}");
        }
    }

    #[test]
    fn rejects_missing_required_inputs() {
        let valid = valid_test_config("step");
        let mut invalid = valid.clone();
        invalid.library = " ".to_string();
        assert!(invalid.validate().unwrap_err().contains("Library"));
        invalid = valid.clone();
        invalid.fasta.clear();
        assert!(invalid.validate().unwrap_err().contains("FASTA"));
        invalid = valid.clone();
        invalid.results_dir = None;
        assert!(invalid.validate().unwrap_err().contains("Results"));
        invalid = valid.clone();
        invalid.results_dir = Some(" ".to_string());
        assert!(invalid.validate().is_err());
        invalid = valid.clone();
        invalid.mzml_files.clear();
        assert!(invalid.validate().unwrap_err().contains("mzML"));
        invalid = valid;
        invalid.mzml_files.push(" ".to_string());
        assert!(invalid.validate().is_err());
    }
}
