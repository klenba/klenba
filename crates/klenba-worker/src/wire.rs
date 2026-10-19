//! Answers between the Worker and its objects, and from the Worker to clients: a value as
//! JSON, or an [`ApiError`] as the API's `ErrorBody`, with `Retry-After` when it has one,
//! as the home server answers.

use klenba_protocol::ErrorBody;
use klenba_rules::error::{ApiError, ApiResult};
use serde::Serialize;
use serde::de::DeserializeOwned;
use worker::{Response, Result, console_error};

/// The value as JSON, or the error.
pub fn answer<T: Serialize>(result: ApiResult<T>) -> Result<Response> {
    match result {
        Ok(value) => Response::from_json(&value),
        Err(e) => error(e),
    }
}

pub fn error(e: ApiError) -> Result<Response> {
    let status = e.code.http_status();
    let mut response = Response::from_json(&ErrorBody {
        error: e.code,
        message: e.message,
    })?
    .with_status(status);
    if let Some(seconds) = e.retry_after {
        response
            .headers_mut()
            .set("Retry-After", &seconds.to_string())?;
    }
    Ok(response)
}

/// Logs what went wrong inside the Worker, and answers 500 without saying.
pub fn internal(e: impl std::fmt::Display) -> ApiError {
    console_error!("{e}");
    ApiError::internal()
}

/// An object's answer, read back: the value, or the error it answered with.
pub async fn read_answer<T: DeserializeOwned>(response: Response) -> ApiResult<T> {
    serde_json::from_str(&read_text(response).await?).map_err(internal)
}

/// An object's answer, read back unparsed: its text, or the error it answered with.
pub async fn read_text(mut response: Response) -> ApiResult<String> {
    let status = response.status_code();
    let text = response.text().await.map_err(internal)?;
    if (200..300).contains(&status) {
        return Ok(text);
    }
    let retry_after = response
        .headers()
        .get("Retry-After")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok());
    match serde_json::from_str::<ErrorBody>(&text) {
        Ok(body) => Err(ApiError {
            code: body.error,
            message: body.message,
            retry_after,
        }),
        Err(_) => Err(internal(format!("an object answered {status}: {text}"))),
    }
}
