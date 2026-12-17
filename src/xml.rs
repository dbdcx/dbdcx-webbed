//! Parses XML with roxmltree into a [`Document`].
//!
//! A document that uses a prefix it does not declare is well-formed for libxml2, which upstream uses, with a namespace
//! error. roxmltree rejects it, so the prefix is declared on the root element, with the URI of a well-known namespace
//! or `urn:mock:<prefix>`, and the document is parsed again.

use std::collections::HashMap;
use std::rc::Rc;

use roxmltree::{NodeType, ParsingOptions};

use crate::dom::{Attribute, Data, Document, Element, Id, Name, XML_NAMESPACE};

/// The deepest nesting, that of libxml2, which takes an element below this many others, and of JSON in `json_to_xml`.
/// The functions that recurse over the tree rely on it.
pub const MAX_DEPTH: usize = 256;

/// Prefixes that one document may use without declaring them.
const MAX_UNDECLARED: usize = 32;

/// Parses a document; the error says why it is not well-formed.
pub fn parse(text: &str) -> Result<Document, String> {
    let mut undeclared: Vec<String> = vec![];
    let mut injected = None;
    loop {
        let input = injected.as_deref().unwrap_or(text);
        let options = ParsingOptions {
            allow_dtd: true,
            ..ParsingOptions::default()
        };
        match roxmltree::Document::parse_with_options(input, options) {
            Ok(document) => return convert(&document),
            Err(roxmltree::Error::UnknownNamespace(prefix, _))
                if undeclared.len() < MAX_UNDECLARED && !undeclared.contains(&prefix) =>
            {
                undeclared.push(prefix);
                injected = Some(declare(text, &undeclared).ok_or("the document has no root element")?);
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Whether a text is a well-formed XML document.
pub fn is_well_formed(text: &str) -> bool {
    parse(text).is_ok()
}

/// Prefixes that documents often use without declaring them, and their namespaces: the table of upstream's
/// `xml_common_namespaces` (duckdb_webbed, MIT License, Copyright (c) 2024-2026 Teague Sterling).
pub const COMMON_NAMESPACES: &[(&str, &str)] = &[
    ("xml", XML_NAMESPACE),
    ("xmlns", "http://www.w3.org/2000/xmlns/"),
    ("xsi", "http://www.w3.org/2001/XMLSchema-instance"),
    ("xsd", "http://www.w3.org/2001/XMLSchema"),
    ("xs", "http://www.w3.org/2001/XMLSchema"),
    ("xhtml", "http://www.w3.org/1999/xhtml"),
    ("svg", "http://www.w3.org/2000/svg"),
    ("xlink", "http://www.w3.org/1999/xlink"),
    ("mathml", "http://www.w3.org/1998/Math/MathML"),
    ("atom", "http://www.w3.org/2005/Atom"),
    ("rss", "http://purl.org/rss/1.0/"),
    ("dc", "http://purl.org/dc/elements/1.1/"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("owl", "http://www.w3.org/2002/07/owl#"),
    ("skos", "http://www.w3.org/2004/02/skos/core#"),
    ("foaf", "http://xmlns.com/foaf/0.1/"),
    ("gml", "http://www.opengis.net/gml"),
    ("gml32", "http://www.opengis.net/gml/3.2"),
    ("kml", "http://www.opengis.net/kml/2.2"),
    ("gpx", "http://www.topografix.com/GPX/1/1"),
    ("georss", "http://www.georss.org/georss"),
    ("soap", "http://schemas.xmlsoap.org/soap/envelope/"),
    ("soap12", "http://www.w3.org/2003/05/soap-envelope"),
    ("wsdl", "http://schemas.xmlsoap.org/wsdl/"),
    ("office", "urn:oasis:names:tc:opendocument:xmlns:office:1.0"),
    ("odt", "urn:oasis:names:tc:opendocument:xmlns:text:1.0"),
    ("ods", "urn:oasis:names:tc:opendocument:xmlns:spreadsheet:1.0"),
    ("xslt", "http://www.w3.org/1999/XSL/Transform"),
    ("exsl", "http://exslt.org/common"),
];

/// The namespace of a well-known prefix, or `urn:mock:<prefix>`.
pub fn common_namespace(prefix: &str) -> String {
    match COMMON_NAMESPACES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(prefix))
    {
        Some((_, uri)) => (*uri).to_owned(),
        None => format!("urn:mock:{prefix}"),
    }
}

/// The text with the prefixes declared on its root element; None without one.
fn declare(text: &str, prefixes: &[String]) -> Option<String> {
    let start = root_start(text)?;
    let bytes = text.as_bytes();
    let mut name_end = start + 1;
    while name_end < bytes.len() && !matches!(bytes[name_end], b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>') {
        name_end += 1;
    }
    let mut declarations = String::new();
    for prefix in prefixes {
        let uri = common_namespace(prefix).replace('"', "&quot;");
        declarations.push_str(&format!(" xmlns:{prefix}=\"{uri}\""));
    }
    Some(format!("{}{declarations}{}", &text[..name_end], &text[name_end..]))
}

/// Where the start tag of the root element begins: the first `<` that is followed by a name, after the declaration,
/// comments, processing instructions and the document type.
fn root_start(text: &str) -> Option<usize> {
    let mut at = 0;
    while let Some(offset) = text[at..].find('<') {
        at += offset;
        let rest = &text[at..];
        if rest.starts_with("<!--") {
            at += rest.find("-->")? + 3;
        } else if rest.starts_with("<?") {
            at += rest.find("?>")? + 2;
        } else if rest.starts_with("<!") {
            at += doctype_length(rest)?;
        } else {
            return Some(at);
        }
    }
    None
}

/// The length of a document type declaration, with its internal subset.
fn doctype_length(text: &str) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => depth -= 1,
            (None, '>') if depth == 0 => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// The CDATA sections of a well-formed document, with their lines: roxmltree merges them into the text.
pub fn cdata_sections(text: &str) -> Vec<(String, u32)> {
    let mut sections = vec![];
    let mut at = 0;
    while let Some(offset) = text[at..].find('<') {
        at += offset;
        let rest = &text[at..];
        let skip = if let Some(content) = rest.strip_prefix("<![CDATA[") {
            let Some(end) = content.find("]]>") else {
                break;
            };
            let line = 1 + text[..at].bytes().filter(|b| *b == b'\n').count() as u32;
            sections.push((content[..end].to_owned(), line));
            9 + end + 3
        } else if rest.starts_with("<!--") {
            rest.find("-->").map_or(rest.len(), |end| end + 3)
        } else if rest.starts_with("<?") {
            rest.find("?>").map_or(rest.len(), |end| end + 2)
        } else if rest.starts_with("<!") {
            doctype_length(rest).unwrap_or(rest.len())
        } else {
            1
        };
        at += skip;
    }
    sections
}

/// Counts lines as the nodes go by, which are in document order.
struct Lines<'a> {
    text: &'a [u8],
    at: usize,
    line: u32,
}

impl Lines<'_> {
    fn at(&mut self, position: usize) -> u32 {
        let position = position.min(self.text.len());
        if position > self.at {
            self.line += self.text[self.at..position].iter().filter(|b| **b == b'\n').count() as u32;
            self.at = position;
        }
        self.line
    }
}

fn convert(source: &roxmltree::Document) -> Result<Document, String> {
    let text = source.input_text();
    let mut document = Document::new(false);
    let mut lines = Lines {
        text: text.as_bytes(),
        at: 0,
        line: 1,
    };
    // The nodes of the source by their index, in ours; the root is 0 in both
    let mut ids: Vec<Id> = vec![0; source.descendants().len() + 1];
    let mut depths: Vec<u16> = vec![0; ids.len()];
    let mut namespaces: HashMap<String, Rc<str>> = HashMap::new();
    let mut uri = |uri: &str| -> Rc<str> { namespaces.entry(uri.to_owned()).or_insert_with(|| uri.into()).clone() };
    for node in source.descendants().skip(1) {
        let source_parent = node.parent().map_or(0, |parent| parent.id().get_usize());
        let parent = ids[source_parent];
        let depth = depths[source_parent] + 1;
        if node.is_element() && usize::from(depth) > MAX_DEPTH + 1 {
            return Err(format!("the document is nested deeper than {MAX_DEPTH} levels"));
        }
        depths[node.id().get_usize()] = depth;
        let line = lines.at(node.range().start);
        let data = match node.node_type() {
            NodeType::Root => continue,
            NodeType::Element => {
                let name = Name {
                    prefix: element_prefix(text, &node),
                    local: node.tag_name().name().into(),
                    namespace: node.tag_name().namespace().map(&mut uri),
                };
                let attributes = node.attributes().map(|attribute| Attribute {
                    name: Name {
                        prefix: attribute_prefix(text, &attribute),
                        local: attribute.name().into(),
                        namespace: attribute.namespace().map(&mut uri),
                    },
                    value: attribute.value().to_owned(),
                });
                let attributes = attributes.collect();
                let declarations = declarations(&node).map(|(prefix, value)| (prefix.map(Into::into), uri(value)));
                Data::Element(Element {
                    name,
                    attributes,
                    declarations: declarations.collect(),
                })
            }
            NodeType::Text => Data::Text(node.text().unwrap_or_default().to_owned()),
            NodeType::Comment => Data::Comment(node.text().unwrap_or_default().to_owned()),
            NodeType::PI => {
                let pi = node.pi().expect("a processing instruction");
                Data::Instruction {
                    target: pi.target.to_owned(),
                    value: pi.value.unwrap_or_default().to_owned(),
                }
            }
        };
        let id = document.append(parent, data, line);
        ids[node.id().get_usize()] = id;
    }
    document.finish();
    Ok(document)
}

/// The namespaces that an element declares itself: those in scope that are not in scope at its parent.
fn declarations<'a>(node: &roxmltree::Node<'a, '_>) -> impl Iterator<Item = (Option<&'a str>, &'a str)> + 'a {
    let parent: Vec<(Option<&str>, &str)> = node
        .parent_element()
        .map(|parent| parent.namespaces().map(|ns| (ns.name(), ns.uri())).collect())
        .unwrap_or_default();
    let own = node.namespaces().map(|ns| (ns.name(), ns.uri()));
    own.filter(move |declaration| declaration.1 != XML_NAMESPACE && !parent.contains(declaration))
}

/// The prefix of the name of an element as written, which follows the `<` of its range.
fn element_prefix(text: &str, node: &roxmltree::Node) -> Option<Box<str>> {
    node.tag_name().namespace()?;
    let rest = text.get(node.range().start + 1..)?;
    let end = rest.find(|c: char| c.is_whitespace() || c == '/' || c == '>')?;
    let qname = &rest[..end];
    let (prefix, local) = qname.split_once(':')?;
    (local == node.tag_name().name()).then(|| prefix.into())
}

fn attribute_prefix(text: &str, attribute: &roxmltree::Attribute) -> Option<Box<str>> {
    attribute.namespace()?;
    let qname = text.get(attribute.range_qname())?;
    let (prefix, local) = qname.split_once(':')?;
    (local == attribute.name()).then(|| prefix.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::NodeRef;

    #[test]
    fn parses_names_and_lines() {
        let document =
            parse("<?xml version=\"1.0\"?>\n<r xmlns:a=\"urn:a\">\n<a:b a:c=\"1\" d=\"2\">x</a:b></r>").unwrap();
        let root = document.root_element().unwrap();
        assert_eq!(document.node(root).line, 2);
        let child = document.element_children(root).next().unwrap();
        let element = document.element(child).unwrap();
        assert_eq!(element.name.qualified(), "a:b");
        assert_eq!(element.name.namespace.as_deref(), Some("urn:a"));
        assert_eq!(element.attributes[0].name.qualified(), "a:c");
        assert_eq!(document.node(child).line, 3);
        let serialized = "<r xmlns:a=\"urn:a\">\n<a:b a:c=\"1\" d=\"2\">x</a:b></r>";
        assert_eq!(document.serialize(NodeRef::Node(root)), serialized);
    }

    #[test]
    fn declares_undeclared_prefixes() {
        let document = parse("<!-- c --><root><gml:pos>1 2</gml:pos></root>").unwrap();
        let root = document.root_element().unwrap();
        let pos = document.element_children(root).next().unwrap();
        let name = &document.element(pos).unwrap().name;
        assert_eq!(name.namespace.as_deref(), Some("http://www.opengis.net/gml"));
        assert!(parse("<root><a:x/></root>").is_ok());
    }

    #[test]
    fn rejects_documents_that_are_not_well_formed() {
        for text in [
            "",
            "text",
            "<a>",
            "<a></b>",
            "<a><b></a>",
            "<a x></a>",
            "<a/><b/>",
            "<a>&nope;</a>",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
        assert!(parse("<!DOCTYPE r [<!ENTITY e \"v\">]><r>&e;</r>").is_ok());
        let deep = |depth: usize| format!("{}x{}", "<a>".repeat(depth), "</a>".repeat(depth));
        assert!(parse(&deep(257)).is_ok());
        assert!(parse(&deep(258)).is_err(), "too deep");
    }
}
