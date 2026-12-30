//! A member as a session last heard it, and the line of JSON that a keeper keeps of it, section 3 of spec/what-estafette-is-handed.md.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::crypto::NetworkMark;
use crate::handle::LocalHandle;
use crate::keys::{parse_public_key, render_key_bytes};
use crate::public_mapping::{DESCRIPTION_FIELD, compact_json, is_card_public};
use crate::shown_card::{CARD_FIELD, CardOfAMember, KEPT_LINE_START, WRITTEN_FIELD};
use crate::wire::WirePublicKey;

const LINE_END: u8 = b'\n';

/// A member as it was last heard, by whichever session of its keeper heard it last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastHeard {
    pub card: WirePublicKey,
    /// The name it bore.
    pub name: LocalHandle,
    /// Its last sign of life, in milliseconds since 1970.
    pub heard_at: u64,
    /// What it said of itself, a public mapping as JSON bytes, `None` until it has said anything and where its line holds nothing of it.
    pub public: Option<Vec<u8>>,
}

/// The fields of a line as they are written and read, beside which a later version may have written others.
#[derive(Serialize, Deserialize)]
struct Line {
    /// The member's public key, by which the line is known.
    key: String,
    handle: String,
    heard_at: u64,
    /// The mark of the network it was met in.
    network: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    written: Option<Value>,
}

impl LastHeard {
    /// The member of each line that tells of one met in the network of the mark.
    pub(crate) fn members_in(lines: &[u8], network: NetworkMark) -> Vec<Self> {
        let mark = network.text();
        lines
            .split(|byte| *byte == LINE_END)
            .filter_map(|line| Self::told_by(line, &mark))
            .collect()
    }

    /// The member that the line tells of, none where the line is no member's, bears another mark than this one, or shows what no member can send of itself through the network.
    fn told_by(line: &[u8], mark: &str) -> Option<Self> {
        let object = line
            .trim_ascii_start()
            .starts_with(KEPT_LINE_START.as_bytes());
        let line: Line = object.then(|| serde_json::from_slice(line).ok())??;
        (line.network == mark).then_some(())?;
        let shown: Map<String, Value> = [
            (DESCRIPTION_FIELD, line.description),
            (CARD_FIELD, line.card),
            (WRITTEN_FIELD, line.written),
        ]
        .into_iter()
        .filter_map(|(field, held)| Some((field.to_owned(), held?)))
        .collect();
        let public = compact_json(&shown);
        is_card_public(&public).then_some(())?;
        Some(Self {
            card: WirePublicKey::from(parse_public_key(&line.key).ok()?),
            name: line.handle.parse().ok()?,
            heard_at: line.heard_at,
            public: (!shown.is_empty()).then_some(public),
        })
    }

    /// The line that tells of the member as one met in the network of the mark, with its line end.
    pub(crate) fn line(&self, network: NetworkMark) -> String {
        let shown = self
            .public
            .as_deref()
            .map(CardOfAMember::shown_by)
            .unwrap_or_default();
        let line = Line {
            key: render_key_bytes(self.card.as_bytes()),
            handle: self.name.as_str().to_owned(),
            heard_at: self.heard_at,
            network: network.text(),
            description: shown.description.map(Value::from),
            card: shown.card.map(Value::from),
            written: shown.written.map(Value::from),
        };
        format!("{}{}", json!(line), char::from(LINE_END))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{KEY_LEN, NetworkKeys, NetworkSecret};
    use crate::public_mapping::tests::SPEC_PUBLIC_CAP_BYTES;
    use crate::test_waits::secret_key;

    const HEARD_AT: u64 = 1_798_324_789_123;
    const WRITTEN: &str = "2026-12-27T00:39:49+02:00";

    /// The mark of the network whose secret is made of the byte.
    fn mark_of(secret_byte: u8) -> NetworkMark {
        NetworkKeys::derive(&NetworkSecret::from_bytes([secret_byte; KEY_LEN])).mark()
    }

    /// The mark of the network that every member here was met in.
    fn mark() -> NetworkMark {
        mark_of(7)
    }

    /// The key of the member of the seed, as a line holds it.
    fn key(seed: u8) -> String {
        render_key_bytes(secret_key(seed).public().as_bytes())
    }

    /// The member of the seed that showed the public mapping.
    fn anna(seed: u8, public: &Value) -> LastHeard {
        LastHeard {
            card: WirePublicKey::from(secret_key(seed).public()),
            name: "anna-2".parse().unwrap(),
            heard_at: HEARD_AT,
            public: Some(public.to_string().into_bytes()),
        }
    }

    /// The line of the member of the seed with these fields beside its key, its name, its time and its network, or in place of them.
    fn line_with(seed: u8, fields: &Value) -> Value {
        let mut line = json!({"key": key(seed), "handle": "anna-2", "heard_at": HEARD_AT});
        line["network"] = json!(mark().text());
        for (field, value) in fields.as_object().unwrap() {
            line[field] = value.clone();
        }
        line
    }

    #[test]
    fn a_member_goes_on_one_line_with_the_fields_of_the_contract_and_comes_back_as_it_was() {
        for shown in [
            json!({"description": "anna, \"steel\"", "card": "\n語\r\n\\\t", "written": WRITTEN}),
            json!({"description": "anna", "written": WRITTEN}),
            json!({"description": "said in an old card file"}),
        ] {
            let member = anna(1, &shown);

            let line = member.line(mark());

            assert_eq!(line.lines().count(), 1, "{line}");
            assert!(line.ends_with('\n'));
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                line_with(1, &shown)
            );
            assert_eq!(LastHeard::members_in(line.as_bytes(), mark()), [member]);
        }
    }

    #[test]
    fn a_line_holds_nothing_of_a_member_but_its_card() {
        let shown = json!({"role": "reviewer", "description": 5, "card": "steel"});
        let has_said_nothing = LastHeard {
            public: None,
            ..anna(1, &json!({}))
        };

        for (member, held) in [
            (anna(1, &shown), json!({"card": "steel"})),
            (has_said_nothing.clone(), json!({})),
        ] {
            let line: Value = serde_json::from_str(&member.line(mark())).unwrap();
            assert_eq!(line, line_with(1, &held));
        }
        let line = anna(1, &json!({})).line(mark());
        assert_eq!(
            LastHeard::members_in(line.as_bytes(), mark()),
            [has_said_nothing]
        );
    }

    /// What a member shows whose public mapping takes that many bytes.
    fn shown_in_bytes(bytes: usize) -> Value {
        let around = json!({"description": ""}).to_string().len();
        json!({"description": "a".repeat(bytes.checked_sub(around).unwrap())})
    }

    #[test]
    fn a_line_is_passed_over_that_tells_of_no_member_or_shows_what_none_can_send_and_its_neighbors_are_taken()
     {
        let of_no_curve_point = format!("02{}", "0".repeat(62));
        let mut too_deep = json!("steel");
        for _ in 0..200 {
            too_deep = json!([too_deep]);
        }
        let twice = line_with(3, &json!({"card": "one"})).to_string().replacen(
            '{',
            r#"{"card":"another","#,
            1,
        );
        let passed_over = [
            String::new(),
            "no JSON".to_owned(),
            "[]".to_owned(),
            json!([key(3), "anna", 1, mark().text(), null, null, null]).to_string(),
            json!({"handle": "anna", "heard_at": 1, "network": mark().text()}).to_string(),
            json!({"key": key(3), "heard_at": 1, "network": mark().text()}).to_string(),
            json!({"key": key(3), "handle": "anna", "network": mark().text()}).to_string(),
            line_with(3, &json!({"key": "anna"})).to_string(),
            line_with(3, &json!({"key": of_no_curve_point})).to_string(),
            line_with(3, &json!({"handle": "Anna, look here"})).to_string(),
            line_with(3, &json!({"heard_at": -1})).to_string(),
            line_with(3, &json!({"heard_at": "now"})).to_string(),
            line_with(3, &shown_in_bytes(SPEC_PUBLIC_CAP_BYTES + 1)).to_string(),
            line_with(3, &json!({"card": too_deep})).to_string(),
            twice,
        ];
        let first = anna(1, &shown_in_bytes(SPEC_PUBLIC_CAP_BYTES));
        let last = anna(2, &json!({"description": "last"}));

        let mut lines = first.line(mark()).into_bytes();
        for line in &passed_over {
            lines.extend(line.as_bytes());
            lines.push(LINE_END);
        }
        lines.extend(b"\xff\xfe\n");
        lines.extend(last.line(mark()).trim_end().as_bytes());

        assert_eq!(LastHeard::members_in(&lines, mark()), [first, last]);
    }

    #[test]
    fn a_field_that_a_line_does_not_know_or_that_holds_no_text_hides_no_member() {
        let fields = json!({"mood": {"steel": [1]}, "card": null, "written": WRITTEN});
        let line = line_with(1, &fields).to_string();

        assert_eq!(
            LastHeard::members_in(line.as_bytes(), mark()),
            [anna(1, &json!({"written": WRITTEN}))]
        );
    }
}
