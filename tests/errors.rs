//! The mapping of the specification's 26 error categories onto the framework's errors (ADR 0009).
//! The categories come from `spec/errors.json`, so a new one fails here until it is decided.
use laravel::ai::{Overloaded, ProviderError, RateLimited};
use sussurrante_whisper::{Error, ErrorCategory};
use sussurrante_whisper_laravel_rust::{
    category, fails_over, failure, is_retryable, on_failover, retryable_categories,
};

fn spec() -> Vec<(ErrorCategory, String)> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../spec/errors.json");
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    spec["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let code = c["code"].as_str().unwrap();
            (
                ErrorCategory::from_code(code).unwrap_or_else(|| panic!("{code}")),
                code.to_owned(),
            )
        })
        .collect()
}

/// ADR 0009, as the PHP provider's `Failover` has it, written out once more here on purpose.
const FAILS_OVER: &[&str] = &[
    // Native core group
    "core_not_installed",
    "core_verification_failed",
    "core_version_mismatch",
    "platform_unsupported",
    "cpu_unsupported",
    "adapter_unavailable",
    // Model group
    "model_missing",
    "model_corrupt",
    "model_format_unsupported",
    "model_load_failed",
    // Run outcomes and audio
    "audio_unsupported",
    "timeout",
    "core_crashed",
    "inference_failed",
    "internal",
];

#[test]
fn each_of_the_26_categories_fails_over_or_not_as_adr_0009_says() {
    let categories = spec();
    assert_eq!(categories.len(), 26);
    for (kind, code) in categories {
        let error = failure(&Error::new(kind, "boom"));
        assert_eq!(
            fails_over(&error),
            FAILS_OVER.contains(&code.as_str()),
            "{code}"
        );
        let provider = error
            .downcast_ref::<ProviderError>()
            .expect("a ProviderError");
        assert_eq!(
            provider.failoverable,
            FAILS_OVER.contains(&code.as_str()),
            "{code}"
        );
        assert_eq!(provider.provider, "whisper");
        assert_eq!(provider.code.as_deref(), Some(code.as_str()));
        assert!(provider.message.contains("boom"), "{code}");
        assert_eq!(category(&error), Some(kind), "{code}");
    }
}

#[test]
fn the_status_says_what_kind_of_failure_it_is() {
    let status = |c| failure(&Error::new(c, "x")).status().as_u16();
    assert_eq!(status(ErrorCategory::Timeout), 504);
    assert_eq!(status(ErrorCategory::ModelMissing), 503);
    assert_eq!(status(ErrorCategory::InferenceFailed), 503);
    assert_eq!(status(ErrorCategory::InvalidOptions), 422);
    assert_eq!(status(ErrorCategory::AudioCorrupt), 422);
    assert_eq!(status(ErrorCategory::Aborted), 499);
    assert_eq!(status(ErrorCategory::DownloadFailed), 500);
}

#[test]
fn which_categories_a_caller_may_retry_is_a_short_list_that_never_includes_a_usage_error() {
    let retryable: Vec<&str> = retryable_categories().iter().map(|c| c.code()).collect();
    assert_eq!(
        retryable,
        ["timeout", "inference_failed", "internal", "core_crashed"]
    );
    assert!(is_retryable(&failure(&Error::new(
        ErrorCategory::Timeout,
        "x"
    ))));
    assert!(!is_retryable(&failure(&Error::new(
        ErrorCategory::InvalidOptions,
        "x"
    ))));
    assert!(!is_retryable(&laravel::Error::msg("not ours")));
}

#[test]
fn the_frameworks_own_failoverable_errors_fail_over_and_other_errors_do_not() {
    assert!(fails_over(&laravel::Error::new(
        429,
        RateLimited::new("p", "slow down", None)
    )));
    assert!(fails_over(&laravel::Error::new(
        503,
        Overloaded::new("p", "busy", None)
    )));
    assert!(fails_over(&laravel::Error::new(
        500,
        ProviderError::new("p", Some(500), "x", true)
    )));
    assert!(!fails_over(&laravel::Error::new(
        400,
        ProviderError::new("p", Some(400), "x", false)
    )));
    assert!(!fails_over(&laravel::Error::msg("plain")));
}

#[tokio::test]
async fn on_failover_runs_the_next_step_only_for_a_failoverable_error() {
    let ok = on_failover(Ok::<_, laravel::Error>(1), |_| async { Ok(2) }).await;
    assert_eq!(ok.unwrap(), 1);

    let next = on_failover(
        Err(failure(&Error::new(ErrorCategory::ModelMissing, "x"))),
        |e| async move {
            assert_eq!(category(&e), Some(ErrorCategory::ModelMissing));
            Ok(2)
        },
    )
    .await;
    assert_eq!(next.unwrap(), 2);

    let stopped = on_failover(
        Err(failure(&Error::new(ErrorCategory::AudioCorrupt, "x"))),
        |_| async { Ok(2) },
    )
    .await;
    assert_eq!(
        category(&stopped.unwrap_err()),
        Some(ErrorCategory::AudioCorrupt)
    );
}

#[tokio::test]
async fn a_refused_connection_of_the_frameworks_http_client_fails_over_though_the_framework_says_no()
 {
    // 0.5.0's own `is_failoverable` never sees this error (docs/upstream.md): the next step does.
    let app = laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create();
    app.scope(async || {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let refused: laravel::Error =
            laravel::http::client::get(format!("http://127.0.0.1:{port}/"))
                .await
                .unwrap_err()
                .into();
        assert!(fails_over(&refused), "{refused:?}");
    })
    .await;
}
