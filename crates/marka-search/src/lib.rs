mod meta;
mod provider;

pub use meta::{ResultIcon, SearchResult, parse_meta};
pub use provider::{ProviderInfo, SearchProvider, find_provider, parse_provider_ini};
