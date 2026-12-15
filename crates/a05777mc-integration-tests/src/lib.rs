//! Integration test harness and reusable multi-version (1.8.9..=26.4+) TCP mock client.

pub mod mock_client;
pub mod multiversion_codec;

pub use mock_client::{LoginOutcome, MockMcClient, StatusPingResult};
pub use multiversion_codec::{
    DecodedClientbound, ALL_CRITICAL_ERA_VERSIONS, REPRESENTATIVE_VERSIONS,
};
