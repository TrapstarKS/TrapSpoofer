use super::{emit_spoofer_log, format_wait_seconds, CreatedAsset};
use crate::commands::spoofer::{
    emit_transfer_update, publish_limit::POLL, set_rate_limit, upload_auth::UploadAuth,
    wait_rate_limit, RateLimitBucket, TransferUpdate,
};
use reqwest::StatusCode;
use serde_json::Value;
use std::time::Duration;
use tauri::AppHandle;
use tokio::time::{sleep, timeout_at, Instant};

const POLL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TRANSIENT_RETRIES: u32 = 4;
const TIMEOUT_MESSAGE: &str = "Asset processing timed out. Roblox may still be processing this upload. Check Creator Hub before uploading it again.";

#[derive(Debug, PartialEq)]
enum Poll {
    Complete(CreatedAsset),
    Pending,
    Retry(String),
}

async fn read_poll(response: reqwest::Response, auth: &UploadAuth) -> Result<Poll, String> {
    let status = response.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(auth.authorization_error(status.as_u16()));
    }
    if matches!(status, StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS)
        || status.is_server_error()
    {
        return Ok(Poll::Retry(format!("Operation poll returned HTTP {status}.")));
    }
    if !status.is_success() {
        return Err(format!("Operation poll returned HTTP {status}."));
    }
    let Ok(body) = response.bytes().await else {
        return Ok(Poll::Retry("Could not read the operation status.".into()));
    };
    if status == StatusCode::ACCEPTED && body.is_empty() {
        return Ok(Poll::Pending);
    }
    let Ok(operation) = serde_json::from_slice::<Value>(&body) else {
        return Ok(Poll::Retry("Roblox returned invalid operation data.".into()));
    };
    let result = operation.get("response");
    let error = operation
        .get("error")
        .filter(|error| !error.is_null())
        .or_else(|| result?.get("error").filter(|error| !error.is_null()));
    if let Some(error) = error {
        let msg = crate::utils::extract_human_error(error, None);
        return Err(format!("Roblox asset processing failed: {msg}"));
    }
    let done = operation.get("done").and_then(Value::as_bool);
    if done == Some(false) {
        return Ok(Poll::Pending);
    }
    if let Some(asset) = result.and_then(CreatedAsset::from_response) {
        return Ok(Poll::Complete(asset));
    }
    if done == Some(true) {
        return Err("Roblox completed asset processing, but did not return a new asset ID.".into());
    }
    if ["path", "operationId"].iter().any(|key| {
        operation.get(key).and_then(Value::as_str).is_some_and(|value| !value.is_empty())
    }) {
        return Ok(Poll::Pending);
    }
    Ok(Poll::Retry("Roblox returned an unrecognized operation status.".into()))
}

fn next_delay(
    failures: &mut u32,
    failure: Option<String>,
    elapsed: Duration,
    interval_ms: Option<u32>,
    retry_after: Option<Duration>,
) -> Result<Duration, String> {
    let delay = if let Some(message) = failure {
        if *failures >= MAX_TRANSIENT_RETRIES {
            return Err(format!("{message} Check Creator Hub before uploading again."));
        }
        let delay = retry_after.unwrap_or_else(|| Duration::from_millis(500 << *failures));
        *failures += 1;
        delay
    } else {
        *failures = 0;
        // Keep the configured cadence for quick jobs and ease off on long operations.
        let floor = match elapsed.as_secs() {
            0..=4 => 100,
            5..=29 => 500,
            _ => 1500,
        };
        let interval = u64::from(interval_ms.unwrap_or(250).clamp(floor, 2000));
        Duration::from_millis(interval).max(retry_after.unwrap_or_default())
    };
    if delay >= POLL_TIMEOUT.saturating_sub(elapsed) {
        return Err(if retry_after.is_some() {
            "Roblox requested a wait longer than the remaining polling time. Check Creator Hub before uploading again.".into()
        } else {
            TIMEOUT_MESSAGE.into()
        });
    }
    Ok(delay)
}

pub(crate) async fn poll_roblox_operation(
    app: &AppHandle,
    client: &reqwest::Client,
    operation_path: &str,
    auth: &UploadAuth,
    transfer_id: &str,
    name: &str,
    original_asset_id: Option<&str>,
    poll_interval_ms: Option<u32>,
    initial_retry_after_ms: Option<u64>,
) -> Result<CreatedAsset, String> {
    let url = auth.operation_url(operation_path)?;
    let start = Instant::now();
    let deadline = start + POLL_TIMEOUT;
    // Cover quota waits, shared cooldowns, requests and response bodies with
    // the same deadline. Retries only repeat the status GET, never the upload.
    timeout_at(deadline, async {
        let mut failures = 0;
        // Give newly submitted operations one interval before spending a
        // limited API-key request. A server hint overlaps that interval.
        let api_key = matches!(auth, UploadAuth::ApiKey(_));
        if api_key || initial_retry_after_ms.is_some() {
            let delay = next_delay(
                &mut failures,
                None,
                Duration::ZERO,
                poll_interval_ms,
                initial_retry_after_ms.map(Duration::from_millis),
            )?;
            sleep(delay).await;
        }
        loop {
            wait_rate_limit(RateLimitBucket::OperationPoll).await;
            let permit = POLL.acquire().await;

            let mut retry_after = None;
            let mut limited = false;
            let request = auth.apply(client.get(&url)).timeout(Duration::from_secs(15));
            let result = match request.send().await {
                Ok(response) => {
                    permit.observe(response.headers());
                    limited = response.status() == StatusCode::TOO_MANY_REQUESTS;
                    retry_after = crate::utils::extract_retry_after(&response, Some(failures))
                        .map(Duration::from_millis);
                    let exhausted = response
                        .headers()
                        .get("x-ratelimit-remaining")
                        .and_then(|v| v.to_str().ok()?.trim().parse::<i64>().ok())
                        .is_some_and(|remaining| remaining <= 0);
                    if let Some(wait) = retry_after.filter(|_| limited || exhausted) {
                        let wait = if limited {
                            permit.throttled_for(wait)
                        } else {
                            permit.pause(wait);
                            wait
                        };
                        set_rate_limit(RateLimitBucket::OperationPoll, wait);
                    }
                    read_poll(response, auth).await?
                }
                Err(error) if error.is_builder() => {
                    return Err("Could not build the operation status request.".into());
                }
                Err(error) => {
                    Poll::Retry(format!("Operation poll failed: {}.", error.without_url()))
                }
            };

            if !matches!(result, Poll::Retry(_)) {
                permit.succeeded();
            }
            drop(permit);
            let failure = match result {
                Poll::Complete(asset) => return Ok(asset),
                Poll::Pending => None,
                Poll::Retry(message) => Some(message),
            };
            let delay =
                next_delay(&mut failures, failure, start.elapsed(), poll_interval_ms, retry_after)?;

            if limited && failures == 1 {
                let message = format!(
                    "Roblox rate limited operation polling for {name}. Checking again in {}.",
                    format_wait_seconds(delay.as_millis() as u64)
                );
                emit_spoofer_log(app, "warn", &message);
                emit_transfer_update(
                    app,
                    TransferUpdate {
                        id: transfer_id.to_string(),
                        name: Some(name.to_string()),
                        status: Some("rate_limited".into()),
                        direction: Some("upload".into()),
                        progress: None,
                        error: Some(message),
                        original_asset_id: original_asset_id.map(str::to_string),
                        size: None,
                        new_asset_id: None,
                    },
                );
            }
            // The shared bucket already schedules a 429 retry.
            if !limited || retry_after.is_none() {
                sleep(delay).await;
            }
        }
    })
    .await
    .map_err(|_| TIMEOUT_MESSAGE.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn poll(status: u16, body: &'static str) -> Result<Poll, String> {
        let response = axum::http::Response::builder().status(status).body(body).expect("response");
        read_poll(response.into(), &UploadAuth::ApiKey(String::new())).await
    }

    #[tokio::test]
    async fn distinguishes_pending_operations_and_valid_receipts() {
        assert_eq!(poll(202, "").await, Ok(Poll::Pending));
        assert_eq!(poll(200, r#"{"path":"operations/1"}"#).await, Ok(Poll::Pending));
        assert_eq!(poll(200, r#"{"operationId":"1"}"#).await, Ok(Poll::Pending));
        assert_eq!(
            poll(200, r#"{"done":false,"response":{"assetId":"1"}}"#).await,
            Ok(Poll::Pending)
        );
        for body in [r#"{"done":true,"response":{"assetId":"42"}}"#, r#"{"response":{"Id":42}}"#] {
            assert_eq!(
                poll(200, body).await,
                Ok(Poll::Complete(CreatedAsset { id: "42".into(), moderation: None }))
            );
        }
    }

    #[tokio::test]
    async fn polling_returns_moderation_only_with_a_confirmed_asset() {
        use super::super::FinalModeration;
        assert_eq!(
            poll(200, r#"{"done":false,"response":{"assetId":"42","moderationResult":{"moderationState":"Approved"}}}"#).await,
            Ok(Poll::Pending)
        );
        assert_eq!(
            poll(200, r#"{"done":true,"response":{"assetId":"42","moderationResult":{"moderationState":"MODERATION_STATE_APPROVED"}}}"#).await,
            Ok(Poll::Complete(CreatedAsset {
                id: "42".into(),
                moderation: Some(FinalModeration::Approved)
            }))
        );
        assert_eq!(
            poll(200, r#"{"done":true,"response":{"assetId":"42","moderationResult":{"moderationState":"Reviewing"}}}"#).await,
            Ok(Poll::Complete(CreatedAsset { id: "42".into(), moderation: None }))
        );
    }

    #[tokio::test]
    async fn retries_temporary_failures_only() {
        for status in [408, 429, 500, 502, 503, 504] {
            assert!(matches!(poll(status, "").await, Ok(Poll::Retry(_))));
        }
        for body in ["", "<html>", "{}", "{"] {
            assert!(matches!(poll(200, body).await, Ok(Poll::Retry(_))));
        }
        for status in [400, 401, 403, 404] {
            assert!(poll(status, "").await.is_err());
        }
        assert!(poll(200, r#"{"done":true}"#).await.is_err());
        for body in [
            r#"{"done":true,"response":{"assetId":"0"}}"#,
            r#"{"done":true,"response":{"assetId":"bad"}}"#,
        ] {
            assert!(poll(200, body).await.is_err());
        }
        for body in [
            r#"{"error":{"message":"Rejected"}}"#,
            r#"{"done":true,"response":{"assetId":42,"error":{"message":"Rejected"}}}"#,
        ] {
            assert!(poll(200, body).await.expect_err("processing error").contains("Rejected"));
        }
    }

    #[test]
    fn pending_checks_use_configured_interval_then_slow_down() {
        let mut failures = 2;
        let mut interval =
            |ms, secs| next_delay(&mut failures, None, Duration::from_secs(secs), ms, None);
        assert_eq!(interval(Some(1), 0), Ok(Duration::from_millis(100)));
        assert_eq!(interval(None, 0), Ok(Duration::from_millis(250)));
        assert_eq!(interval(Some(410), 1), Ok(Duration::from_millis(410)));
        assert_eq!(interval(Some(3000), 2), Ok(Duration::from_secs(2)));
        assert_eq!(interval(None, 5), Ok(Duration::from_millis(500)));
        assert_eq!(interval(None, 30), Ok(Duration::from_millis(1500)));
        assert!(interval(None, 119).is_err());
        assert_eq!(failures, 0);
    }

    #[test]
    fn retries_back_off_and_are_bounded() {
        let mut failures = 0;
        let mut retry =
            || next_delay(&mut failures, Some("busy".into()), Duration::ZERO, None, None);
        for ms in [500, 1000, 2000, 4000] {
            assert_eq!(retry(), Ok(Duration::from_millis(ms)));
        }
        assert!(retry().expect_err("retry cap").contains("busy"));
    }

    #[test]
    fn server_delay_is_not_added_to_normal_interval_or_cut_short() {
        let mut failures = 0;
        let hint = Some(Duration::from_secs(3));
        for error in [None, Some("busy".into())] {
            let delay = next_delay(&mut failures, error, Duration::ZERO, Some(250), hint);
            assert_eq!(delay, Ok(Duration::from_secs(3)));
        }
        let error = next_delay(&mut failures, None, Duration::from_secs(118), None, hint);
        assert!(error.expect_err("delay exceeds budget").contains("Creator Hub"));
    }
}
