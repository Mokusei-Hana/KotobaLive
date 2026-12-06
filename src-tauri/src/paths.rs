use std::fs;
use std::path::PathBuf;

use crate::error::AppResult;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub db_file: PathBuf,
    pub dict_db_file: PathBuf,
    pub models_dir: PathBuf,
    pub audio_cache_dir: PathBuf,
    pub vocab_audio_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl AppPaths {
    pub fn from_data_dir(data_dir: PathBuf) -> AppResult<Self> {
        let paths = Self {
            config_file: data_dir.join("config.json"),
            db_file: data_dir.join("app.db"),
            dict_db_file: data_dir.join("dictionaries.db"),
            models_dir: data_dir.join("models"),
            audio_cache_dir: data_dir.join("audio_cache"),
            vocab_audio_dir: data_dir.join("vocab_audio"),
            logs_dir: data_dir.join("logs"),
            data_dir,
        };
        paths.ensure_dirs()?;
        Ok(paths)
    }

    pub fn ensure_dirs(&self) -> AppResult<()> {
        for dir in [
            &self.data_dir,
            &self.models_dir,
            &self.audio_cache_dir,
            &self.vocab_audio_dir,
            &self.logs_dir,
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}
