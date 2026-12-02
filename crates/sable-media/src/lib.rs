//! Artwork pipeline: fetching, WebP thumbnails and OKLCH palettes.

pub mod color;
pub mod fetch;
pub mod thumbs;

pub use fetch::{ArtworkQuery, Fetcher, RawArtworkCandidate, SteamSearchItem};
