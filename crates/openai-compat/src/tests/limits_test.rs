use super::{
    anthropic_output_limit, chat_output_limit, completions_output_limit, responses_output_limit,
};
use serde_json::json;

#[test]
fn chat_limits_accept_each_alias() {
    for (field, value) in [("max_tokens", 32), ("max_completion_tokens", 64)] {
        let body = json!({
            "model": "gpt-5.6-terra",
            "messages": [{"role": "user", "content": "hello"}],
            field: value,
        });
        let limit = chat_output_limit(&body)
            .expect("valid limit")
            .expect("present");
        assert_eq!(limit.value, value);
        assert_eq!(limit.field, field);
    }
    let bare = json!({"model": "m", "messages": []});
    assert!(chat_output_limit(&bare).expect("valid").is_none());
}

#[test]
fn chat_limit_prefers_max_completion_tokens() {
    let body = json!({"max_tokens": 10, "max_completion_tokens": 20});
    let limit = chat_output_limit(&body).expect("valid").expect("present");
    assert_eq!((limit.value, limit.field), (20, "max_completion_tokens"));
}

#[test]
fn chat_limits_reject_non_positive_integers() {
    for raw in [
        json!(-1),
        json!(0),
        json!(1.5),
        json!("32"),
        json!(u64::MAX),
    ] {
        let body = json!({"max_tokens": raw});
        assert!(chat_output_limit(&body).is_err(), "reject {raw}");
    }
}

#[test]
fn responses_and_anthropic_limits_validate() {
    let out = responses_output_limit(&json!({"max_output_tokens": 100}))
        .expect("valid")
        .expect("present");
    assert_eq!(out.value, 100);
    assert!(responses_output_limit(&json!({})).expect("valid").is_none());
    assert!(responses_output_limit(&json!({"max_output_tokens": 0})).is_err());

    let in_limit = anthropic_output_limit(&json!({"max_tokens": 50})).expect("valid");
    assert_eq!(in_limit.value, 50);
    assert!(anthropic_output_limit(&json!({})).is_err());
    assert!(anthropic_output_limit(&json!({"max_tokens": -3})).is_err());
}

#[test]
fn completions_limit_matches_chat_aliases() {
    let body = json!({"prompt": "hi", "max_tokens": 7});
    let limit = completions_output_limit(&body)
        .expect("valid")
        .expect("present");
    assert_eq!((limit.value, limit.field), (7, "max_tokens"));
}
