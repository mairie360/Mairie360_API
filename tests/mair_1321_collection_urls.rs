//! Newman builds a request's URL from the components of a URL object (`host`, `path`), never from
//! its `raw`: an object holding only `raw` sends no URL at all ("request url is empty"), which
//! stopped the integration stack at the first presigned URL of the attachments journey (MAIR-1321).
//! A request whose URL is a variable holding a whole URL (a presigned storage URL) names it as a
//! string, which newman parses once the variable is resolved.
use std::fs;
use std::path::Path;

use serde_json::Value;

fn requests<'a>(items: &'a [Value], out: &mut Vec<(&'a str, &'a Value)>) {
    for item in items {
        if let Some(children) = item.get("item").and_then(Value::as_array) {
            requests(children, out);
        } else if let Some(url) = item.pointer("/request/url") {
            out.push((item["name"].as_str().unwrap_or("?"), url));
        }
    }
}

#[test]
fn every_request_of_the_collection_has_a_url_newman_can_send() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/postman/collection.json");
    let collection: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("the collection is readable"))
            .expect("the collection is JSON");
    let mut all = Vec::new();
    requests(collection["item"].as_array().expect("items"), &mut all);
    assert!(!all.is_empty(), "the collection holds requests");

    let unsendable: Vec<&str> = all
        .iter()
        .filter(|(_, url)| match url {
            Value::String(raw) => raw.trim().is_empty(),
            Value::Object(parts) => parts
                .get("host")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty),
            _ => true,
        })
        .map(|(name, _)| *name)
        .collect();
    assert!(
        unsendable.is_empty(),
        "requests whose URL newman cannot build (give a string URL, or `host` and `path`): {unsendable:?}"
    );
}
