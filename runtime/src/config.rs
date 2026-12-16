use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct SaintsRecompConfig {
    window_title: String,
}

impl Default for SaintsRecompConfig {
    fn default() -> Self {
        SaintsRecompConfig {
            window_title: "saints-recomp".into(),
        }
    }
}
