//! An S3-compatible bucket for tests: the S3 protocol from `s3s`, with every request's
//! signature checked, over objects kept in memory. It serves the four operations the
//! chunk store uses (PutObject, GetObject, DeleteObject and ListObjectsV2), and
//! HeadObject, which `move-chunks` checks its copies with.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use axum::body::Bytes;
use s3s::dto::{
    DeleteObjectInput, DeleteObjectOutput, ETag, GetObjectInput, GetObjectOutput, HeadObjectInput,
    HeadObjectOutput, ListObjectsV2Input, ListObjectsV2Output, Object, PutObjectInput,
    PutObjectOutput, StreamingBlob, Timestamp,
};
use s3s::{S3, S3Request, S3Response, S3Result, s3_error};

use crate::config::S3Settings;

const ACCESS_KEY: &str = "test-access-key";
const SECRET_KEY: &str = "test-secret-key";
const BUCKET: &str = "klenba-test";

type Objects = Arc<Mutex<BTreeMap<String, (Bytes, SystemTime)>>>;

#[derive(Clone, Default)]
struct Memory {
    objects: Objects,
}

#[async_trait::async_trait]
impl S3 for Memory {
    async fn put_object(
        &self,
        req: S3Request<PutObjectInput>,
    ) -> S3Result<S3Response<PutObjectOutput>> {
        let input = req.input;
        let Some(body) = input.body else {
            return Err(s3_error!(IncompleteBody));
        };
        let mut body: s3s::Body = body.into();
        let bytes = body
            .store_all_limited(16 << 20)
            .await
            .map_err(|_| s3_error!(IncompleteBody))?;
        self.objects
            .lock()
            .expect("not poisoned")
            .insert(input.key, (bytes, SystemTime::now()));
        Ok(S3Response::new(PutObjectOutput::default()))
    }

    async fn get_object(
        &self,
        req: S3Request<GetObjectInput>,
    ) -> S3Result<S3Response<GetObjectOutput>> {
        let found = self
            .objects
            .lock()
            .expect("not poisoned")
            .get(&req.input.key)
            .cloned();
        let Some((bytes, stored)) = found else {
            return Err(s3_error!(NoSuchKey));
        };
        Ok(S3Response::new(GetObjectOutput {
            content_length: Some(bytes.len() as i64),
            last_modified: Some(Timestamp::from(stored)),
            body: Some(StreamingBlob::from(bytes)),
            ..Default::default()
        }))
    }

    async fn head_object(
        &self,
        req: S3Request<HeadObjectInput>,
    ) -> S3Result<S3Response<HeadObjectOutput>> {
        let found = self
            .objects
            .lock()
            .expect("not poisoned")
            .get(&req.input.key)
            .cloned();
        let Some((bytes, stored)) = found else {
            return Err(s3_error!(NoSuchKey));
        };
        Ok(S3Response::new(HeadObjectOutput {
            content_length: Some(bytes.len() as i64),
            last_modified: Some(Timestamp::from(stored)),
            ..Default::default()
        }))
    }

    async fn delete_object(
        &self,
        req: S3Request<DeleteObjectInput>,
    ) -> S3Result<S3Response<DeleteObjectOutput>> {
        self.objects
            .lock()
            .expect("not poisoned")
            .remove(&req.input.key);
        Ok(S3Response::new(DeleteObjectOutput::default()))
    }

    async fn list_objects_v2(
        &self,
        req: S3Request<ListObjectsV2Input>,
    ) -> S3Result<S3Response<ListObjectsV2Output>> {
        let input = req.input;
        let prefix = input.prefix.clone().unwrap_or_default();
        let max_keys = input.max_keys.unwrap_or(1000).clamp(1, 1000) as usize;
        let after = input.continuation_token.clone().unwrap_or_default();
        let objects = self.objects.lock().expect("not poisoned");
        let mut matching = objects
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix) && key.as_str() > after.as_str());
        let page: Vec<Object> = matching
            .by_ref()
            .take(max_keys)
            .map(|(key, (bytes, stored))| Object {
                key: Some(key.clone()),
                size: Some(bytes.len() as i64),
                last_modified: Some(Timestamp::from(*stored)),
                // Real buckets always send one; its value does not matter here.
                e_tag: Some(ETag::Strong(format!("{:032x}", bytes.len()))),
                ..Default::default()
            })
            .collect();
        let more = matching.next().is_some();
        let next = more
            .then(|| page.last().and_then(|o| o.key.clone()))
            .flatten();
        Ok(S3Response::new(ListObjectsV2Output {
            name: Some(input.bucket),
            prefix: input.prefix,
            max_keys: Some(max_keys as i32),
            key_count: Some(page.len() as i32),
            is_truncated: Some(more),
            continuation_token: input.continuation_token,
            next_continuation_token: next,
            contents: Some(page),
            ..Default::default()
        }))
    }
}

/// A bucket on a random local port, served until dropped or stopped.
pub struct TestBucket {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    objects: Objects,
    serving: Option<tokio::task::JoinHandle<()>>,
}

impl TestBucket {
    pub async fn start() -> TestBucket {
        let memory = Memory::default();
        let objects = memory.objects.clone();
        let mut builder = s3s::service::S3ServiceBuilder::new(memory);
        builder.set_auth(s3s::auth::SimpleAuth::from_single(ACCESS_KEY, SECRET_KEY));
        let service = builder.build();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let service = Arc::new(service);
        let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let service = service.clone();
            async move {
                let (parts, body) = req.into_parts();
                let req = axum::http::Request::from_parts(parts, s3s::Body::http_body_unsync(body));
                match service.call(req).await {
                    Ok(response) => response.map(axum::body::Body::new),
                    Err(e) => axum::response::IntoResponse::into_response((
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        format!("{e:?}"),
                    )),
                }
            }
        });
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        TestBucket {
            url,
            objects,
            serving: Some(serving),
        }
    }

    /// Settings that reach this bucket.
    pub fn settings(&self) -> S3Settings {
        S3Settings {
            endpoint: self.url.parse().expect("a valid URL"),
            bucket: BUCKET.to_owned(),
            region: "auto".to_owned(),
            access_key_id: ACCESS_KEY.to_owned(),
            secret_access_key: SECRET_KEY.to_owned(),
        }
    }

    /// The keys stored, in order.
    pub fn keys(&self) -> Vec<String> {
        self.objects
            .lock()
            .expect("not poisoned")
            .keys()
            .cloned()
            .collect()
    }

    /// Stops answering: requests then fail to connect, as when the bucket is unreachable.
    pub fn stop(&mut self) {
        if let Some(serving) = self.serving.take() {
            serving.abort();
        }
    }
}

impl Drop for TestBucket {
    fn drop(&mut self) {
        self.stop();
    }
}
