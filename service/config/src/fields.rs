//! Settings as single fields, each by its path: how servers share them
//! (`share`), and how a file or a table this version can't read whole is read
//! field by field.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// The fields of a document by key, as [`flatten`] gives them.
pub type Fields = BTreeMap<String, Value>;

/// Every leaf of `document` as an item: objects are walked, each field's
/// key appended to `prefix` with `/` between levels; anything else (a
/// string, number, bool or a list) is one item. Keys with `/` in
/// them are escaped (`~1`, and `~` as `~0`, as JSON Pointer does). An empty
/// object is one item, so it isn't lost. A null field has no item, as if it
/// weren't there (`share::Table::set`).
#[must_use]
pub fn flatten(prefix: &str, document: &Value) -> Fields {
    let mut out = BTreeMap::new();
    walk(prefix, document, &mut out);
    out
}

fn walk(path: &str, value: &Value, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(fields) if !fields.is_empty() => {
            for (name, inner) in fields {
                let name = name.replace('~', "~0").replace('/', "~1");
                let joined = if path.is_empty() || path.ends_with('/') {
                    format!("{path}{name}")
                } else {
                    format!("{path}/{name}")
                };
                walk(&joined, inner, out);
            }
        }
        Value::Null => {}
        other => {
            out.insert(path.to_owned(), other.clone());
        }
    }
}

/// The document [`flatten`] made `items` from (keys without the prefix).
#[must_use]
pub fn unflatten<'a>(items: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Value {
    let mut root = Value::Object(Map::new());
    for (key, value) in items {
        let parts: Vec<String> = key
            .split('/')
            .map(|p| p.replace("~1", "/").replace("~0", "~"))
            .collect();
        let mut at = &mut root;
        for (i, part) in parts.iter().enumerate() {
            if !at.is_object() {
                *at = Value::Object(Map::new());
            }
            let Value::Object(fields) = at else {
                break;
            };
            if i + 1 == parts.len() {
                // An empty object (one item) must not replace fields
                // already filled in under it.
                let keep = value.as_object().is_some_and(Map::is_empty)
                    && fields.get(part).is_some_and(Value::is_object);
                if !keep {
                    fields.insert(part.clone(), value.clone());
                }
                break;
            }
            at = fields
                .entry(part.clone())
                .or_insert_with(|| Value::Object(Map::new()));
        }
    }
    root
}

/// `base` with as much of `new` as `fits`, and the keys of what doesn't. Parts
/// of `new` are tried whole, then by halves; what was refused is tried again
/// once the rest is in, as a field can need another one (a port that is free
/// only once the other has moved).
#[must_use]
pub fn fitting(base: Fields, new: Fields, fits: &dyn Fn(&Fields) -> bool) -> (Fields, Vec<String>) {
    let mut kept = base;
    let mut left: Vec<(String, Value)> = new.into_iter().collect();
    let mut refused = Vec::new();
    add(&mut kept, &left, fits, &mut refused);
    while !refused.is_empty() && refused.len() < left.len() {
        left = std::mem::take(&mut refused);
        for field in &left {
            add(&mut kept, std::slice::from_ref(field), fits, &mut refused);
        }
    }
    (kept, refused.into_iter().map(|(key, _)| key).collect())
}

fn add(
    kept: &mut Fields,
    part: &[(String, Value)],
    fits: &dyn Fn(&Fields) -> bool,
    refused: &mut Vec<(String, Value)>,
) {
    if part.is_empty() {
        return;
    }
    let mut with = kept.clone();
    with.extend(part.iter().cloned());
    if fits(&with) {
        *kept = with;
    } else if let [field] = part {
        refused.push(field.clone());
    } else {
        let (first, second) = part.split_at(part.len() / 2);
        add(kept, first, fits, refused);
        add(kept, second, fits, refused);
    }
}
