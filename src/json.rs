//! `xml_to_json` and `json_to_xml`, as upstream converts: an element is an object with its attributes, its text and its
//! child elements by name, which are an array when a name repeats.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::dom::{Document, Id};
use crate::xml::MAX_DEPTH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceNames {
    /// The local name
    Strip,
    /// `uri:local`
    Expand,
    /// `prefix:local`
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Empty {
    Object,
    Null,
    String,
}

/// The options of `xml_to_json`.
#[derive(Clone, Debug)]
pub struct Options {
    /// Elements that are always arrays
    pub force_list: Vec<String>,
    pub attr_prefix: String,
    pub text_key: String,
    pub namespaces: NamespaceNames,
    /// The key of the namespaces that the root element declares; none if empty
    pub xmlns_key: String,
    pub empty_elements: Empty,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            force_list: vec![],
            attr_prefix: "@".to_owned(),
            text_key: "#text".to_owned(),
            namespaces: NamespaceNames::Strip,
            xmlns_key: String::new(),
            empty_elements: Empty::Object,
        }
    }
}

impl Options {
    pub fn namespaces(value: &str) -> Result<NamespaceNames, String> {
        match value {
            "strip" => Ok(NamespaceNames::Strip),
            "expand" => Ok(NamespaceNames::Expand),
            "keep" => Ok(NamespaceNames::Keep),
            _ => Err(format!(
                "namespaces is '{value}' instead of 'strip', 'expand' or 'keep'"
            )),
        }
    }

    pub fn empty_elements(value: &str) -> Result<Empty, String> {
        match value {
            "object" => Ok(Empty::Object),
            "null" => Ok(Empty::Null),
            "string" => Ok(Empty::String),
            _ => Err(format!(
                "empty_elements is '{value}' instead of 'object', 'null' or 'string'"
            )),
        }
    }
}

fn name(name: &crate::dom::Name, mode: NamespaceNames) -> String {
    match (mode, &name.namespace, &name.prefix) {
        (NamespaceNames::Expand, Some(uri), _) => format!("{uri}:{}", name.local),
        (NamespaceNames::Keep, _, Some(prefix)) => format!("{prefix}:{}", name.local),
        _ => name.local.to_string(),
    }
}

fn quoted(out: &mut String, text: &str) {
    out.push_str(&Json::from(text).to_string());
}

const XML_SPACE: &[char] = &[' ', '\t', '\n', '\r'];

/// The document as JSON: `{"root": {...}}`. A document without a root element is `{}`.
pub fn xml_to_json(document: &Document, options: &Options) -> String {
    let Some(root) = document.root_element() else {
        return "{}".to_owned();
    };
    let mut out = String::new();
    let element = document.element(root).expect("an element");
    out.push('{');
    quoted(&mut out, &name(&element.name, options.namespaces));
    out.push(':');
    write_element(document, root, options, true, &mut out);
    out.push('}');
    out
}

fn write_element(document: &Document, id: Id, options: &Options, root: bool, out: &mut String) {
    let element = document.element(id).expect("an element");
    let start = out.len();
    out.push('{');
    let mut first = true;
    let mut separate = |out: &mut String| {
        if !std::mem::take(&mut first) {
            out.push(',');
        }
    };
    for attribute in &element.attributes {
        separate(out);
        quoted(
            out,
            &format!("{}{}", options.attr_prefix, name(&attribute.name, options.namespaces)),
        );
        out.push(':');
        quoted(out, &attribute.value);
    }
    if root && !options.xmlns_key.is_empty() && !element.declarations.is_empty() {
        let declarations: BTreeMap<&str, &str> = element
            .declarations
            .iter()
            .map(|(prefix, uri)| (prefix.as_deref().unwrap_or_default(), &**uri))
            .collect();
        separate(out);
        quoted(out, &options.xmlns_key);
        out.push(':');
        out.push_str(&serde_json::to_string(&declarations).unwrap_or_default());
    }
    let text = document.direct_text(id);
    let text = text.trim_matches(XML_SPACE);
    if !text.is_empty() {
        separate(out);
        quoted(out, &options.text_key);
        out.push(':');
        quoted(out, text);
    }
    let mut children: BTreeMap<String, Vec<Id>> = BTreeMap::new();
    for child in document.element_children(id) {
        let element = document.element(child).expect("an element");
        children
            .entry(name(&element.name, options.namespaces))
            .or_default()
            .push(child);
    }
    for (child_name, ids) in &children {
        separate(out);
        quoted(out, child_name);
        out.push(':');
        let list = ids.len() > 1 || options.force_list.iter().any(|forced| forced == child_name);
        if list {
            out.push('[');
        }
        for (index, child) in ids.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            write_element(document, *child, options, false, out);
        }
        if list {
            out.push(']');
        }
    }
    if first {
        match options.empty_elements {
            Empty::Object => {}
            Empty::Null => {
                out.truncate(start);
                out.push_str("null");
                return;
            }
            Empty::String => {
                out.truncate(start);
                out.push_str("\"\"");
                return;
            }
        }
    }
    out.push('}');
}

/// Whether a name is an XML name, so it can be that of an element or an attribute.
pub fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_' || first == ':')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.' | '\u{B7}'))
}

/// JSON as an XML document with a declaration. An object with one key whose value is an object or an array is the root
/// element of that name; anything else is the content of `root`. Keys that begin with `@` are attributes, `#text` is
/// text, and an array is an element `<name>_list` with an element `<name>` per item.
pub fn json_to_xml(text: &str) -> Result<String, String> {
    const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
    let json: Json = match text {
        "" | "{}" => return Ok(format!("{DECLARATION}<root></root>")),
        text => match parse_json(text)? {
            Some(json) => json,
            None => return Ok(format!("{DECLARATION}<root></root>")),
        },
    };
    let (root, content) = match &json {
        Json::Object(object) if object.len() == 1 => {
            let (key, value) = object.iter().next().expect("one key");
            match value {
                Json::Object(_) | Json::Array(_) => (key.as_str(), value),
                _ => ("root", &json),
            }
        }
        _ => ("root", &json),
    };
    let mut out = DECLARATION.to_owned();
    write_json(root, content, 0, &mut out)?;
    Ok(out)
}

/// JSON as deep as `json_to_xml` takes it; None if it is not JSON.
fn parse_json(text: &str) -> Result<Option<Json>, String> {
    // The parser recurses, so deeper text is an error before it is parsed
    let (mut depth, mut deepest, mut string, mut escaped) = (0usize, 0, false, false);
    for byte in text.bytes() {
        match (string, escaped, byte) {
            (true, true, _) => escaped = false,
            (true, false, b'\\') => escaped = true,
            (true, false, b'"') => string = false,
            (true, false, _) => {}
            (false, _, b'"') => string = true,
            (false, _, b'[' | b'{') => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            (false, _, b']' | b'}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    if deepest > MAX_DEPTH + 1 {
        return Err(too_deep());
    }
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.disable_recursion_limit();
    let json = serde::Deserialize::deserialize(&mut deserializer).and_then(|json| deserializer.end().map(|_| json));
    Ok(json.ok())
}

fn too_deep() -> String {
    format!("Cannot convert JSON to XML: it is nested deeper than {MAX_DEPTH} levels")
}

fn write_json(name: &str, value: &Json, depth: usize, out: &mut String) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(too_deep());
    }
    if !is_xml_name(name) {
        return Err(format!(
            "Cannot convert JSON to XML: key '{name}' is not a valid XML element name"
        ));
    }
    match value {
        Json::Array(items) => {
            let _ = std::fmt::Write::write_fmt(out, format_args!("<{name}_list>"));
            for item in items {
                write_json(name, item, depth + 1, out)?;
            }
            let _ = std::fmt::Write::write_fmt(out, format_args!("</{name}_list>"));
        }
        Json::Object(object) => {
            out.push('<');
            out.push_str(name);
            let mut text = None;
            let mut children = vec![];
            // In the order of the keys, as upstream, whose JSON objects are maps
            let mut entries: Vec<(&String, &Json)> = object.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            for (key, value) in entries {
                if let Some(attribute) = key.strip_prefix('@') {
                    if !is_xml_name(attribute) {
                        return Err(format!(
                            "Cannot convert JSON to XML: key '{attribute}' is not a valid XML attribute name"
                        ));
                    }
                    let value = match value {
                        Json::String(value) => value.clone(),
                        value => value.to_string(),
                    };
                    out.push(' ');
                    out.push_str(attribute);
                    out.push_str("=\"");
                    out.push_str(&crate::html::escape(&value));
                    out.push('"');
                } else if key == "#text" {
                    text = Some(match value {
                        Json::String(value) => value.clone(),
                        value => value.to_string(),
                    });
                } else {
                    children.push((key, value));
                }
            }
            let text = text.filter(|text| !text.is_empty());
            if children.is_empty() && text.is_none() {
                out.push_str("/>");
                return Ok(());
            }
            out.push('>');
            for (key, value) in children {
                write_json(key, value, depth + 1, out)?;
            }
            if let Some(text) = text {
                crate::dom::escape_text(out, &text);
            }
            let _ = std::fmt::Write::write_fmt(out, format_args!("</{name}>"));
        }
        Json::Null => {
            let _ = std::fmt::Write::write_fmt(out, format_args!("<{name}/>"));
        }
        value => {
            let text = match value {
                Json::String(text) => text.clone(),
                value => value.to_string(),
            };
            if text.is_empty() {
                let _ = std::fmt::Write::write_fmt(out, format_args!("<{name}/>"));
            } else {
                out.push('<');
                out.push_str(name);
                out.push('>');
                crate::dom::escape_text(out, &text);
                let _ = std::fmt::Write::write_fmt(out, format_args!("</{name}>"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_json(xml: &str) -> String {
        match crate::xml::parse(xml) {
            Ok(document) => xml_to_json(&document, &Options::default()),
            Err(_) => "{}".to_owned(),
        }
    }

    #[test]
    fn converts_xml_as_upstream() {
        assert_eq!(
            to_json("<root><name>test</name></root>"),
            r##"{"root":{"name":{"#text":"test"}}}"##
        );
        assert_eq!(
            to_json("<root><item id=\"1\" name=\"test\">content</item></root>"),
            r##"{"root":{"item":{"@id":"1","@name":"test","#text":"content"}}}"##
        );
        assert_eq!(
            to_json("<root><item>first</item><item>second</item></root>"),
            r##"{"root":{"item":[{"#text":"first"},{"#text":"second"}]}}"##
        );
        assert_eq!(
            to_json("<catalog><book><title>Database Systems</title><author>John Doe</author></book></catalog>"),
            r##"{"catalog":{"book":{"author":{"#text":"John Doe"},"title":{"#text":"Database Systems"}}}}"##
        );
        assert_eq!(to_json("<root><empty/></root>"), r#"{"root":{"empty":{}}}"#);
        assert_eq!(
            to_json("<root xmlns:ns=\"http://example.com\"><ns:item>test</ns:item></root>"),
            r##"{"root":{"item":{"#text":"test"}}}"##
        );
        assert_eq!(
            to_json("<root>Some text <item>nested</item> more text</root>"),
            r##"{"root":{"#text":"Some text  more text","item":{"#text":"nested"}}}"##
        );
        assert_eq!(
            to_json("<root>   <item>   test   </item>   </root>"),
            r##"{"root":{"item":{"#text":"test"}}}"##
        );
        assert_eq!(to_json("<root><item>unclosed"), "{}");
    }

    #[test]
    fn converts_with_options() {
        let document = crate::xml::parse("<r xmlns:a=\"urn:a\"><a:x/><y>1</y></r>").unwrap();
        let options = Options {
            force_list: vec!["y".to_owned()],
            attr_prefix: "_".to_owned(),
            text_key: "$".to_owned(),
            namespaces: NamespaceNames::Keep,
            xmlns_key: "ns".to_owned(),
            empty_elements: Empty::Null,
        };
        assert_eq!(
            xml_to_json(&document, &options),
            r#"{"r":{"ns":{"a":"urn:a"},"a:x":null,"y":[{"$":"1"}]}}"#
        );
    }

    #[test]
    fn converts_json_as_upstream() {
        let xml = |json| json_to_xml(json).unwrap().replace('\n', "|");
        let declaration = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>|";
        assert_eq!(
            xml(r#"{"root":{"name":"test"}}"#),
            format!("{declaration}<root><name>test</name></root>")
        );
        assert_eq!(
            xml(r#"{"catalog":{"book":{"title":"Database Systems","author":"John Doe"}}}"#),
            format!(
                "{declaration}<catalog><book><author>John Doe</author><title>Database Systems</title></book></catalog>"
            )
        );
        assert_eq!(xml("{}"), format!("{declaration}<root></root>"));
        assert_eq!(
            xml(r#"{"root":{"items":["first","second","third"]}}"#),
            format!(
                "{declaration}<root><items_list><items>first</items><items>second</items><items>third</items></items_list></root>"
            )
        );
        assert_eq!(
            xml(r##"{"a":{"@id":1,"#text":"x","b":null}}"##),
            format!("{declaration}<a id=\"1\"><b/>x</a>")
        );
        assert!(json_to_xml(r#"{"a":{"b><c":1}}"#).is_err());
    }
}
