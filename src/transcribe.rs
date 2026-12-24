//! The per-call helper: Whisper in-process, answering with the framework's own response.
use std::collections::HashMap;
use std::future::IntoFuture;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use laravel::ai::{Attachment, TranscriptionResponse, TranscriptionSegment, TranscriptionUsage};
use sussurrante_whisper::{Error, ErrorCategory, Model, Options, Transcript};

use crate::audio::audio_of;
use crate::errors::{PROVIDER, failure};

type Models = Mutex<HashMap<String, Arc<Mutex<Model>>>>;

/// Local Whisper for `laravel-rust`'s AI SDK. Cheap to clone; clones share the Loaded models, which
/// stay in memory between calls.
#[derive(Clone, Debug, Default)]
pub struct Whisper {
    inner: sussurrante_whisper::Whisper,
    default_model: Option<String>,
    models: Arc<Models>,
}

impl From<sussurrante_whisper::Whisper> for Whisper {
    /// Use a configured language-package `Whisper` (cache root, threads, timeout, the external
    /// decoder's location). Its `default_model` is not read: see [`Whisper::default_model`].
    fn from(inner: sussurrante_whisper::Whisper) -> Self {
        Whisper {
            inner,
            default_model: None,
            models: Arc::default(),
        }
    }
}

impl Whisper {
    /// A `Whisper` with the language package's defaults (settings read from the environment).
    pub fn new() -> Self {
        Self::default()
    }

    /// The language package's `Whisper` this helper runs on: `models()` lists, verifies and (with the
    /// `download` feature) downloads models, and a call that needs the language, its probability or
    /// the Diagnostics, which the framework's response has no field for, can use it directly.
    pub fn language_package(&self) -> &sussurrante_whisper::Whisper {
        &self.inner
    }

    /// The model a call uses when it names none: a registry ID or a path. Not set: the registry's
    /// default ([`registry::DEFAULT`](sussurrante_whisper::registry::DEFAULT)). The language
    /// package's `default_model` setting is not read, so that the response can name the model.
    pub fn default_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    /// Transcribe an attachment. Must be awaited inside the application's scope (a request, a
    /// queue job, a test's `app.scope`): the framework's `task::spawn_blocking` panics outside it.
    pub fn transcribe(&self, audio: impl Into<Attachment>) -> PendingTranscription {
        PendingTranscription {
            whisper: self.clone(),
            audio: audio.into(),
            model: None,
            options: Options::new(),
        }
    }

    /// Run one call on the blocking pool: the engine is synchronous and CPU-bound.
    fn run(
        &self,
        reference: String,
        audio: sussurrante_whisper::Audio<'static>,
        options: Options,
    ) -> Result<Transcript, Error> {
        let model = {
            let mut loaded = self.models.lock().unwrap_or_else(PoisonError::into_inner);
            match loaded.get(&reference) {
                Some(model) => Arc::clone(model),
                None => {
                    let model = Arc::new(Mutex::new(self.inner.load(&reference)?));
                    loaded.insert(reference, Arc::clone(&model));
                    model
                }
            }
        };
        let mut model = model.lock().unwrap_or_else(PoisonError::into_inner);
        model.transcribe(audio, &options)
    }
}

/// One transcription, as `laravel::ai::transcribe` builds one. Await it for the framework's
/// `TranscriptionResponse`.
///
/// There is no `diarize`: Whisper does not diarize, and a method that cannot work is not offered.
#[derive(Debug)]
#[must_use = "a transcription runs when it is awaited"]
pub struct PendingTranscription {
    whisper: Whisper,
    audio: Attachment,
    model: Option<String>,
    options: Options,
}

impl PendingTranscription {
    /// A model ID of the registry, or a path to a ggml file. Not set: the helper's
    /// [`default_model`](Whisper::default_model), then the registry's default.
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// The language's engine code (`"en"`). `"auto"` or not set: detect it.
    pub fn language(mut self, language: impl Into<String>) -> Self {
        let language = language.into();
        if language != "auto" {
            self.options = self.options.language(language);
        }
        self
    }

    /// An initial prompt for the decoder.
    pub fn prompt(mut self, prompt: impl Into<String>) -> Self {
        self.options = self.options.prompt(prompt);
        self
    }

    /// The thread count, 1 to 512.
    pub fn threads(mut self, threads: u32) -> Self {
        self.options = self.options.threads(threads);
        self
    }

    /// This helper's own limit on the whole call. The framework's `timeout` is a fixed 30 s that
    /// nothing enforces and that cannot be told from "not set", so it is not read: set the limit
    /// here. Not set: the language package's (`WhisperBuilder::timeout`), else none. The Native
    /// core ends the run at its next poll after the limit, at worst one encoder pass later, and a
    /// model load cannot be interrupted. An expired limit is `timeout`, which fails over.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.options = self.options.timeout(timeout);
        self
    }
}

impl IntoFuture for PendingTranscription {
    type Output = laravel::Result<TranscriptionResponse>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let audio = audio_of(&self.audio).await.map_err(|e| failure(&e))?;
            let (whisper, options) = (self.whisper, self.options);
            let model = self
                .model
                .or_else(|| whisper.default_model.clone())
                .unwrap_or_else(|| sussurrante_whisper::registry::DEFAULT.to_owned());
            let reference = model.clone();
            // Dropping this future (a request abort, a caller's `task::timeout`) stops the wait, not
            // the run: the engine goes on until the core's own timeout or its end.
            let transcript =
                laravel::task::spawn_blocking(move || whisper.run(reference, audio, options))
                    .await
                    .map_err(|e| {
                        Error::new(
                            ErrorCategory::Internal,
                            format!("the transcription task failed: {e}"),
                        )
                    })
                    .and_then(|r| r)
                    .map_err(|e| failure(&e))?;
            Ok(response(transcript, model))
        })
    }
}

/// The framework's response from a Transcript. The language, the detected language and its
/// probability have no field there and are dropped; the Transcript has them.
fn response(transcript: Transcript, model: String) -> TranscriptionResponse {
    let seconds = |ms: u64| ms as f64 / 1000.0;
    TranscriptionResponse {
        text: transcript.text.clone(),
        segments: transcript
            .segments
            .iter()
            .map(|s| {
                TranscriptionSegment::new(
                    s.text.clone(),
                    "",
                    seconds(s.start_ms),
                    seconds(s.end_ms),
                )
            })
            .collect(),
        usage: TranscriptionUsage {
            audio_seconds: Some(seconds(transcript.duration_ms)),
            ..TranscriptionUsage::default()
        },
        provider: PROVIDER.to_owned(),
        model,
    }
}
