use std::{fs::create_dir_all, path::PathBuf};

use dirs::data_local_dir;

pub fn get_saints_recomp_data_dir() -> PathBuf {
    let path = data_local_dir()
        .expect("Failed to find user's local app data folder")
        .join("saints-recomp");

    if !path.exists() {
        create_dir_all(&path).expect("Failed to create the directory");
    }

    path
}
