//! A request's body, read whole before anything else is done with the request, and kept
//! in JavaScript's memory. WebAssembly's memory only ever grows, and an upload is up to
//! 8 MiB: copied in, a few at once would fill the instance's 128 MB for good, and workerd
//! would stop the instance with every request it was serving.

use worker::js_sys::Uint8Array;
use worker::wasm_bindgen_futures::JsFuture;
use worker::{Request, Result};

pub struct Body(Uint8Array);

impl Body {
    pub async fn read(req: &Request) -> Result<Body> {
        let buffer = JsFuture::from(req.inner().array_buffer()?).await?;
        Ok(Body(Uint8Array::new(&buffer)))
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
