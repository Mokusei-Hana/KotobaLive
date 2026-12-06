use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),
    #[error("Tauri error: {0}")]
    Tauri(#[from] tauri::Error),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Invalid input: {0}")]
    InvalidInput(String),
    #[error("Process loopback unsupported (Windows Build {os_build}): {reason}")]
    ProcessLoopbackUnsupported {
        os_build: u32,
        reason: String,
        fallback_notice: String,
    },
    #[error("Process loopback failed for PID {pid}: {reason}")]
    ProcessLoopbackFailed {
        pid: u32,
        reason: String,
        fallback_notice: String,
    },
    #[error("Audio device unavailable: {0}")]
    AudioDeviceUnavailable(String),
    #[error("Audio capture error: {0}")]
    AudioCapture(String),
    #[error("ASR error: {0}")]
    Asr(String),
    #[error("NLP error: {0}")]
    Nlp(String),
    #[error("Translation error: {0}")]
    Translation(String),
    #[error("Dictionary error: {0}")]
    Dictionary(String),
    #[error("Internal error: {0}")]
    Internal(String),
}

pub type AppResult<T> = Result<T, AppError>;

#[derive(Serialize)]
struct SerializedError<'a> {
    code: &'a str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_build: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_notice: Option<&'a str>,
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let (code, os_build, fallback_notice) = match self {
            AppError::Io(_) => ("IO_ERROR", None, None),
            AppError::Json(_) => ("JSON_ERROR", None, None),
            AppError::Database(_) => ("DB_ERROR", None, None),
            AppError::Csv(_) => ("CSV_ERROR", None, None),
            AppError::Tauri(_) => ("TAURI_ERROR", None, None),
            AppError::NotFound(_) => ("NOT_FOUND", None, None),
            AppError::InvalidInput(_) => ("INVALID_INPUT", None, None),
            AppError::ProcessLoopbackUnsupported {
                os_build,
                fallback_notice,
                ..
            } => (
                "PROCESS_LOOPBACK_UNSUPPORTED",
                Some(*os_build),
                Some(fallback_notice.as_str()),
            ),
            AppError::ProcessLoopbackFailed {
                fallback_notice, ..
            } => (
                "PROCESS_LOOPBACK_FAILED",
                None,
                Some(fallback_notice.as_str()),
            ),
            AppError::AudioDeviceUnavailable(_) => ("AUDIO_DEVICE_UNAVAILABLE", None, None),
            AppError::AudioCapture(_) => ("AUDIO_CAPTURE_ERROR", None, None),
            AppError::Asr(_) => ("ASR_ERROR", None, None),
            AppError::Nlp(_) => ("NLP_ERROR", None, None),
            AppError::Translation(_) => ("TRANSLATION_ERROR", None, None),
            AppError::Dictionary(_) => ("DICTIONARY_ERROR", None, None),
            AppError::Internal(_) => ("INTERNAL_ERROR", None, None),
        };
        SerializedError {
            code,
            message: self.to_string(),
            os_build,
            fallback_notice,
        }
        .serialize(serializer)
    }
}
