//! The error mapping (ADR 0009): each of the specification's categories becomes the framework's own
//! `ProviderError`, whose `failoverable` flag says whether another provider should be tried, and
//! whose `code` keeps the category.
use std::future::Future;

use laravel::ai::{InsufficientCredits, Overloaded, ProviderError, RateLimited};
use sussurrante_whisper::{Error, ErrorCategory, ErrorGroup};

/// The name this provider reports in its errors and in `TranscriptionResponse::provider`.
pub const PROVIDER: &str = "whisper";

/// Whether a category is one another provider should be tried for (ADR 0009).
///
/// An error fails over when it is about this provider's environment or abilities: the Native core
/// and model groups, `audio_unsupported`, `timeout`, `core_crashed`, `inference_failed` and
/// `internal`. It does not when it is about the request or the bytes (the usage group,
/// `audio_unreadable`, `audio_corrupt`, `decoder_failed`, `aborted`), nor for the model-management
/// group, which a transcription never produces (loading never downloads).
pub fn category_fails_over(category: ErrorCategory) -> bool {
    match category {
        ErrorCategory::AudioUnsupported
        | ErrorCategory::Timeout
        | ErrorCategory::CoreCrashed
        | ErrorCategory::InferenceFailed
        | ErrorCategory::Internal => true,
        ErrorCategory::Aborted
        | ErrorCategory::AudioUnreadable
        | ErrorCategory::AudioCorrupt
        | ErrorCategory::DecoderFailed => false,
        // `ErrorCategory` is `non_exhaustive`: a category added later is decided by its group.
        other => matches!(other.group(), ErrorGroup::NativeCore | ErrorGroup::Model),
    }
}

/// The categories the same call may succeed on if the caller simply tries again later, in this
/// order. Everything else repeats itself: the request, the bytes or the installation have to
/// change first. `timeout` is retryable with a longer limit or a smaller model, not unchanged.
pub fn retryable_categories() -> &'static [ErrorCategory] {
    &[
        ErrorCategory::Timeout,
        ErrorCategory::InferenceFailed,
        ErrorCategory::Internal,
        ErrorCategory::CoreCrashed,
    ]
}

/// The status of the `laravel::Error` (what the framework would answer if it reached a response).
/// `ProviderError::status` stays `None`: that field is for a status a provider sent.
fn status_for(category: ErrorCategory) -> u16 {
    match category {
        ErrorCategory::Timeout => 504,
        ErrorCategory::Aborted => 499,
        _ if category_fails_over(category) && category != ErrorCategory::AudioUnsupported => 503,
        _ => match category.group() {
            ErrorGroup::Usage | ErrorGroup::Audio => 422,
            _ => 500,
        },
    }
}

/// Make the framework error for a language package error: a [`ProviderError`] named `whisper`,
/// `failoverable` as [`category_fails_over`] says, with the category's wire name as its `code`.
pub fn failure(error: &Error) -> laravel::Error {
    let category = error.category();
    let provider = ProviderError::new(
        PROVIDER,
        None,
        format!("{}: {}", category.code(), error.message()),
        category_fails_over(category),
    )
    .with_code(category.code());
    laravel::Error::new(status_for(category), provider)
}

/// The category of an error [`failure`] made, if it is one of ours.
pub fn category(error: &laravel::Error) -> Option<ErrorCategory> {
    let provider = error.downcast_ref::<ProviderError>()?;
    if provider.provider != PROVIDER {
        return None;
    }
    ErrorCategory::from_code(provider.code.as_deref()?)
}

/// Whether the caller may try the same call again later (see [`retryable_categories`]). `false`
/// for an error that is not ours.
pub fn is_retryable(error: &laravel::Error) -> bool {
    category(error).is_some_and(|c| retryable_categories().contains(&c))
}

/// Whether a framework error says another provider should be tried.
///
/// The framework's own rule for its public types (`RateLimited`, `Overloaded`,
/// `InsufficientCredits`, a `ProviderError` that is `failoverable`) and, on top of it, a connection
/// failure of its HTTP client (`http::client::Error::Connection`: a timeout, a refused connection),
/// which the framework's `is_failoverable` should treat the same way but, in 0.5.0, does not.
pub fn fails_over(error: &laravel::Error) -> bool {
    if error.is::<RateLimited>() || error.is::<Overloaded>() || error.is::<InsufficientCredits>() {
        return true;
    }
    if let Some(provider) = error.downcast_ref::<ProviderError>() {
        return provider.failoverable;
    }
    matches!(
        error.downcast_ref::<laravel::http::client::Error>(),
        Some(laravel::http::client::Error::Connection(_))
    )
}

/// The caller-side failover: the result as it is, unless it is an error that [`fails_over`], and
/// then whatever `next` makes of it. The framework runs this loop itself for the providers it
/// knows; Whisper is outside it, so a caller chains it here, in either direction (an example is in
/// the crate documentation).
pub async fn on_failover<T, F, Fut>(result: laravel::Result<T>, next: F) -> laravel::Result<T>
where
    F: FnOnce(laravel::Error) -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    match result {
        Err(error) if fails_over(&error) => next(error).await,
        other => other,
    }
}
