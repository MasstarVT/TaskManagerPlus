//! Pure (non-UI) core of Task Manager Plus.
//!
//! Everything in this crate is platform-independent logic that can be unit tested
//! without a running Windows session: formatting helpers, the quoted-CSV splitter,
//! color math and theme palettes, the JSON rule engine backing the Health Check,
//! the Event ID knowledge base, the health-history aggregate store, and AppPaths.

pub mod color;
pub mod csv;
pub mod event_kb;
pub mod formatting;
pub mod health_history;
pub mod known_drivers;
pub mod paths;
pub mod read_only;
pub mod rules;
pub mod theme;
