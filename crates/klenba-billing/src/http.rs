//! The server's admin routes over HTTP, as the two credentials of D8 reach them.
//!
//! [`AdminClient`] knows the routes and their answers and nothing about credentials: the
//! [`Http`] it is given holds the server's address and the token, and sends them. So the
//! client cannot put a token in an error or a log, and the same code serves the
//! provisioning token in the public Worker and the deletion token in the cron Worker.
//! Which routes each token opens is the server's rule (`docs/server.md`); a route a token
//! does not open answers 404, and is an error here.

use klenba_protocol::{
    AdminDisabledRequest, AdminInviteRequest, AdminQuotaRequest, AdminReservedResponse, AdminUser,
    AdminUsersResponse, ErrorBody,
};
use serde::de::DeserializeOwned;

use crate::traits::{DeletionApi, Error, Invited, ProvisioningApi, Result};

/// What came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

/// A way to reach the server, with its address and credential built in.
pub trait Http {
    /// `path` starts with `/v1/`; `body` is JSON. `Err`: no answer.
    async fn send(&self, method: &str, path: &str, body: Option<String>) -> Result<Response>;
}

pub struct AdminClient<H> {
    pub http: H,
}

impl<H: Http> AdminClient<H> {
    pub fn new(http: H) -> AdminClient<H> {
        AdminClient { http }
    }

    async fn call(&self, method: &str, path: &str, body: Option<String>) -> Result<Response> {
        let response = self.http.send(method, path, body).await?;
        if (200..300).contains(&response.status) {
            return Ok(response);
        }
        Err(failed(method, path, &response))
    }

    async fn json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
    ) -> Result<T> {
        let response = self.call(method, path, body).await?;
        serde_json::from_str(&response.body).map_err(|_| {
            Error(format!(
                "{method} {}: an answer that is not as expected",
                route_of(path)
            ))
        })
    }
}

/// A path for a message: the username in `/v1/admin/users/<username>/…` left out, since an
/// error ends up in the log, and a log never holds one.
fn route_of(path: &str) -> String {
    match path.strip_prefix("/v1/admin/users/") {
        Some(rest) => {
            let after = rest.find('/').map_or("", |i| &rest[i..]);
            format!("/v1/admin/users/{{username}}{after}")
        }
        None => path.to_owned(),
    }
}

/// The failure of a call, with the server's own message when it sent one. The message is
/// the server's text about the request, and never holds a credential.
fn failed(method: &str, path: &str, response: &Response) -> Error {
    let said = serde_json::from_str::<ErrorBody>(&response.body)
        .map(|e| format!(": {}", e.message))
        .unwrap_or_default();
    Error(format!(
        "{method} {} answered {}{said}",
        route_of(path),
        response.status
    ))
}

/// Whether the server could have a user of this name: it allows only lowercase letters,
/// digits, `.`, `-` and `_` (`docs/server.md`).
pub fn is_username(username: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c);
    !username.is_empty() && username.chars().all(allowed)
}

/// A username in a path: anything the server would not accept is refused here rather than
/// put in a URL.
fn user_path(username: &str, rest: &str) -> Result<String> {
    if !is_username(username) {
        return Err(Error("a username the server would not accept".into()));
    }
    Ok(format!("/v1/admin/users/{username}{rest}"))
}

fn body<T: serde::Serialize>(value: &T) -> Option<String> {
    // These types hold strings, numbers and booleans, which always serialise.
    Some(serde_json::to_string(value).expect("a request body serialises"))
}

impl<H: Http> ProvisioningApi for AdminClient<H> {
    async fn invite(&self, username: &str, quota_bytes: Option<u64>) -> Result<Invited> {
        let request = AdminInviteRequest {
            username: username.to_owned(),
            quota_bytes,
        };
        let path = "/v1/admin/invites";
        let response = self.http.send("POST", path, body(&request)).await?;
        if (200..300).contains(&response.status) {
            let invite = serde_json::from_str(&response.body)
                .map_err(|_| Error(format!("POST {path}: an answer that is not as expected")))?;
            return Ok(Invited::Created(invite));
        }
        // The server answers `malformed` with this message for a name that is taken. A
        // typed code would be sturdier; until the server has one, the message is the
        // contract, and a test holds it.
        let taken = response.status == 400
            && serde_json::from_str::<ErrorBody>(&response.body).is_ok_and(|e| {
                e.message
                    .contains("already has an account or a pending invite")
            });
        if taken {
            return Ok(Invited::Taken);
        }
        Err(failed("POST", path, &response))
    }

    async fn users(&self) -> Result<Vec<AdminUser>> {
        let answer: AdminUsersResponse = self.json("GET", "/v1/admin/users", None).await?;
        Ok(answer.users)
    }

    async fn reserved(&self, username: &str) -> Result<bool> {
        let path = user_path(username, "/reserved")?;
        let answer: AdminReservedResponse = self.json("GET", &path, None).await?;
        Ok(answer.reserved)
    }

    async fn set_quota(&self, username: &str, quota_bytes: Option<u64>) -> Result<bool> {
        let path = user_path(username, "/quota")?;
        let request = AdminQuotaRequest { quota_bytes };
        let response = self.http.send("PUT", &path, body(&request)).await?;
        match response.status {
            200..=299 => Ok(true),
            404 => Ok(false),
            _ => Err(failed("PUT", &path, &response)),
        }
    }
}

impl<H: Http> DeletionApi for AdminClient<H> {
    async fn disable(&self, username: &str) -> Result<()> {
        let path = user_path(username, "/disabled")?;
        let request = AdminDisabledRequest { disabled: true };
        self.call("PUT", &path, body(&request)).await.map(|_| ())
    }

    async fn delete(&self, username: &str) -> Result<()> {
        let path = user_path(username, "")?;
        self.call("DELETE", &path, None).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests;
