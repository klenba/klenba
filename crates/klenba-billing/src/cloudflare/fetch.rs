use worker::wasm_bindgen::JsValue;
use worker::{Fetch, Headers, Method, Request, RequestInit};

use crate::http::{Http, Response};
use crate::traits::{Error, Result};

/// The server at `base`, reached with `token`. The token goes in the `Authorization`
/// header of each request and nowhere else: it is not in [`Error`]s, and `Debug` hides it.
pub struct FetchHttp {
    base: String,
    token: String,
}

impl FetchHttp {
    pub fn new(base: &str, token: &str) -> FetchHttp {
        FetchHttp {
            base: base.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
        }
    }
}

impl std::fmt::Debug for FetchHttp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchHttp")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Http for FetchHttp {
    async fn send(&self, method: &str, path: &str, body: Option<String>) -> Result<Response> {
        let method = match method {
            "GET" => Method::Get,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "DELETE" => Method::Delete,
            _ => return Err(Error("a method the service does not use".into())),
        };
        let headers = Headers::new();
        headers
            .set("Authorization", &format!("Bearer {}", self.token))
            .map_err(unreachable_server)?;
        headers
            .set("Content-Type", "application/json")
            .map_err(unreachable_server)?;
        let mut init = RequestInit::new();
        init.with_method(method).with_headers(headers);
        if let Some(body) = body {
            init.with_body(Some(JsValue::from_str(&body)));
        }
        let request = Request::new_with_init(&format!("{}{path}", self.base), &init)
            .map_err(unreachable_server)?;
        let mut response = Fetch::Request(request)
            .send()
            .await
            .map_err(unreachable_server)?;
        let body = response.text().await.map_err(unreachable_server)?;
        Ok(Response {
            status: response.status_code(),
            body,
        })
    }
}

/// The text of a failure to reach the server: never the request, so never the token.
fn unreachable_server(e: worker::Error) -> Error {
    Error(format!("the server could not be reached: {e}"))
}
