//! `agent-ui-gpui` — Zero-stall GPUI state model, 16 ms frame-coalesced delta
//! batcher, incremental Markdown/code/diff parser, and virtualized
//! [`AgentSessionView`] backed by `agent-core`.

pub mod batcher;
pub mod model;
pub mod view;

pub use batcher::{
    parse_unified_diff_lines, BatchAction, DeltaBatcher, DiffLineKind, IncrementalMarkdown,
    MarkdownSegment, StyledDiffLine, DEFAULT_COALESCE_INTERVAL,
};
pub use model::{
    AgentSessionModel, ConversationItem, SessionModelEvent, SessionTelemetry, StreamPerformance,
    ToolCardStatus,
};
pub use view::{
    bind_default_keys, AgentSessionView, ApprovePendingTool, CancelActiveTurn, DenyPendingTool,
};
