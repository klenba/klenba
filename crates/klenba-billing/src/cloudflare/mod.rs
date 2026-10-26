//! The Cloudflare side of the traits: the records in D1 and the admin API over `fetch`.
//! Both Workers use these, each with its own credential, so neither the D1 code nor the
//! fetch code knows which Worker it is in.

mod codes;
mod d1;
mod fetch;
mod names;
mod pickups;

pub use codes::D1Codes;
pub use d1::D1Store;
pub use fetch::FetchHttp;
pub use names::D1Names;
pub use pickups::D1Pickups;
