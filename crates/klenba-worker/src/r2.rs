//! Chunk bytes in R2, under the home server's keys (`klenba_rules::blob::bucket_key`),
//! so each reads what the other wrote. Used by the front door and by a namespace
//! object's cleanup, never inside a call: a call may not wait, and R2 does.
//!
//! Not a `BlobStore`: R2's types are not `Send`, which the trait's futures must be.

use std::io;

use bytes::Bytes;
use klenba_core::{ChunkId, NamespaceId};
use klenba_rules::blob::{BlobName, StoredBlob, bucket_key, bucket_prefix, parse_bucket_key};
use worker::js_sys::{Reflect, Uint8Array};
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::wasm_bindgen_futures::JsFuture;
use worker::web_sys::ReadableStream;
use worker::worker_sys::R2Bucket;
use worker::{Bucket, Env, MultipartUpload, Range, ResponseBody, Result, UploadedPart};

/// The binding `wrangler.toml` gives the bucket.
pub const BINDING: &str = "CHUNKS";

/// The chunk bucket: through workers-rs, and through the raw binding for a put, which
/// takes the bytes as JavaScript holds them rather than a copy in WebAssembly's memory.
pub struct Chunks(Bucket, R2Bucket);

impl Chunks {
    pub fn new(env: &Env) -> Result<Chunks> {
        let raw = JsValue::from(env.bucket(BINDING)?).unchecked_into();
        Ok(Chunks(env.bucket(BINDING)?, raw))
    }

    /// Stores `bytes` under a new name for the chunk, and returns the name.
    pub async fn put(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        bytes: &Uint8Array,
    ) -> Result<BlobName> {
        let name = BlobName::random().map_err(|e| worker::Error::RustError(e.to_string()))?;
        let key = bucket_key(namespace, id, &name);
        JsFuture::from(self.1.put(key, bytes.into(), JsValue::UNDEFINED)?).await?;
        Ok(name)
    }

    /// Stores an upload's body stream under a new name, without its bytes passing through
    /// the Worker. R2 stores a stream only when it knows its length, as it does for an
    /// incoming request's body with a `Content-Length`. Returns the name and the size.
    pub async fn put_stream(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        body: Option<ReadableStream>,
    ) -> Result<(BlobName, u64)> {
        let name = BlobName::random().map_err(|e| worker::Error::RustError(e.to_string()))?;
        let key = bucket_key(namespace, id, &name);
        let value: JsValue = match body {
            Some(stream) => stream.into(),
            None => Uint8Array::new_with_length(0).into(),
        };
        let stored = JsFuture::from(self.1.put(key, value, JsValue::UNDEFINED)?).await?;
        let size = Reflect::get(&stored, &"size".into())?
            .as_f64()
            .ok_or_else(|| worker::Error::RustError("R2 gave no size for a put".into()))?;
        Ok((name, size as u64))
    }

    /// The first `n` bytes of the `size` stored under `name`, or all of them if fewer.
    pub async fn prefix(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
        n: u64,
        size: u64,
    ) -> Result<Vec<u8>> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let length = n.min(size);
        let read = self.0.get(bucket_key(namespace, id, name));
        let Some(object) = read.range(Range::Prefix { length }).execute().await? else {
            return Ok(Vec::new());
        };
        match object.body() {
            Some(body) => body.bytes().await,
            None => Ok(Vec::new()),
        }
    }

    /// The bytes stored under `name`, as a body to hand to a response unread, or none if
    /// there are none.
    pub async fn get(
        &self,
        namespace: NamespaceId,
        id: ChunkId,
        name: &BlobName,
    ) -> Result<Option<ResponseBody>> {
        let Some(object) = self
            .0
            .get(bucket_key(namespace, id, name))
            .execute()
            .await?
        else {
            return Ok(None);
        };
        object.body().map(|body| body.response_body()).transpose()
    }

    /// Deletes the bytes stored under `name`. Deleting what is not there succeeds.
    pub async fn delete(&self, namespace: NamespaceId, id: ChunkId, name: &BlobName) -> Result<()> {
        self.0.delete(bucket_key(namespace, id, name)).await
    }

    /// Every chunk's bytes stored for `namespace`, with when each was stored, page by page.
    pub async fn list(&self, namespace: NamespaceId) -> Result<Vec<StoredBlob>> {
        let prefix = bucket_prefix(namespace);
        let mut blobs = Vec::new();
        let mut cursor = None;
        loop {
            let mut listing = self.0.list().prefix(prefix.clone());
            if let Some(cursor) = cursor.take() {
                listing = listing.cursor(cursor);
            }
            let page = listing.execute().await?;
            for object in page.objects() {
                if let Some((namespace, id, name)) = parse_bucket_key(&object.key()) {
                    blobs.push(StoredBlob {
                        namespace,
                        id,
                        name,
                        stored_at: (object.uploaded().as_millis() / 1000) as i64,
                    });
                }
            }
            match page.cursor() {
                Some(next) if page.truncated() => cursor = Some(next),
                _ => return Ok(blobs),
            }
        }
    }
}

/// Whole objects in the bucket by key, for the backups (`crate::backup`): small enough
/// to hold, and never chunk bytes.
pub struct Objects(Bucket);

impl Objects {
    pub fn new(env: &Env) -> Result<Objects> {
        Ok(Objects(env.bucket(BINDING)?))
    }

    /// The objects directly under `prefix`, by their keys after it, with their sizes.
    /// Objects in folders below it are left out.
    pub async fn list(&self, prefix: &str) -> Result<Vec<(String, u64)>> {
        let mut found = Vec::new();
        let mut cursor = None;
        loop {
            let mut listing = self.0.list().prefix(prefix).delimiter("/");
            if let Some(cursor) = cursor.take() {
                listing = listing.cursor(cursor);
            }
            let page = listing.execute().await?;
            for object in page.objects() {
                if let Some(rest) = object.key().strip_prefix(prefix) {
                    found.push((rest.to_owned(), object.size()));
                }
            }
            match page.cursor() {
                Some(next) if page.truncated() => cursor = Some(next),
                _ => return Ok(found),
            }
        }
    }

    /// The bytes stored under `key`, or none if there are none.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let Some(object) = self.0.get(key).execute().await? else {
            return Ok(None);
        };
        match object.body() {
            Some(body) => body.bytes().await.map(Some),
            None => Ok(Some(Vec::new())),
        }
    }

    pub async fn put(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        self.0.put(key, bytes).execute().await.map(|_| ())
    }

    /// The size of the object under `key`, or none if there is none.
    pub async fn size(&self, key: &str) -> Result<Option<u64>> {
        Ok(self.0.head(key).await?.map(|object| object.size()))
    }

    /// `length` bytes of the object under `key` from `offset`, or fewer at its end; none
    /// if there is no such object.
    pub async fn get_range(&self, key: &str, offset: u64, length: u64) -> Result<Option<Vec<u8>>> {
        let read = self
            .0
            .get(key)
            .range(Range::OffsetWithLength { offset, length });
        let Some(object) = read.execute().await? else {
            return Ok(None);
        };
        match object.body() {
            Some(body) => body.bytes().await.map(Some),
            None => Ok(Some(Vec::new())),
        }
    }

    /// Starts writing an object under `key` in parts of `part_size` bytes (design D5).
    /// Nothing is there until the upload completes.
    pub async fn start_upload(&self, key: &str, part_size: usize) -> Result<Upload> {
        Ok(Upload {
            upload: self.0.create_multipart_upload(key).execute().await?,
            parts: Parts::new(part_size),
            uploaded: Vec::new(),
            size: 0,
        })
    }

    /// Deletes the object under `key`. Deleting what is not there succeeds.
    pub async fn delete(&self, key: &str) -> Result<()> {
        self.0.delete(key).await
    }
}

/// The most parts an upload holds, as R2 allows.
const MAX_PARTS: usize = 10_000;

/// An object being written in parts, as R2 requires them: every part but the last the
/// same size. Completed, it is stored; aborted, or never completed, it is not.
pub struct Upload {
    upload: MultipartUpload,
    parts: Parts,
    uploaded: Vec<UploadedPart>,
    size: u64,
}

impl Upload {
    /// Appends `bytes`, uploading each part as it fills.
    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.size += bytes.len() as u64;
        for part in self.parts.push(bytes) {
            self.send(part).await?;
        }
        Ok(())
    }

    async fn send(&mut self, part: Vec<u8>) -> Result<()> {
        if self.uploaded.len() >= MAX_PARTS {
            return Err(worker::Error::RustError(format!(
                "an upload of more than {MAX_PARTS} parts"
            )));
        }
        let number = u16::try_from(self.uploaded.len() + 1)
            .map_err(|_| worker::Error::RustError("too many parts".into()))?;
        self.uploaded
            .push(self.upload.upload_part(number, part).await?);
        Ok(())
    }

    /// Uploads what is left as the last part, and stores the object. Returns its size.
    pub async fn complete(mut self) -> Result<u64> {
        let last = std::mem::replace(&mut self.parts, Parts::new(1)).finish();
        // A last part only if something is left, or nothing was sent.
        if !last.is_empty() || self.uploaded.is_empty() {
            self.send(last).await?;
        }
        self.upload.complete(self.uploaded).await?;
        Ok(self.size)
    }

    /// Gives up the upload: nothing is stored.
    pub async fn abort(self) -> Result<()> {
        self.upload.abort().await
    }
}

/// Bytes cut into parts of one size, the last of whatever is left.
pub struct Parts {
    size: usize,
    buffer: Vec<u8>,
}

impl Parts {
    pub fn new(size: usize) -> Parts {
        Parts {
            size,
            buffer: Vec::new(),
        }
    }

    /// Appends `bytes`: the parts now whole, in order.
    pub fn push(&mut self, mut bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut whole = Vec::new();
        while self.buffer.len() + bytes.len() >= self.size {
            let take = self.size - self.buffer.len();
            let mut part = std::mem::take(&mut self.buffer);
            part.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            whole.push(part);
        }
        self.buffer.extend_from_slice(bytes);
        whole
    }

    /// What is left: the last part.
    pub fn finish(self) -> Vec<u8> {
        self.buffer
    }
}

/// The blob store a namespace object's rules get: it keeps no bytes, and refuses every
/// use, so a rule that reached for bytes inside a call would fail loudly. Bytes go
/// through [`Chunks`], outside calls.
#[derive(Clone, Default)]
pub struct NoBytes;

fn refused<T>() -> io::Result<T> {
    Err(io::Error::other(
        "a namespace object keeps no chunk bytes: they are in R2",
    ))
}

impl klenba_rules::blob::BlobStore for NoBytes {
    async fn put(&self, _: NamespaceId, _: ChunkId, _: Bytes) -> io::Result<BlobName> {
        refused()
    }

    async fn get(&self, _: NamespaceId, _: ChunkId, _: &BlobName) -> io::Result<Option<Vec<u8>>> {
        refused()
    }

    async fn delete(&self, _: NamespaceId, _: ChunkId, _: &BlobName) -> io::Result<()> {
        refused()
    }

    async fn list(&self, _: NamespaceId) -> io::Result<Vec<StoredBlob>> {
        refused()
    }

    async fn remove_interrupted(&self, _: i64) -> io::Result<usize> {
        refused()
    }
}

#[cfg(test)]
mod tests {
    use super::Parts;

    #[test]
    fn every_part_but_the_last_is_whole_and_every_byte_is_kept_in_order() {
        let input: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        for writes in [
            &[1000][..],
            &[1, 7, 8, 9, 0, 20, 64, 891],
            &[8; 125],
            &[3; 333],
        ] {
            let mut parts = Parts::new(8);
            let mut out = Vec::new();
            let mut at = 0;
            for &n in writes {
                let n = n.min(input.len() - at);
                for part in parts.push(&input[at..at + n]) {
                    assert_eq!(part.len(), 8, "whole parts only, writing {writes:?}");
                    out.push(part);
                }
                at += n;
            }
            let last = parts.finish();
            assert!(last.len() < 8);
            let joined: Vec<u8> = out.into_iter().flatten().chain(last).collect();
            assert_eq!(joined, input[..at], "writing {writes:?}");
        }
    }
}
