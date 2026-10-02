//! A request's body, read whole before anything else is done with the request, and kept
//! in JavaScript's memory. WebAssembly's memory only ever grows, and an upload is up to
//! 8 MiB: copied in, a few at once would fill the instance's 128 MB for good, and workerd
//! would stop the instance with every request it was serving.
//!
//! Only up to a limit, though: a body declared larger is refused unread, and one with no
//! declared length is read until it passes the limit. Either way the rest goes to a sink,
//! never kept, so an anonymous caller cannot fill the instance with a body of up to the
//! edge's 100 MB.

use worker::js_sys::{Function, Promise, Reflect, Uint8Array};
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::wasm_bindgen_futures::JsFuture;
use worker::web_sys::WritableStream;
use worker::{Request, Result, console_warn};

pub struct Body(Uint8Array);

impl Body {
    /// The body, if it is at most `limit` bytes. None when it is larger: then it has been
    /// read through and none of it kept, so the connection is ready for the client's next
    /// request.
    pub async fn read_limited(req: &Request, limit: usize) -> Result<Option<Body>> {
        let declared = req
            .headers()
            .get("Content-Length")?
            .and_then(|v| v.trim().parse::<u64>().ok());
        if let Some(declared) = declared {
            if declared > limit as u64 {
                drain(req).await;
                return Ok(None);
            }
            // The runtime holds the body to its declared length, at most `limit`.
            let buffer = JsFuture::from(req.inner().array_buffer()?).await?;
            return Ok(Some(Body(Uint8Array::new(&buffer))));
        }
        let Some(stream) = req.inner().body() else {
            return Ok(Some(Body::empty()));
        };
        let reader: JsValue = stream.get_reader().into();
        let read: Function = Reflect::get(&reader, &"read".into())?.unchecked_into();
        let mut chunks = Vec::new();
        let mut total = 0usize;
        let mut over = false;
        loop {
            let next: Promise = read.call0(&reader)?.unchecked_into();
            let next = JsFuture::from(next).await?;
            if Reflect::get(&next, &"done".into())?.is_truthy() {
                break;
            }
            let chunk: Uint8Array = Reflect::get(&next, &"value".into())?.unchecked_into();
            total += chunk.length() as usize;
            over |= total > limit;
            // Past the limit, the rest is read through and dropped.
            if !over {
                chunks.push(chunk);
            }
        }
        if over {
            return Ok(None);
        }
        let all = Uint8Array::new_with_length(total as u32);
        let mut at = 0;
        for chunk in chunks {
            all.set(&chunk, at);
            at += chunk.length();
        }
        Ok(Some(Body(all)))
    }

    /// No body: for an upload, whose body streams into R2 unread.
    pub fn empty() -> Body {
        Body(Uint8Array::new_with_length(0))
    }

    pub fn len(&self) -> usize {
        self.0.length() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A copy in WebAssembly's memory, for a body the Worker reads itself: JSON, which is
    /// small.
    pub fn to_vec(&self) -> Vec<u8> {
        self.0.to_vec()
    }

    /// The bytes as JavaScript holds them, to hand on without a copy.
    pub fn js(&self) -> &Uint8Array {
        &self.0
    }
}

/// Reads the rest of a request's body into a sink, keeping none of it: a body refused, or
/// already stored. Answered with its body unread, a client's connection is left unusable,
/// and the next request it sends on it fails. The bytes go to a sink in JavaScript,
/// never through the Worker's memory.
pub async fn drain(req: &Request) {
    let request = req.inner();
    if request.body_used() {
        return;
    }
    let (Some(body), Ok(sink)) = (request.body(), WritableStream::new()) else {
        return;
    };
    if let Err(e) = JsFuture::from(body.pipe_to(&sink)).await {
        console_warn!("could not read the rest of a body: {e:?}");
    }
}
