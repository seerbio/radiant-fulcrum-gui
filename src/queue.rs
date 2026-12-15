use crate::types::RunConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// A saved configuration snapshot with an identity independent of its position.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct QueueStep {
    pub id: String,
    pub config: RunConfig,
}

impl QueueStep {
    pub fn new(config: RunConfig) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            config,
        }
    }
}

pub fn validate_queue(steps: &[QueueStep]) -> Result<(), String> {
    if steps.is_empty() {
        return Err("Add at least one step to the queue.".to_string());
    }
    let mut ids = HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        if step.id.trim().is_empty() || !ids.insert(&step.id) {
            return Err(format!("Step {} has a missing or duplicate ID.", index + 1));
        }
        step.config
            .validate()
            .map_err(|error| format!("Step {}: {error}", index + 1))?;
    }
    Ok(())
}

pub fn add_step(steps: &mut Vec<QueueStep>, config: RunConfig) -> Result<String, String> {
    config.validate()?;
    let step = QueueStep::new(config);
    let id = step.id.clone();
    steps.push(step);
    Ok(id)
}

pub fn update_step(steps: &mut [QueueStep], id: &str, config: RunConfig) -> Result<(), String> {
    config.validate()?;
    let step = steps
        .iter_mut()
        .find(|step| step.id == id)
        .ok_or_else(|| "Queue step not found.".to_string())?;
    step.config = config;
    Ok(())
}

pub fn delete_step(steps: &mut Vec<QueueStep>, id: &str) -> Result<(), String> {
    let index = step_index(steps, id)?;
    steps.remove(index);
    Ok(())
}

pub fn move_step_up(steps: &mut [QueueStep], id: &str) -> Result<(), String> {
    let index = step_index(steps, id)?;
    if index > 0 {
        steps.swap(index, index - 1);
    }
    Ok(())
}

pub fn move_step_down(steps: &mut [QueueStep], id: &str) -> Result<(), String> {
    let index = step_index(steps, id)?;
    if index + 1 < steps.len() {
        steps.swap(index, index + 1);
    }
    Ok(())
}

fn step_index(steps: &[QueueStep], id: &str) -> Result<usize, String> {
    steps
        .iter()
        .position(|step| step.id == id)
        .ok_or_else(|| "Queue step not found.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::valid_test_config;

    #[test]
    fn adding_snapshots_the_configuration() {
        let mut config = valid_test_config("first");
        let mut steps = Vec::new();
        let id = add_step(&mut steps, config.clone()).unwrap();
        config.library = "changed.tsv".to_string();
        assert_eq!(steps[0].id, id);
        assert_eq!(steps[0].config.library, "first.tsv");
    }

    #[test]
    fn updating_preserves_identity_and_other_steps() {
        let mut steps = vec![
            QueueStep::new(valid_test_config("first")),
            QueueStep::new(valid_test_config("second")),
        ];
        let id = steps[0].id.clone();
        let other = steps[1].clone();
        update_step(&mut steps, &id, valid_test_config("updated")).unwrap();
        assert_eq!(steps[0].id, id);
        assert_eq!(steps[0].config.library, "updated.tsv");
        assert_eq!(steps[1], other);

        let original = steps.clone();
        let mut invalid = valid_test_config("invalid");
        invalid.library.clear();
        assert!(update_step(&mut steps, &id, invalid).is_err());
        assert_eq!(steps, original);
    }

    #[test]
    fn deleting_and_moving_keep_the_other_steps_in_order() {
        let mut steps: Vec<_> = ["first", "second", "third"]
            .iter()
            .map(|name| QueueStep::new(valid_test_config(name)))
            .collect();
        let first = steps[0].id.clone();
        let second = steps[1].id.clone();
        let third = steps[2].id.clone();
        move_step_up(&mut steps, &first).unwrap();
        move_step_down(&mut steps, &third).unwrap();
        assert_eq!(steps[0].id, first);
        assert_eq!(steps[2].id, third);
        move_step_up(&mut steps, &third).unwrap();
        assert_eq!(steps[1].id, third);
        move_step_down(&mut steps, &first).unwrap();
        assert_eq!(steps[1].id, first);
        delete_step(&mut steps, &first).unwrap();
        assert_eq!(
            steps.iter().map(|step| &step.id).collect::<Vec<_>>(),
            vec![&third, &second]
        );
    }

    #[test]
    fn unknown_steps_cannot_change_the_queue() {
        let mut steps = vec![QueueStep::new(valid_test_config("first"))];
        let original = steps.clone();
        assert!(update_step(&mut steps, "missing", valid_test_config("new")).is_err());
        assert!(delete_step(&mut steps, "missing").is_err());
        assert!(move_step_up(&mut steps, "missing").is_err());
        assert!(move_step_down(&mut steps, "missing").is_err());
        assert_eq!(steps, original);
    }

    #[test]
    fn queue_round_trip_preserves_order_ids_and_every_setting() {
        #[derive(Serialize, Deserialize)]
        struct SavedQueue {
            steps: Vec<QueueStep>,
        }
        let mut config = valid_test_config("first");
        config.config = Some("settings.toml".to_string());
        config.img = Some("custom/image:v1".to_string());
        config.search_mode = crate::types::SearchMode::Mbr;
        config.check_image_updates = true;
        let saved = SavedQueue {
            steps: vec![
                QueueStep::new(config),
                QueueStep::new(valid_test_config("second")),
            ],
        };
        let text = toml::to_string(&saved).unwrap();
        let loaded: SavedQueue = toml::from_str(&text).unwrap();
        assert_eq!(loaded.steps, saved.steps);
    }

    #[test]
    fn invalid_queues_are_rejected() {
        assert!(validate_queue(&[]).is_err());
        let step = QueueStep::new(valid_test_config("first"));
        assert!(validate_queue(&[step.clone(), step.clone()]).is_err());
        let mut blank = step.clone();
        blank.id.clear();
        assert!(validate_queue(&[blank]).is_err());
        let mut invalid = step;
        invalid.config.fdr_thresh = "NaN".to_string();
        assert!(validate_queue(&[invalid]).unwrap_err().contains("Step 1"));
    }
}
