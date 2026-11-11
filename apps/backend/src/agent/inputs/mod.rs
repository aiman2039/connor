//! What a user message brings in: attached images, `@path` mentions, and the repo file
//! search behind the mention picker.

pub(in crate::agent) mod attachments;
pub(in crate::agent) mod files;
pub(in crate::agent) mod mentions;
