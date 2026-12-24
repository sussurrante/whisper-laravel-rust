//! The per-call helper in a minimal Laravel Rust application, with the real Native core.
//!
//! These need the `tiny` model and `jfk.wav` in the tooling's cache (`cargo xtask core fetch
//! --model tiny`), so they are `#[ignore]`d like the language package's model-backed tests; CI runs
//! them with `--include-ignored`. The model is loaded by path: the tooling's flat cache is not a
//! model cache root.
use std::path::PathBuf;
use std::time::Duration;

use laravel::Application;
use laravel::ai::{self, Attachment, ProviderError, TranscriptionResponse};
use sussurrante_whisper::ErrorCategory;
use sussurrante_whisper_laravel_rust::{Whisper, category, fails_over, is_retryable, on_failover};

fn cache() -> PathBuf {
    match std::env::var_os("SUSSURRANTE_WHISPER_CACHE_DIR") {
        Some(c) => c.into(),
        None => PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cache/sussurrante-whisper"),
    }
}
fn tiny() -> String {
    cache()
        .join("models/ggml-tiny.bin")
        .to_str()
        .unwrap()
        .to_owned()
}
fn jfk() -> PathBuf {
    cache().join("fixtures/jfk.wav")
}
fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}
fn whisper() -> Whisper {
    Whisper::new().default_model(tiny())
}
fn said(text: &str) -> bool {
    text.to_lowercase()
        .contains("ask not what your country can do for you")
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn a_path_attachment_is_transcribed_into_the_frameworks_response() {
    app()
        .scope(async || {
            let response = whisper()
                .transcribe(Attachment::from_path(jfk()))
                .await
                .unwrap();
            // Exhaustive on purpose: the day the framework's response gains a language, this stops
            // compiling, which is the cue to carry it (docs/upstream.md).
            let TranscriptionResponse {
                text,
                segments,
                usage,
                provider,
                model,
            } = response;
            assert!(said(&text), "{text}");
            assert_eq!(provider, "whisper");
            assert_eq!(model, tiny());
            assert!(!segments.is_empty());
            assert!(
                segments
                    .iter()
                    .all(|s| s.speaker.is_empty() && s.end_seconds > s.start_seconds)
            );
            let seconds = usage.audio_seconds.expect("the audio duration");
            assert!((10.0..12.0).contains(&seconds), "{seconds}");
        })
        .await;
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn bytes_and_a_stored_file_give_the_same_text_and_the_model_stays_loaded() {
    app()
        .scope(async || {
            let whisper = whisper();
            let bytes = std::fs::read(jfk()).unwrap();
            let from_bytes = whisper
                .transcribe(Attachment::from_bytes(&bytes, "audio/wav"))
                .language("en")
                .threads(2)
                .await
                .unwrap();
            assert!(said(&from_bytes.text));

            let disk = laravel::storage::fake("local").unwrap();
            disk.put("talks/jfk.wav", bytes.clone()).await.unwrap();
            let stored = whisper
                .transcribe(Attachment::from_storage_disk("local", "talks/jfk.wav"))
                .language("auto")
                .await
                .unwrap();
            assert_eq!(stored.text, from_bytes.text);
        })
        .await;
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn two_calls_at_once_share_one_model_and_both_finish() {
    app()
        .scope(async || {
            let whisper = whisper();
            let (a, b) = tokio::join!(
                whisper
                    .transcribe(Attachment::from_path(jfk()))
                    .into_future(),
                whisper
                    .transcribe(Attachment::from_path(jfk()))
                    .into_future()
            );
            assert!(said(&a.unwrap().text) && said(&b.unwrap().text));
        })
        .await;
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn the_helpers_own_timeout_ends_the_run_with_a_typed_failoverable_error() {
    app()
        .scope(async || {
            let error = whisper()
                .transcribe(Attachment::from_path(jfk()))
                .timeout(Duration::from_millis(1))
                .await
                .unwrap_err();
            assert_eq!(category(&error), Some(ErrorCategory::Timeout));
            assert!(fails_over(&error) && is_retryable(&error));
            assert_eq!(error.status().as_u16(), 504);

            // A timeout leaves the Loaded model usable.
            let again = whisper()
                .transcribe(Attachment::from_path(jfk()))
                .await
                .unwrap();
            assert!(said(&again.text));
        })
        .await;
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn a_framework_timeout_around_the_helper_stops_the_wait_not_the_run() {
    app()
        .scope(async || {
            let whisper = whisper();
            let call = whisper.transcribe(Attachment::from_path(jfk()));
            let waited = laravel::task::timeout(Duration::from_millis(1), call).await;
            assert!(waited.is_err(), "the caller's wait expired");
            // The engine was not stopped, and the next call waits for the model and succeeds.
            let next = whisper
                .transcribe(Attachment::from_path(jfk()))
                .await
                .unwrap();
            assert!(said(&next.text));
        })
        .await;
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn a_usage_error_and_corrupt_audio_do_not_fail_over() {
    app()
        .scope(async || {
            let whisper = whisper();
            let bad_threads = whisper
                .transcribe(Attachment::from_path(jfk()))
                .threads(0)
                .await
                .unwrap_err();
            assert_eq!(category(&bad_threads), Some(ErrorCategory::InvalidOptions));
            assert!(!fails_over(&bad_threads) && !is_retryable(&bad_threads));
            assert_eq!(bad_threads.status().as_u16(), 422);

            let not_audio = whisper
                .transcribe(Attachment::from_bytes(
                    b"RIFF....WAVEjunk junk junk",
                    "audio/wav",
                ))
                .await
                .unwrap_err();
            assert_eq!(category(&not_audio), Some(ErrorCategory::AudioCorrupt));
            assert!(!fails_over(&not_audio), "{not_audio:?}");

            let missing = whisper
                .transcribe(Attachment::from_path("/no/such/file.wav"))
                .await
                .unwrap_err();
            assert_eq!(category(&missing), Some(ErrorCategory::AudioUnreadable));
            assert!(!fails_over(&missing));

            let remote = whisper
                .transcribe(Attachment::from_url(
                    "https://example.invalid/a.wav",
                    "audio/wav",
                ))
                .await
                .unwrap_err();
            assert_eq!(category(&remote), Some(ErrorCategory::InvalidOptions));
            assert!(!fails_over(&remote));
        })
        .await;
}

fn failing_provider(failoverable: bool) -> ProviderError {
    ProviderError::new(
        "primary",
        Some(if failoverable { 503 } else { 400 }),
        "primary says no",
        failoverable,
    )
}

#[tokio::test]
#[ignore = "needs the tiny model and jfk.wav: cargo xtask core fetch --model tiny"]
async fn a_failing_framework_provider_fails_over_to_whisper_and_a_usage_error_does_not() {
    app()
        .scope(async || {
            let whisper = whisper();
            let audio = Attachment::from_path(jfk());

            let fake = ai::fake_transcriptions()
                .reply_with(|_| Err(laravel::Error::new(503, failing_provider(true))));
            let first = ai::transcribe(audio.clone()).await;
            let response = on_failover(first, |_| whisper.transcribe(audio.clone()).into_future())
                .await
                .unwrap();
            assert_eq!(response.provider, "whisper");
            assert!(said(&response.text));
            fake.assert_generated_times(1);
            drop(fake);

            let _fake = ai::fake_transcriptions()
                .reply_with(|_| Err(laravel::Error::new(400, failing_provider(false))));
            let first = ai::transcribe(audio.clone()).await;
            let stopped =
                on_failover(first, |_| whisper.transcribe(audio.clone()).into_future()).await;
            assert_eq!(
                stopped
                    .unwrap_err()
                    .downcast_ref::<ProviderError>()
                    .unwrap()
                    .provider,
                "primary"
            );
        })
        .await;
}

#[tokio::test]
async fn whisper_failing_over_goes_on_to_the_frameworks_next_provider() {
    app()
        .scope(async || {
            // A model that is not there: model_missing, which fails over. No engine call is made.
            let whisper = Whisper::new().default_model("/no/such/model.bin");
            let audio = Attachment::from_bytes(b"not read", "audio/wav");
            let fake = ai::fake_transcriptions().reply("from the next provider");

            let first = whisper.transcribe(audio.clone()).await;
            assert_eq!(
                category(first.as_ref().unwrap_err()),
                Some(ErrorCategory::ModelMissing)
            );
            let response = on_failover(first, |_| {
                ai::transcribe(audio.clone())
                    .provider("openai")
                    .into_future()
            })
            .await
            .unwrap();
            assert_eq!(response.text, "from the next provider");
            fake.assert_generated_times(1);
        })
        .await;
}

#[tokio::test]
async fn the_helper_is_outside_the_frameworks_fake() {
    app()
        .scope(async || {
            let fake = ai::fake_transcriptions().prevent_stray_transcriptions();
            let missing = Whisper::new().default_model("/no/such/model.bin");
            // The helper ran (and failed on its own terms); the fake saw nothing.
            let error = missing
                .transcribe(Attachment::from_bytes(b"x", "audio/wav"))
                .await
                .unwrap_err();
            assert_eq!(category(&error), Some(ErrorCategory::ModelMissing));
            fake.assert_nothing_generated();
        })
        .await;
}
