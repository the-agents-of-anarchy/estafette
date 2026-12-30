//! The tools of a session that answer once it has joined.

use serde_json::{Value, json};

/// A call of each tool but `join`.
pub fn calls_that_need_a_name() -> [(&'static str, Value); 5] {
    [
        ("peers", json!({})),
        ("send", json!({"to": "ben", "message": "hello"})),
        ("broadcast", json!({"to": ["ben"], "message": "hello"})),
        ("send_file", json!({"to": "ben", "path": "/notes"})),
        ("inbox", json!({})),
    ]
}
