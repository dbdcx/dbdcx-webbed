//! The scalar functions. Their names, arguments and results follow upstream; docs/webbed.md has the differences.
//!
//! Upstream's types XML and HTML are varchar. Results that are structs or maps upstream are JSON with the same fields.

use dbdcx::Error;
use serde_json::{Value as Json, json};

use crate::dom::{Data, Document, NodeRef};
use crate::json::{self, Options};
use crate::scalar::{Arguments, Kind, Out, Row, Scalar, XPaths, namespaces};
use crate::xpath::{self, Namespaces, Value, XPath};
use crate::{html, xml};

fn json_text(value: Json) -> Out {
    Out::Text(value.to_string())
}

/// What an XPath expression selects in a document of a row.
enum Selection {
    /// An argument is NULL
    Null,
    /// The document is not well-formed
    Invalid,
    Found(Document, Value),
}

/// Evaluates the XPath expressions of the rows: a document, an expression and, for XML, the namespaces.
struct Selector {
    xpaths: XPaths,
    html: bool,
    /// The position of the argument `namespaces`, if there is one
    namespaces_at: Option<usize>,
    /// The namespaces, if they are a constant
    namespaces: Option<Namespaces>,
}

impl Selector {
    fn new(arguments: &Arguments, html: bool, namespaces_at: Option<usize>) -> Result<Self, Error> {
        let constant = match namespaces_at {
            None => Some(Namespaces::default()),
            Some(at) if arguments.is_column(at) => None,
            Some(at) => Some(namespaces(arguments.constant(at)?.as_deref())?),
        };
        Ok(Self {
            xpaths: XPaths::default(),
            html,
            namespaces_at,
            namespaces: constant,
        })
    }

    fn parse(&self, text: &str) -> Option<Document> {
        match self.html {
            true => html::parse(text).ok(),
            false => xml::parse(text).ok(),
        }
    }

    /// The XPath of the row and its namespaces; None if an argument is NULL.
    fn xpath(&mut self, row: &Row, at: usize) -> Result<Option<(XPath, Namespaces)>, Error> {
        let Some(text) = row.text(at) else {
            return Ok(None);
        };
        let xpath = self.xpaths.get(text)?.clone();
        let namespaces = match (&self.namespaces, self.namespaces_at) {
            (Some(namespaces), _) => namespaces.clone(),
            (None, Some(at)) => namespaces(row.text(at))?,
            (None, None) => Namespaces::default(),
        };
        Ok(Some((xpath, namespaces)))
    }

    fn select(&mut self, row: &Row) -> Result<Selection, Error> {
        let (Some(text), Some((xpath, namespaces))) = (row.text(0), self.xpath(row, 1)?) else {
            return Ok(Selection::Null);
        };
        let Some(document) = self.parse(text) else {
            return Ok(Selection::Invalid);
        };
        let value = evaluate(&xpath, &document, &namespaces, row.text(1).unwrap_or_default())?;
        Ok(Selection::Found(document, value))
    }
}

fn evaluate(xpath: &XPath, document: &Document, namespaces: &Namespaces, text: &str) -> Result<Value, Error> {
    let namespaces = namespaces.with_document(document);
    let value = xpath.evaluate(document, &namespaces);
    value.map_err(|e| Error::new(format!("Invalid XPath expression '{text}': {e}")))
}

/// The nodes of a value; an error for a number, a boolean or a string.
fn nodes(function: &str, value: Value, row: &Row) -> Result<Vec<NodeRef>, Error> {
    let xpath = row.text(1).unwrap_or_default();
    xpath::nodes(value).map_err(|e| Error::new(format!("{function}: '{xpath}': {e}")))
}

/// `xml_valid(xml)` and `xml_well_formed(xml)`: whether a text is a well-formed XML document.
pub struct XmlValid;

impl Scalar for XmlValid {
    const KIND: Kind = Kind::Boolean;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        Ok(row
            .text(0)
            .map_or(Out::Null, |text| Out::Boolean(xml::is_well_formed(text))))
    }
}

/// `xml_extract_text(xml, xpath, namespaces)`: the text of every node that the expression selects, or its one value.
pub struct XmlExtractText(Selector);

impl Scalar for XmlExtractText {
    const KIND: Kind = Kind::List;

    fn new(arguments: &Arguments) -> Result<Self, Error> {
        Ok(Self(Selector::new(arguments, false, Some(2))?))
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        Ok(match self.0.select(row)? {
            Selection::Null => Out::Null,
            Selection::Invalid => Out::List(vec![]),
            Selection::Found(document, value) => {
                Out::List(xpath::texts(&document, value).into_iter().map(Some).collect())
            }
        })
    }
}

/// `html_extract_text(html, xpath)`: like `xml_extract_text`, for HTML. Without an expression, the text of the document.
pub struct HtmlExtractText(Selector);

impl Scalar for HtmlExtractText {
    const KIND: Kind = Kind::List;

    fn new(arguments: &Arguments) -> Result<Self, Error> {
        Ok(Self(Selector::new(arguments, true, None)?))
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        if row.text(1).is_none() {
            let document = self.0.parse(text);
            let all = document.map(|document| document.string_value(NodeRef::Node(Document::ROOT)));
            return Ok(Out::List(vec![Some(all.unwrap_or_default())]));
        }
        Ok(match self.0.select(row)? {
            Selection::Null => Out::Null,
            Selection::Invalid => Out::List(vec![]),
            Selection::Found(document, value) => {
                Out::List(xpath::texts(&document, value).into_iter().map(Some).collect())
            }
        })
    }
}

/// `xml_extract_all_text(xml)`: the text of the document.
pub struct XmlExtractAllText;

impl Scalar for XmlExtractAllText {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let document = xml::parse(text).ok();
        let all = document.map(|document| document.string_value(NodeRef::Node(Document::ROOT)));
        Ok(Out::Text(all.unwrap_or_default()))
    }
}

/// `xml_extract_elements(xml, xpath, namespaces)`: the nodes that the expression selects, as XML.
pub struct XmlExtractElements(Selector);

impl Scalar for XmlExtractElements {
    const KIND: Kind = Kind::List;

    fn new(arguments: &Arguments) -> Result<Self, Error> {
        Ok(Self(Selector::new(arguments, false, Some(2))?))
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        Ok(match self.0.select(row)? {
            Selection::Null => Out::Null,
            Selection::Invalid => Out::List(vec![]),
            Selection::Found(document, value) => {
                let nodes = nodes("xml_extract_elements", value, row)?;
                Out::List(nodes.into_iter().map(|node| Some(document.serialize(node))).collect())
            }
        })
    }
}

/// `xml_extract_elements_string(xml, xpath, namespaces)`: the same, one node per line.
pub struct XmlExtractElementsString(Selector);

impl Scalar for XmlExtractElementsString {
    const KIND: Kind = Kind::Varchar;

    fn new(arguments: &Arguments) -> Result<Self, Error> {
        Ok(Self(Selector::new(arguments, false, Some(2))?))
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        Ok(match self.0.select(row)? {
            Selection::Null => Out::Null,
            Selection::Invalid => Out::Text(String::new()),
            Selection::Found(document, value) => {
                let nodes = nodes("xml_extract_elements_string", value, row)?;
                let nodes: Vec<String> = nodes.into_iter().map(|node| document.serialize(node)).collect();
                Out::Text(nodes.join("\n"))
            }
        })
    }
}

/// `xml_extract_attributes(xml, xpath, namespaces)`: every attribute of the selected elements, as JSON objects.
pub struct XmlExtractAttributes(Selector);

impl Scalar for XmlExtractAttributes {
    const KIND: Kind = Kind::Json;

    fn new(arguments: &Arguments) -> Result<Self, Error> {
        Ok(Self(Selector::new(arguments, false, Some(2))?))
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let (document, value) = match self.0.select(row)? {
            Selection::Null => return Ok(Out::Null),
            Selection::Invalid => return Ok(json_text(json!([]))),
            Selection::Found(document, value) => (document, value),
        };
        let nodes = nodes("xml_extract_attributes", value, row)?;
        let mut attributes = vec![];
        for id in xpath::elements(&document, &nodes) {
            let element = document.element(id).expect("an element");
            let path = local_path(&document, id);
            for attribute in &element.attributes {
                attributes.push(json!({
                    "element_name": &*element.name.local,
                    "element_path": path,
                    "attribute_name": &*attribute.name.local,
                    "attribute_value": attribute.value,
                    "line_number": document.node(id).line,
                }));
            }
        }
        Ok(json_text(Json::Array(attributes)))
    }
}

/// The path of local names to an element, as libxml2 names nodes.
fn local_path(document: &Document, id: u32) -> String {
    let mut names = vec![];
    let mut current = Some(id);
    while let Some(node) = current {
        let Some(element) = document.element(node) else {
            break;
        };
        names.push(element.name.local.to_string());
        current = document.node(node).parent;
    }
    names.reverse();
    format!("/{}", names.join("/"))
}

/// `xml_extract_text_each(xml, context_xpath, relative_xpath)`: per node of the first expression, the first text or the
/// value of the second, evaluated from that node; NULL where it selects nothing.
pub struct XmlExtractTextEach {
    xpaths: XPaths,
}

impl Scalar for XmlExtractTextEach {
    const KIND: Kind = Kind::List;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self {
            xpaths: XPaths::default(),
        })
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let (Some(text), Some(context), Some(relative)) = (row.text(0), row.text(1), row.text(2)) else {
            return Ok(Out::Null);
        };
        let relative_xpath = self.xpaths.get(relative)?.clone();
        let context_xpath = self.xpaths.get(context)?.clone();
        let Ok(document) = xml::parse(text) else {
            return Ok(Out::List(vec![]));
        };
        let namespaces = Namespaces::default().with_document(&document);
        let value = evaluate(&context_xpath, &document, &namespaces, context)?;
        let contexts =
            xpath::nodes(value).map_err(|e| Error::new(format!("xml_extract_text_each: '{context}': {e}")))?;
        let mut texts = vec![];
        for node in contexts {
            let value = relative_xpath.evaluate_at(&document, &namespaces, node);
            let value = value.map_err(|e| Error::new(format!("Invalid XPath expression '{relative}': {e}")))?;
            texts.push(match value {
                Value::Nodes(nodes) => nodes.first().map(|node| document.string_value(*node)),
                value => xpath::texts(&document, value).pop(),
            });
        }
        Ok(Out::List(texts))
    }
}

/// `xml_extract_comments(xml)`: the comments with their lines, as JSON objects.
pub struct XmlExtractComments;

impl Scalar for XmlExtractComments {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let mut comments = vec![];
        if let Ok(document) = xml::parse(text) {
            for node in &document.nodes {
                if let Data::Comment(content) = &node.data {
                    comments.push(json!({"content": content, "line_number": node.line}));
                }
            }
        }
        Ok(json_text(Json::Array(comments)))
    }
}

/// `xml_extract_cdata(xml)`: the CDATA sections with their lines, as JSON objects.
pub struct XmlExtractCdata;

impl Scalar for XmlExtractCdata {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let sections = match xml::is_well_formed(text) {
            true => xml::cdata_sections(text),
            false => vec![],
        };
        let sections = sections
            .into_iter()
            .map(|(content, line)| json!({"content": content, "line_number": line}));
        Ok(json_text(Json::Array(sections.collect())))
    }
}

/// `xml_wrap_fragment(fragment, root_tag)`: the fragment in an element.
pub struct XmlWrapFragment;

impl Scalar for XmlWrapFragment {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let (Some(fragment), Some(tag)) = (row.text(0), row.text(1)) else {
            return Ok(Out::Null);
        };
        if !json::is_xml_name(tag) {
            return Err(Error::new(format!(
                "xml_wrap_fragment: '{tag}' is not a valid XML element name"
            )));
        }
        Ok(Out::Text(format!("<{tag}>{fragment}</{tag}>")))
    }
}

/// The XML declaration of a document as libxml2 writes it, with the encoding that the document declares.
fn declaration(text: &str) -> String {
    let declared = text
        .trim_start()
        .strip_prefix("<?xml")
        .and_then(|rest| rest.split_once("?>"))
        .map(|(d, _)| d);
    let encoding = declared.and_then(|declared| {
        let value = declared
            .split_once("encoding")?
            .1
            .trim_start()
            .strip_prefix('=')?
            .trim_start();
        let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        Some(value[1..].split(quote).next()?.to_owned())
    });
    match encoding {
        Some(encoding) => format!("<?xml version=\"1.0\" encoding=\"{encoding}\"?>"),
        None => "<?xml version=\"1.0\"?>".to_owned(),
    }
}

/// `xml_pretty_print(xml)` with an indentation of two spaces, `xml_minify(xml)` without whitespace between elements. A
/// text that is no XML stays as it is.
pub struct XmlLayout<const PRETTY: bool>;

impl<const PRETTY: bool> Scalar for XmlLayout<PRETTY> {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let Ok(document) = xml::parse(text) else {
            return Ok(Out::Text(text.to_owned()));
        };
        let mut out = declaration(text);
        let layout = if PRETTY { "  " } else { "" };
        if !PRETTY {
            out.push('\n');
        }
        document.write(&mut out, Document::ROOT, Some(layout));
        out.push('\n');
        Ok(Out::Text(out))
    }
}

/// `xml_stats(xml)`: counts of a document, as a JSON object.
pub struct XmlStats;

impl Scalar for XmlStats {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let (mut elements, mut attributes, mut max_depth, mut size) = (0, 0, 0, 0);
        let mut namespaces: Vec<&str> = vec![];
        let document = xml::parse(text).ok();
        if let Some(document) = &document {
            size = text.len();
            // The depth of each element, from 1 for the root element: one more where it has children
            let mut depths = vec![0usize; document.nodes.len()];
            for (id, node) in document.nodes.iter().enumerate() {
                let Data::Element(element) = &node.data else {
                    continue;
                };
                let depth = node.parent.map_or(0, |parent| depths[parent as usize]) + 1;
                depths[id] = depth;
                elements += 1;
                attributes += element.attributes.len();
                max_depth = max_depth.max(depth + usize::from(node.first_child.is_some()));
                if let Some(uri) = element.name.namespace.as_deref()
                    && !namespaces.contains(&uri)
                {
                    namespaces.push(uri);
                }
            }
        }
        Ok(json_text(json!({
            "element_count": elements,
            "attribute_count": attributes,
            "max_depth": max_depth,
            "size_bytes": size,
            "namespace_count": namespaces.len(),
        })))
    }
}

/// `xml_namespaces(xml)`: the prefixes of a document and their namespaces, as a JSON object; the default namespace has
/// the prefix "".
pub struct XmlNamespaces;

impl Scalar for XmlNamespaces {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let mut seen: Vec<(String, String)> = vec![];
        if let Ok(document) = xml::parse(text) {
            let mut add = |prefix: Option<&str>, uri: &str| {
                let pair = (prefix.unwrap_or_default().to_owned(), uri.to_owned());
                if !seen.contains(&pair) {
                    seen.push(pair);
                }
            };
            for node in &document.nodes {
                if let Data::Element(element) = &node.data {
                    if let Some(uri) = &element.name.namespace {
                        add(element.name.prefix.as_deref(), uri);
                    }
                    for (prefix, uri) in &element.declarations {
                        add(prefix.as_deref(), uri);
                    }
                }
            }
        }
        Ok(Out::Text(object(
            seen.iter().map(|(prefix, uri)| (prefix.as_str(), uri.as_str())),
        )))
    }
}

/// A JSON object with the keys in this order; a key twice keeps its first value.
fn object<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut keys: Vec<&str> = vec![];
    let mut out = String::from("{");
    for (key, value) in pairs {
        if keys.contains(&key) {
            continue;
        }
        if !keys.is_empty() {
            out.push(',');
        }
        keys.push(key);
        out.push_str(&format!("{}:{}", Json::from(key), Json::from(value)));
    }
    out.push('}');
    out
}

/// `xml_common_namespaces()`: well-known prefixes and their namespaces, as a JSON object.
pub struct XmlCommonNamespaces;

impl Scalar for XmlCommonNamespaces {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, _: &Row) -> Result<Out, Error> {
        Ok(Out::Text(object(xml::COMMON_NAMESPACES.iter().copied())))
    }
}

/// `xml_lookup_namespace(prefix)`: the namespace of a well-known prefix; NULL for others.
pub struct XmlLookupNamespace;

impl Scalar for XmlLookupNamespace {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let uri = row.text(0).and_then(|prefix| {
            let known = xml::COMMON_NAMESPACES
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(prefix));
            known.map(|(_, uri)| (*uri).to_owned())
        });
        Ok(uri.into())
    }
}

/// `xml_to_json(xml, force_list, attr_prefix, text_key, namespaces, xmlns_key, empty_elements)`: the document as JSON.
/// The options are constants; NULL or left out, they are upstream's defaults.
pub struct XmlToJson(Options);

impl Scalar for XmlToJson {
    const KIND: Kind = Kind::Json;

    fn new(arguments: &Arguments) -> Result<Self, Error> {
        let mut options = Options {
            force_list: arguments.constant_list(1)?,
            ..Options::default()
        };
        if let Some(prefix) = arguments.constant(2)? {
            options.attr_prefix = prefix;
        }
        if let Some(key) = arguments.constant(3)? {
            options.text_key = key;
        }
        if let Some(value) = arguments.constant(4)? {
            options.namespaces = Options::namespaces(&value).map_err(Error::new)?;
        }
        if let Some(key) = arguments.constant(5)? {
            options.xmlns_key = key;
        }
        if let Some(value) = arguments.constant(6)? {
            options.empty_elements = Options::empty_elements(&value).map_err(Error::new)?;
        }
        Ok(Self(options))
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        Ok(Out::Text(match xml::parse(text) {
            Ok(document) => json::xml_to_json(&document, &self.0),
            Err(_) => "{}".to_owned(),
        }))
    }
}

/// `json_to_xml(json)`: JSON as an XML document.
pub struct JsonToXml;

impl Scalar for JsonToXml {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        Ok(Out::Text(json::json_to_xml(text).map_err(Error::new)?))
    }
}

/// `to_xml(value, node_name)` and `xml(value)`: XML as it is, other text in an element, `xml` by default.
pub struct ToXml;

impl Scalar for ToXml {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(value) = row.text(0) else {
            return Ok(Out::Null);
        };
        let name = row.text(1).unwrap_or("xml");
        if !json::is_xml_name(name) {
            return Err(Error::new(format!("Invalid XML element name: '{name}'")));
        }
        if value.contains('<') && xml::is_well_formed(value) {
            return Ok(Out::Text(value.to_owned()));
        }
        let mut out = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{name}>");
        crate::dom::escape_text(&mut out, value);
        out.push_str(&format!("</{name}>\n"));
        Ok(Out::Text(out))
    }
}

/// `html_normalize(html)`: the document as a browser builds it, without whitespace between elements.
pub struct HtmlNormalize;

impl Scalar for HtmlNormalize {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let Ok(document) = html::parse(text) else {
            return Ok(Out::Text(text.to_owned()));
        };
        let mut out = String::new();
        document.write(&mut out, Document::ROOT, Some(""));
        Ok(Out::Text(out))
    }
}

/// `html_extract_links(html)`: the links with an `href`, as JSON objects.
pub struct HtmlExtractLinks;

impl Scalar for HtmlExtractLinks {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let mut links = vec![];
        if let Ok(document) = html::parse(text) {
            for id in 0..document.len() {
                let Some(element) = document.element(id).filter(|e| &*e.name.local == "a") else {
                    continue;
                };
                let Some(href) = element.attribute("href") else {
                    continue;
                };
                links.push(json!({
                    "text": document.string_value(NodeRef::Node(id)),
                    "href": href,
                    "title": element.attribute("title").filter(|title| !title.is_empty()),
                    "line_number": document.node(id).line,
                }));
            }
        }
        Ok(json_text(Json::Array(links)))
    }
}

/// A width or a height: an integer with optional whitespace around it, else NULL.
fn dimension(value: Option<&str>) -> Option<i64> {
    value?.trim().parse().ok()
}

/// `html_extract_images(html)`: the images, as JSON objects.
pub struct HtmlExtractImages;

impl Scalar for HtmlExtractImages {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let mut images = vec![];
        if let Ok(document) = html::parse(text) {
            for id in 0..document.len() {
                let Some(element) = document.element(id).filter(|e| &*e.name.local == "img") else {
                    continue;
                };
                images.push(json!({
                    "alt": element.attribute("alt").unwrap_or_default(),
                    "src": element.attribute("src").unwrap_or_default(),
                    "title": element.attribute("title").filter(|title| !title.is_empty()),
                    "width": dimension(element.attribute("width")),
                    "height": dimension(element.attribute("height")),
                    "line_number": document.node(id).line,
                }));
            }
        }
        Ok(json_text(Json::Array(images)))
    }
}

/// `html_extract_table_rows(html)`: every cell of the tables, as JSON objects.
pub struct HtmlExtractTableRows;

impl Scalar for HtmlExtractTableRows {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let mut cells = vec![];
        for (index, table) in crate::tables::tables(text).iter().enumerate() {
            let rows = table.rows.len() as i64;
            let kinds = [
                ("header", &vec![table.headers.clone()]),
                ("data", &table.rows),
                ("footer", &table.footers),
            ];
            let mut row_index = 0;
            for (kind, rows_of_kind) in kinds {
                for cells_of_row in rows_of_kind {
                    if kind != "header" {
                        row_index += 1;
                    }
                    for (column, cell) in cells_of_row.iter().enumerate() {
                        cells.push(json!({
                            "table_index": index,
                            "row_type": kind,
                            "row_index": row_index,
                            "column_index": column,
                            "cell_value": cell,
                            "line_number": table.line,
                            "num_columns": table.headers.len(),
                            "num_rows": rows,
                        }));
                    }
                }
            }
        }
        Ok(json_text(Json::Array(cells)))
    }
}

/// `html_extract_tables_json(html)`: the tables with their headers, rows and records, as JSON objects.
pub struct HtmlExtractTablesJson;

impl Scalar for HtmlExtractTablesJson {
    const KIND: Kind = Kind::Json;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        let Some(text) = row.text(0) else {
            return Ok(Out::Null);
        };
        let mut tables = vec![];
        for (index, table) in crate::tables::tables(text).iter().enumerate() {
            let records: Vec<Json> = table
                .rows
                .iter()
                .map(|row| {
                    let pairs = table
                        .headers
                        .iter()
                        .zip(row)
                        .map(|(header, cell)| (header.as_str(), cell.as_str()));
                    serde_json::from_str(&object(pairs)).unwrap_or_default()
                })
                .collect();
            let mut table_json = json!({
                "headers": table.headers,
                "rows": table.rows,
                "records": records,
            });
            if !table.footers.is_empty() {
                table_json["footers"] = json!(table.footers);
            }
            table_json["metadata"] = json!({
                "line_number": table.line,
                "num_columns": table.headers.len(),
                "num_rows": table.rows.len(),
            });
            let columns: Vec<Json> = (table.headers.iter().enumerate())
                .map(|(index, name)| json!({"name": name, "index": index, "type": "string"}))
                .collect();
            tables.push(json!({
                "table_index": index,
                "line_number": table.line,
                "num_columns": table.headers.len(),
                "num_rows": table.rows.len(),
                "headers": table.headers,
                "table_data": table.rows,
                "table_json": table_json,
                "json_structure": {
                    "table_name": format!("table_{index}"),
                    "columns": columns,
                    "row_count": table.rows.len(),
                    "source_line": table.line,
                },
            }));
        }
        Ok(json_text(Json::Array(tables)))
    }
}

/// `html_escape(text)`.
pub struct HtmlEscape;

impl Scalar for HtmlEscape {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        Ok(row.text(0).map(html::escape).into())
    }
}

/// `html_unescape(text)`.
pub struct HtmlUnescape;

impl Scalar for HtmlUnescape {
    const KIND: Kind = Kind::Varchar;

    fn new(_: &Arguments) -> Result<Self, Error> {
        Ok(Self)
    }

    fn row(&mut self, row: &Row) -> Result<Out, Error> {
        Ok(row.text(0).map(html::unescape).into())
    }
}
