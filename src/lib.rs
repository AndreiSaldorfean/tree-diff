//! tree-diff as a library: the semantic diff engine plus its inputs (git,
//! files) and outputs (terminal, HTML, JSON report, side-by-side views).
//!
//! The CLI in `main.rs` is a thin wrapper; editor integrations and other
//! front ends either call the CLI (`--json`, `--views`) or link this crate.

pub mod engine;
pub mod history;
pub mod lang;
pub mod linemove;
pub mod model;
pub mod parse;
pub mod render_html;
pub mod render_term;
pub mod source;
pub mod view;
