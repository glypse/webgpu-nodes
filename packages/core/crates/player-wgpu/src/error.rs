/// What the renderer can't do: the device, the plan, or the frame it was asked to draw.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no WebGPU adapter is available: {0}")]
    NoAdapter(String),
    #[error("the device couldn't be created: {0}")]
    Device(String),
    #[error("the frame couldn't be recorded: {0}")]
    Frame(String),
    #[error("the GPU refused the frame: {0}")]
    Gpu(String),
    #[error("{0}")]
    Plan(String),
    #[error("media {asset}: {reason}")]
    Media { asset: String, reason: String },
    #[error("video assets are not supported by the native renderer yet ({0})")]
    VideoUnsupported(String),
    #[error("the texture {0} isn't made")]
    MissingTexture(u32),
    #[error("reading back the pixels failed: {0}")]
    Readback(String),
    #[error("the project file is not valid: {0}")]
    Project(String),
}
