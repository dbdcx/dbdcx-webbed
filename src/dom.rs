//! The tree of a parsed XML or HTML document, which XPath, the extraction functions and the readers share.
//!
//! The nodes are in document order: a node's descendants are the nodes from the one after it to the end of its subtree.
//! XML comes from roxmltree, HTML from html5ever (html.rs).

use std::fmt::Write;
use std::rc::Rc;

pub type Id = u32;

/// The XML namespace, which every document declares implicitly.
pub const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// A name as written, with the namespace that its prefix stands for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Name {
    pub prefix: Option<Box<str>>,
    pub local: Box<str>,
    pub namespace: Option<Rc<str>>,
}

impl Name {
    /// `prefix:local`, or the local name.
    pub fn qualified(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.local),
            None => self.local.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Attribute {
    pub name: Name,
    pub value: String,
}

#[derive(Clone, Debug, Default)]
pub struct Element {
    pub name: Name,
    pub attributes: Vec<Attribute>,
    /// The namespaces that the element declares, by their prefix; None for the default namespace
    pub declarations: Vec<(Option<Box<str>>, Rc<str>)>,
}

impl Element {
    pub fn attribute(&self, local: &str) -> Option<&str> {
        let attribute = self
            .attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && &*a.name.local == local);
        attribute.map(|a| a.value.as_str())
    }
}

#[derive(Clone, Debug)]
pub enum Data {
    Root,
    Element(Element),
    Text(String),
    Comment(String),
    Instruction { target: String, value: String },
}

#[derive(Clone, Debug)]
pub struct Node {
    pub parent: Option<Id>,
    pub first_child: Option<Id>,
    pub last_child: Option<Id>,
    pub next: Option<Id>,
    pub previous: Option<Id>,
    /// The node after the last one of the subtree
    pub end: Id,
    /// From 1; 0 if unknown
    pub line: u32,
    pub data: Data,
}

/// A node of an XPath node-set: a node of the tree, or an attribute of an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeRef {
    Node(Id),
    /// The element and the position of the attribute
    Attribute(Id, u32),
}

impl NodeRef {
    /// Orders nodes in document order: an element, its attributes, its children.
    pub fn key(self) -> (Id, u32) {
        match self {
            NodeRef::Node(id) => (id, 0),
            NodeRef::Attribute(id, index) => (id, index + 1),
        }
    }
}

pub struct Document {
    pub nodes: Vec<Node>,
    /// Whether the document is HTML: then elements have no namespace
    pub html: bool,
}

impl Document {
    pub const ROOT: Id = 0;

    pub fn new(html: bool) -> Self {
        let mut document = Self { nodes: vec![], html };
        document.push(None, Data::Root, 1);
        document
    }

    /// Appends a node as the last child of a parent. Nodes must be appended in document order.
    pub fn append(&mut self, parent: Id, data: Data, line: u32) -> Id {
        let id = self.push(Some(parent), data, line);
        let previous = self.nodes[parent as usize].last_child.replace(id);
        match previous {
            Some(previous) => {
                self.nodes[previous as usize].next = Some(id);
                self.nodes[id as usize].previous = Some(previous);
            }
            None => self.nodes[parent as usize].first_child = Some(id),
        }
        id
    }

    fn push(&mut self, parent: Option<Id>, data: Data, line: u32) -> Id {
        let id = self.nodes.len() as Id;
        self.nodes.push(Node {
            parent,
            first_child: None,
            last_child: None,
            next: None,
            previous: None,
            end: id + 1,
            line,
            data,
        });
        id
    }

    /// Sets where the subtrees end, once every node is appended.
    pub fn finish(&mut self) {
        for id in (0..self.nodes.len()).rev() {
            if let Some(last) = self.nodes[id].last_child {
                self.nodes[id].end = self.nodes[last as usize].end;
            }
        }
    }

    pub fn node(&self, id: Id) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn len(&self) -> Id {
        self.nodes.len() as Id
    }

    pub fn element(&self, id: Id) -> Option<&Element> {
        match &self.node(id).data {
            Data::Element(element) => Some(element),
            _ => None,
        }
    }

    /// The first element child of the root.
    pub fn root_element(&self) -> Option<Id> {
        self.children(Self::ROOT).find(|child| self.element(*child).is_some())
    }

    pub fn children(&self, id: Id) -> Children<'_> {
        Children {
            document: self,
            next: self.node(id).first_child,
        }
    }

    pub fn element_children(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        self.children(id).filter(|child| self.element(*child).is_some())
    }

    /// The descendants in document order.
    pub fn descendants(&self, id: Id) -> std::ops::Range<Id> {
        id + 1..self.node(id).end
    }

    /// The text of the text children, which in HTML and XML without CDATA is the direct text.
    pub fn direct_text(&self, id: Id) -> String {
        let mut text = String::new();
        for child in self.children(id) {
            if let Data::Text(content) = &self.node(child).data {
                text.push_str(content);
            }
        }
        text
    }

    /// The string-value of XPath: the text of the descendants of an element or the root.
    pub fn string_value(&self, node: NodeRef) -> String {
        match node {
            NodeRef::Attribute(id, index) => match &self.node(id).data {
                Data::Element(element) => element.attributes[index as usize].value.clone(),
                _ => String::new(),
            },
            NodeRef::Node(id) => match &self.node(id).data {
                Data::Root | Data::Element(_) => {
                    let mut text = String::new();
                    for descendant in self.descendants(id) {
                        if let Data::Text(content) = &self.node(descendant).data {
                            text.push_str(content);
                        }
                    }
                    text
                }
                Data::Text(content) | Data::Comment(content) => content.clone(),
                Data::Instruction { value, .. } => value.clone(),
            },
        }
    }

    /// The node as markup: an element with its descendants, as `<a b="c">d</a>`. An attribute is `b="c"`.
    pub fn serialize(&self, node: NodeRef) -> String {
        let mut out = String::new();
        match node {
            NodeRef::Attribute(id, index) => {
                if let Some(element) = self.element(id) {
                    let attribute = &element.attributes[index as usize];
                    write_attribute(&mut out, &attribute.name.qualified(), &attribute.value);
                }
            }
            NodeRef::Node(id) => self.write(&mut out, id, None),
        }
        out
    }

    /// Writes a subtree. With `layout`, whitespace between elements is dropped, and with an indentation the elements of
    /// elements without text are on lines of their own. Iterative, so deep documents do not exhaust the stack.
    pub fn write(&self, out: &mut String, id: Id, layout: Option<&str>) {
        enum Step {
            Open(Id, usize),
            Close(Id, usize),
        }
        let mut steps = vec![Step::Open(id, 0)];
        while let Some(step) = steps.pop() {
            match step {
                Step::Open(current, depth) => {
                    let node = self.node(current);
                    if let Some(indent) = layout {
                        if matches!(&node.data, Data::Text(text) if text.trim().is_empty())
                            && !self.has_text(node.parent)
                        {
                            continue;
                        }
                        let top = matches!(node.data, Data::Root);
                        if !indent.is_empty() && !top && !out.is_empty() && !self.has_text(node.parent) {
                            out.push('\n');
                            out.push_str(&indent.repeat(depth));
                        }
                    }
                    match &node.data {
                        Data::Root => {}
                        Data::Element(element) => {
                            self.start_tag(out, element);
                            if node.first_child.is_none() {
                                out.push_str(match self.html {
                                    true if is_void(&element.name.local) => ">",
                                    true => "",
                                    false => "/>",
                                });
                                if !self.html || is_void(&element.name.local) {
                                    continue;
                                }
                            } else {
                                out.push('>');
                            }
                            steps.push(Step::Close(current, depth));
                        }
                        Data::Text(text) => match self.html && self.raw_text_parent(current) {
                            true => out.push_str(text),
                            false => escape_text(out, text),
                        },
                        Data::Comment(text) => {
                            let _ = write!(out, "<!--{text}-->");
                        }
                        Data::Instruction { target, value } => match value.is_empty() {
                            true => {
                                let _ = write!(out, "<?{target}?>");
                            }
                            false => {
                                let _ = write!(out, "<?{target} {value}?>");
                            }
                        },
                    }
                    let children: Vec<Id> = self.children(current).collect();
                    let depth = depth + usize::from(matches!(node.data, Data::Element(_)));
                    steps.extend(children.into_iter().rev().map(|child| Step::Open(child, depth)));
                }
                Step::Close(current, depth) => {
                    let Some(element) = self.element(current) else {
                        continue;
                    };
                    if self.html && self.node(current).first_child.is_none() {
                        out.push('>');
                    }
                    let indented = layout.is_some_and(|indent| !indent.is_empty());
                    if indented && !self.has_text(Some(current)) && self.element_children(current).next().is_some() {
                        out.push('\n');
                        out.push_str(&layout.unwrap_or_default().repeat(depth));
                    }
                    let _ = write!(out, "</{}>", element.name.qualified());
                }
            }
        }
    }

    fn start_tag(&self, out: &mut String, element: &Element) {
        out.push('<');
        out.push_str(&element.name.qualified());
        for (prefix, uri) in &element.declarations {
            let name = match prefix {
                Some(prefix) => format!("xmlns:{prefix}"),
                None => "xmlns".to_owned(),
            };
            out.push(' ');
            write_attribute(out, &name, uri);
        }
        for attribute in &element.attributes {
            out.push(' ');
            write_attribute(out, &attribute.name.qualified(), &attribute.value);
        }
    }

    /// Whether a node has text that is not only whitespace among its children: then layout keeps its content as it is.
    fn has_text(&self, id: Option<Id>) -> bool {
        let Some(id) = id else {
            return false;
        };
        self.children(id)
            .any(|child| matches!(&self.node(child).data, Data::Text(text) if !text.trim().is_empty()))
    }

    /// Whether the parent of a text is an HTML element whose text is not escaped, e.g. `script`.
    fn raw_text_parent(&self, id: Id) -> bool {
        let parent = self.node(id).parent.and_then(|parent| self.element(parent));
        parent.is_some_and(|parent| {
            matches!(
                &*parent.name.local,
                "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"
            )
        })
    }

    /// Prefixes and namespaces in scope at the root element, then those declared below it, the first declaration of a
    /// prefix winning: those that XPath expressions can use.
    pub fn namespaces(&self) -> Vec<(Box<str>, Rc<str>)> {
        let mut namespaces: Vec<(Box<str>, Rc<str>)> = vec![];
        let Some(root) = self.root_element() else {
            return namespaces;
        };
        for id in std::iter::once(root).chain(self.descendants(root)) {
            if let Some(element) = self.element(id) {
                for (prefix, uri) in &element.declarations {
                    if let Some(prefix) = prefix
                        && !namespaces.iter().any(|(known, _)| known == prefix)
                    {
                        namespaces.push((prefix.clone(), uri.clone()));
                    }
                }
            }
        }
        namespaces
    }
}

pub struct Children<'a> {
    document: &'a Document,
    next: Option<Id>,
}

impl Iterator for Children<'_> {
    type Item = Id;

    fn next(&mut self) -> Option<Id> {
        let id = self.next?;
        self.next = self.document.node(id).next;
        Some(id)
    }
}

/// HTML elements without end tags.
pub fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
            | "basefont"
            | "bgsound"
            | "frame"
            | "keygen"
            | "param"
    )
}

pub fn escape_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn write_attribute(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push_str("=\"");
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c => out.push(c),
        }
    }
    out.push('"');
}
