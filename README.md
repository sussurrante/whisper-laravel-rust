# Whisper for laravel-rust

Local Whisper transcription for the AI SDK of [`laravel-rust`](https://crates.io/crates/laravel-rust) (its `ai` feature), over the [Rust language package](https://github.com/sussurrante/whisper/blob/main/rust/README.md). The Native core runs inside your application's process: no service, no HTTP call, no API key, and nothing leaves the machine.

**Status: nothing is released.** The crate is not published, its name (`sussurrante-whisper-laravel-rust`) is provisional, and its version is `0.x` on its own until `laravel-rust` is 1.0 or documents an extension point. It needs Rust 1.99 and edition 2024, the floor of `laravel-rust` 0.5.0.

## Why a helper and not a provider

`laravel-rust` 0.5.0 gives a package no way to register a transcription provider: the trait is crate-private, `app.ai().extend(..)` takes only text providers, and a custom driver is refused for transcription ([findings](https://github.com/sussurrante/whisper/blob/main/docs/planning/research/laravel-rust-transcription-extension-point.md)). So `provider("whisper")` and `AI_TRANSCRIPTION_PROVIDER=whisper` do not exist here. This crate ships a **per-call helper** that runs Whisper in-process and builds the framework's own `TranscriptionResponse`. It sits outside the framework's failover, fakes and events:

- **Failover is the caller's.** The framework's loop never sees the helper. `on_failover(result, next)` runs `next` only if `result` is an error that fails over (`fails_over`), in either direction: after a hosted provider fails, or after Whisper does.
- **`ai::fake_transcriptions` does not see it.** The helper runs the real Native core, in tests too. Keep calls to it behind your own seam when a test must not run the engine.
- **No events.** `GeneratingTranscription`, `TranscriptionGenerated` and `TranscriptionFailed` are not fired.

When `laravel-rust` exposes the trait, this becomes a provider and the helper goes.

## Use

```toml
[dependencies]
laravel-rust = { version = "0.5", default-features = false, features = ["ai"] }
sussurrante-whisper-laravel-rust = "0.0"   # not published yet: use a path or git dependency
```

```rust
use std::time::Duration;
use laravel::ai::{self, Attachment};
use sussurrante_whisper_laravel_rust::{Whisper, category, on_failover};

async fn transcribe(whisper: &Whisper) -> laravel::Result<String> {
    let audio = Attachment::from_storage("recordings/meeting.mp3");

    // Whisper alone, with a limit of its own.
    let response = whisper
        .transcribe(audio.clone())
        .model("base")
        .language("en")
        .timeout(Duration::from_secs(120))
        .await?;
    println!("{} ({} s)", response.text, response.usage.audio_seconds.unwrap_or(0.0));

    // A hosted provider first, Whisper if it fails over.
    let hosted = ai::transcribe(audio.clone()).provider("openai").await;
    let response = on_failover(hosted, |_| whisper.transcribe(audio).into_future()).await?;
    Ok(response.text)
}
```

Await it inside the application's scope (a request, a queue job): the framework's `task::spawn_blocking` panics outside it. `Whisper` is `Clone`; clones share the Loaded models, which stay in memory between calls, and calls on one model run one at a time. Models are a registry ID (`base`, resolved through the model cache the language package and the PHP SDK share, never downloaded by a call) or a path. `Whisper::default_model`, `.model`, `.language` (`"auto"` or unset detects it), `.prompt`, `.threads` and `.timeout` are the settings; `Whisper::from(sussurrante_whisper::Whisper::builder()...build())` sets the cache root, the external decoder, threads and a default timeout. The `download` feature enables `whisper.language_package().models().download(..)`.

Audio: a path (resolved against the application's base path), a stored file (read in place on a local disk, else read whole into memory), an uploaded file, or base64 bytes. A **remote URL is refused** (`invalid_options`): the helper makes no network call, so download it first.

## What is lost

The framework's response has no field for the **language, the detected language or its probability**, so they are dropped, and its segments carry no speaker (empty). `diarize` does not exist on the helper: Whisper does not diarize. A caller that needs the language calls the language package (`whisper.language_package()`), whose `Transcript` has them.

## Timeout and abort

The framework passes a fixed 30 s that nothing enforces and that cannot be told from "not set", so the helper does not read it: set `.timeout(Duration)` here (not set: the language package's `WhisperBuilder::timeout`, else none). The Native core enforces it and ends the run at its next poll, at worst one encoder pass later; a model load cannot be interrupted. An expired limit is the typed error `timeout`, which fails over. **Dropping the future does not stop the run**: a request abort or `laravel::task::timeout` ends the wait, and the engine goes on until the core's own limit or its end (the next call on that model waits for it). The abort hook of the language package is not wired yet ([#61](https://github.com/sussurrante/whisper/issues/61)); until then the category `aborted` is mapped but not produced.

## Errors

Every failure is a `laravel::Error` holding a `ProviderError` named `whisper`: `failoverable` says whether another provider should be tried, `code` is the category, `status` is below. `category(&error)` returns the `ErrorCategory`, `fails_over(&error)` is the rule `on_failover` uses (the framework's `RateLimited`, `Overloaded`, `InsufficientCredits` and `ProviderError`, plus a connection failure of its HTTP client, which 0.5.0's own check misses), and `is_retryable(&error)` says whether the same call may succeed if tried again.

- **Fails over**: the error is about this provider's environment or abilities (the Native core and model groups, `audio_unsupported`, `timeout`, `core_crashed`, `inference_failed`, `internal`). A hosted provider may succeed.
- **Retryable**: trying the same call again, later, may work: `timeout` (with a longer limit, a smaller model or fewer competing calls), `inference_failed`, `internal` and `core_crashed`. Everything else repeats itself until the request, the audio, the model or the installation changes. Retry with a limit on the attempts.

| Category | Group | Fails over | Retryable | Status |
|---|---|---|---|---|
| `invalid_options` | usage | no | no | 422 |
| `unknown_model` | usage | no | no | 422 |
| `audio_unreadable` | audio | no | no | 422 |
| `audio_unsupported` | audio | yes | no | 422 |
| `audio_corrupt` | audio | no | no | 422 |
| `decoder_failed` | audio | no | no | 422 |
| `model_missing` | model | yes | no | 503 |
| `model_corrupt` | model | yes | no | 503 |
| `model_format_unsupported` | model | yes | no | 503 |
| `model_load_failed` | model | yes | no | 503 |
| `download_failed` | model_management | no | no | 500 |
| `verification_failed` | model_management | no | no | 500 |
| `insufficient_disk_space` | model_management | no | no | 500 |
| `offline` | model_management | no | no | 500 |
| `cache_unusable` | model_management | no | no | 500 |
| `core_not_installed` | native_core | yes | no | 503 |
| `core_verification_failed` | native_core | yes | no | 503 |
| `core_version_mismatch` | native_core | yes | no | 503 |
| `platform_unsupported` | native_core | yes | no | 503 |
| `cpu_unsupported` | native_core | yes | no | 503 |
| `adapter_unavailable` | native_core | yes | no | 503 |
| `aborted` | run_outcome | no | no | 499 |
| `timeout` | run_outcome | yes | yes | 504 |
| `inference_failed` | run_outcome | yes | yes | 503 |
| `core_crashed` | run_outcome | yes | yes | 503 |
| `internal` | run_outcome | yes | yes | 503 |

The model-management categories (downloads) are not produced by a call, because loading never downloads. `core_not_installed`, `core_verification_failed`, `adapter_unavailable`, `core_crashed` and `platform_unsupported` are never produced by the Rust language package, which compiles the core in; they are in the table so that the names match the specification. A category added to the specification later is decided by its group.

## Tested versions

CI runs the lowest `laravel-rust` (0.5.0, on Rust 1.99.0) and the latest release the `0.5` requirement allows (on the newest stable Rust), on Linux x86-64; the latest also on Linux arm64 and macOS arm64. Today both are 0.5.0. A `laravel-rust` version CI did not run is unverified. The targets and floors are in the [support matrix](https://github.com/sussurrante/whisper/blob/main/docs/support-matrix.md).
