//! `agent-bridge-discord` — Bidirectional Discord Webhook + Bot Gateway bridge
//! for `agent-core` sessions with 1.2 s rate-limit-safe progressive edits,
//! code-fence-aware 2,000-char chunking, interactive approval buttons, GPUI
//! race resolution, user allowlist auth, and outbound secret scrubbing.

pub mod api;
pub mod format;
pub mod gateway;
pub mod service;

pub use api::{DiscordApi, DiscordFileUpload, DiscordId, HttpDiscordApi};
pub use format::{
    build_approval_message_payload, build_artifact_embed, build_turn_footer_embed,
    chunk_discord_message, decode_approval_custom_id, encode_approval_custom_id,
    format_reasoning_header, redact_secrets, DISCORD_MAX_MESSAGE_CHARS, MAX_INLINE_DIFF_CHARS,
};
pub use gateway::{
    build_identify_payload, parse_gateway_dispatch, GatewayEvent, InboundAttachment,
    SessionSlashCommand,
};
pub use service::{DiscordBridgeConfig, DiscordBridgeService, DEFAULT_DEBOUNCE_INTERVAL};
