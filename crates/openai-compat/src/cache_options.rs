//! Cache controls are not part of the verified contributor contract.
//! Reject them before translation or admission instead of silently
//! dropping a requested cache lifetime or breakpoint.

use serde_json::Value;

use crate::CompatError;

pub fn validate_cache_options(body: &Value) -> Result<(), CompatError> {
    reject_field(body, "prompt_cache_options")?;
    for field in ["messages", "input"] {
        let Some(items) = body.get(field).and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            reject_field(item, "prompt_cache_breakpoint")?;
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for part in parts {
                    reject_field(part, "prompt_cache_breakpoint")?;
                }
            }
        }
    }
    Ok(())
}

fn reject_field(value: &Value, field: &str) -> Result<(), CompatError> {
    if value.get(field).is_some_and(|value| !value.is_null()) {
        return Err(CompatError::InvalidRequest(format!(
            "{field} is not supported by the contributor upstream; remove it to use the proxy"
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/cache_options_test.rs"]
mod tests;
