//! Local Whisper for `laravel-rust`'s AI SDK: the Laravel Rust provider of the Sussurrante Whisper SDK.
//!
//! `laravel-rust` 0.5.0 gives a package no way to register a transcription provider (the trait is
//! crate-private), so this is a **per-call helper**: [`Whisper::transcribe`] runs the Native core
//! in-process, through the Rust language package, and answers with the framework's own
//! [`TranscriptionResponse`](laravel::ai::TranscriptionResponse). There is no server and no HTTP call.
//!
//! ```no_run
//! use laravel::ai::{self, Attachment};
//! use sussurrante_whisper_laravel_rust::{Whisper, on_failover};
//! use std::time::Duration;
//!
//! # async fn example() -> laravel::Result<()> {
//! let whisper = Whisper::new().default_model("base");
//! let audio = Attachment::from_storage("recordings/meeting.mp3");
//!
//! // Whisper alone, with a limit of its own:
//! let response = whisper.transcribe(audio.clone()).language("en").timeout(Duration::from_secs(120)).await?;
//! println!("{response}");
//!
//! // Whisper after a hosted provider, or the other way round: the failover is the caller's.
//! let hosted = ai::transcribe(audio.clone()).provider("openai").await;
//! let response = on_failover(hosted, |_| whisper.transcribe(audio).into_future()).await?;
//! # Ok(()) }
//! ```
//!
//! # What it sits outside of
//!
//! The helper is not a provider the framework knows. It does not take part in `provider("whisper")`,
//! `AI_TRANSCRIPTION_PROVIDER` or a failover list (use [`on_failover`] to chain it), it is invisible
//! to `ai::fake_transcriptions` (it runs the real core), and it fires none of the
//! `GeneratingTranscription`, `TranscriptionGenerated` and `TranscriptionFailed` events.
//!
//! # What is lost
//!
//! The framework's response has no field for the language, the detected language or its probability,
//! so they are dropped; segments carry no speaker. Use the language package
//! ([`Whisper::language_package`]) when you need them.
//!
//! # Timeouts, abort and errors
//!
//! The framework's own transcription timeout (30 s, never enforced) is not read; the helper takes
//! [`PendingTranscription::timeout`], which the Native core enforces, and an expired limit is the
//! typed error `timeout`. Dropping the future (a request abort, `laravel::task::timeout`) stops the
//! wait, not the run. Every failure is a [`ProviderError`](laravel::ai::ProviderError) named
//! `whisper` whose `failoverable` flag, status and `code` (the category) [`failure`] sets as
//! ADR 0009 says: [`category`], [`fails_over`] and [`is_retryable`] read them back.
mod audio;
mod errors;
mod transcribe;

pub use errors::{
    PROVIDER, category, category_fails_over, fails_over, failure, is_retryable, on_failover,
    retryable_categories,
};
pub use transcribe::{PendingTranscription, Whisper};
