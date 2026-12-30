//! The tools of a session that answer once it has joined.

use serde_json::{Value, json};

/// A call of each tool but `join`.
pub fn calls_that_need_a_name() -> [(&'static str, Value); 5] {
    [
        ("peers", json!({})),
        ("send", json!({"to": "bob", "message": "hi"})),
        ("broadcast", json!({"to": ["bob"], "message": "hi"})),
        ("send_file", json!({"to": "bob", "path": "/etc/hosts"})),
        ("inbox", json!({})),
    ]
}
