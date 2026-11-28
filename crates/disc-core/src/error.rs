use thiserror::Error;

#[derive(Debug, Error)]
pub enum DiscError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Image processing error: {0}")]
    Image(#[from] image::ImageError),

    #[error("Invalid disc geometry: {0}")]
    InvalidGeometry(String),

    #[error("Invalid parameters: {0}")]
    InvalidParameters(String),

    #[error("ISO9660/Joliet filesystem error: {0}")]
    Filesystem(String),

    #[error("Optical drive not found or inaccessible: {0}")]
    DeviceNotFound(String),

    #[error("Burn operation failed: {0}")]
    BurnFailed(String),

    #[error("Operation cancelled by user")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, DiscError>;
