//! From the framework's `Attachment` to the language package's `Audio`.
//!
//! The framework resolves an attachment inside its own provider loop (`Attachment::resolve` and
//! `raw_bytes` are `pub(crate)`), which a helper outside the loop never reaches, so this reads
//! each `AttachmentSource` itself. No source is fetched over the network.
use base64::Engine as _;
use laravel::ai::{Attachment, AttachmentSource};
use sussurrante_whisper::{Audio, Error, ErrorCategory};

/// The audio an attachment holds: a path where there is one on this host (nothing is copied), the
/// bytes otherwise.
pub(crate) async fn audio_of(attachment: &Attachment) -> Result<Audio<'static>, Error> {
    match &attachment.source {
        AttachmentSource::Base64 { data } => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| {
                    Error::new(
                        ErrorCategory::AudioUnreadable,
                        format!("the attachment is not valid base64: {e}"),
                    )
                })?;
            Ok(Audio::bytes(bytes))
        }
        AttachmentSource::Path { path } => {
            Ok(Audio::file(laravel::config().app.base_path.join(path)))
        }
        AttachmentSource::Storage { disk, path } => {
            let unreadable = |e: laravel::Error| {
                Error::new(
                    ErrorCategory::AudioUnreadable,
                    format!("the stored audio '{path}' could not be read: {e}"),
                )
            };
            let disk = match disk {
                Some(name) => laravel::storage::disk(name).map_err(unreadable)?,
                None => laravel::storage::default_disk().map_err(unreadable)?,
            };
            // A local disk is read in place; any other disk is read whole into memory.
            if let Some(local) = disk.path(path).map_err(unreadable)? {
                return Ok(Audio::file(local));
            }
            let bytes = disk.get(path).await.map_err(unreadable)?;
            Ok(Audio::bytes(bytes.to_vec()))
        }
        AttachmentSource::Upload { file } => Ok(Audio::file(file.path())),
        AttachmentSource::Url { .. } => Err(Error::new(
            ErrorCategory::InvalidOptions,
            "the whisper helper does not fetch remote audio: download it first and pass a path, a stored file or its bytes",
        )),
        // A kind of attachment a later framework release adds.
        #[allow(unreachable_patterns)]
        _ => Err(Error::new(
            ErrorCategory::InvalidOptions,
            "the whisper helper does not know this kind of attachment",
        )),
    }
}
