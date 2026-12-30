//! What a user message brings in: attached images, `@path` mentions, the repo file
//! search behind the mention picker, and the context the user gives to every message.

pub(in crate::agent) mod attachments;
pub(in crate::agent) mod files;
pub(in crate::agent) mod kept;
pub(in crate::agent) mod mentions;
pub(in crate::agent) mod prompt_parts;
