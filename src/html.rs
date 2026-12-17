//! Parses HTML with html5ever into a [`Document`], as browsers do: missing tags like `html`, `body` and `tbody` are
//! added. Elements have no namespace, as in libxml2, so `//p` finds paragraphs.
//!
//! The tree sink follows `markup5ever_rcdom` (MIT or Apache-2.0, the html5ever Project Developers): nodes that the tree
//! builder can still move, then a copy in document order with the line of each node.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute as HtmlAttribute, ExpandedName, ParseOpts, QualName, ns, parse_document};

use crate::dom::{Attribute, Data, Document, Element, Id, Name};
use crate::xml::MAX_DEPTH;

type Handle = Rc<SinkNode>;

enum SinkData {
    Document,
    Doctype,
    Text(RefCell<StrTendril>),
    Comment(StrTendril),
    Instruction(StrTendril, StrTendril),
    Element {
        name: QualName,
        attributes: RefCell<Vec<HtmlAttribute>>,
        template: Option<Handle>,
    },
}

struct SinkNode {
    data: SinkData,
    line: u32,
    parent: Cell<Option<Weak<SinkNode>>>,
    children: RefCell<Vec<Handle>>,
}

struct Sink {
    document: Handle,
    line: Cell<u32>,
}

impl Sink {
    fn node(&self, data: SinkData) -> Handle {
        Rc::new(SinkNode {
            data,
            line: self.line.get(),
            parent: Cell::new(None),
            children: RefCell::new(vec![]),
        })
    }

    fn text(&self, text: StrTendril) -> Handle {
        self.node(SinkData::Text(RefCell::new(text)))
    }
}

fn parent_of(target: &Handle) -> Option<(Handle, usize)> {
    let weak = target.parent.take()?;
    let parent = weak.upgrade().expect("a dangling parent");
    target.parent.set(Some(weak));
    let index = parent
        .children
        .borrow()
        .iter()
        .position(|child| Rc::ptr_eq(child, target))?;
    Some((parent, index))
}

fn detach(target: &Handle) {
    if let Some((parent, index)) = parent_of(target) {
        parent.children.borrow_mut().remove(index);
        target.parent.set(None);
    }
}

fn append_child(parent: &Handle, child: Handle) {
    let previous = child.parent.replace(Some(Rc::downgrade(parent)));
    debug_assert!(previous.is_none(), "a child with a parent");
    parent.children.borrow_mut().push(child);
}

/// Appends text to a text node; false if the node is no text.
fn extend_text(node: &Handle, text: &StrTendril) -> bool {
    match &node.data {
        SinkData::Text(content) => {
            content.borrow_mut().push_slice(text);
            true
        }
        _ => false,
    }
}

impl TreeSink for Sink {
    type Handle = Handle;
    type Output = Handle;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> Handle {
        self.document
    }

    fn parse_error(&self, _message: Cow<'static, str>) {}

    fn get_document(&self) -> Handle {
        self.document.clone()
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        match &target.data {
            SinkData::Element { name, .. } => name.expanded(),
            _ => panic!("not an element"),
        }
    }

    fn create_element(&self, name: QualName, attributes: Vec<HtmlAttribute>, flags: ElementFlags) -> Handle {
        let template = flags.template.then(|| self.node(SinkData::Document));
        self.node(SinkData::Element {
            name,
            attributes: RefCell::new(attributes),
            template,
        })
    }

    fn create_comment(&self, text: StrTendril) -> Handle {
        self.node(SinkData::Comment(text))
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        self.node(SinkData::Instruction(target, data))
    }

    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        let child = match child {
            NodeOrText::AppendText(text) => {
                if parent
                    .children
                    .borrow()
                    .last()
                    .is_some_and(|last| extend_text(last, &text))
                {
                    return;
                }
                self.text(text)
            }
            NodeOrText::AppendNode(node) => node,
        };
        append_child(parent, child);
    }

    fn append_based_on_parent_node(&self, element: &Handle, previous: &Handle, child: NodeOrText<Handle>) {
        let parent = element.parent.take();
        let has_parent = parent.is_some();
        element.parent.set(parent);
        match has_parent {
            true => self.append_before_sibling(element, child),
            false => self.append(previous, child),
        }
    }

    fn append_doctype_to_document(&self, _name: StrTendril, _public: StrTendril, _system: StrTendril) {
        append_child(&self.document, self.node(SinkData::Doctype));
    }

    fn get_template_contents(&self, target: &Handle) -> Handle {
        match &target.data {
            SinkData::Element {
                template: Some(contents),
                ..
            } => contents.clone(),
            _ => panic!("not a template"),
        }
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        Rc::ptr_eq(x, y)
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Handle, child: NodeOrText<Handle>) {
        let (parent, index) = parent_of(sibling).expect("a sibling without a parent");
        let child = match child {
            NodeOrText::AppendText(text) => {
                if index > 0 && extend_text(&parent.children.borrow()[index - 1], &text) {
                    return;
                }
                self.text(text)
            }
            NodeOrText::AppendNode(node) => node,
        };
        detach(&child);
        child.parent.set(Some(Rc::downgrade(&parent)));
        parent.children.borrow_mut().insert(index, child);
    }

    fn add_attrs_if_missing(&self, target: &Handle, attributes: Vec<HtmlAttribute>) {
        let SinkData::Element {
            attributes: existing, ..
        } = &target.data
        else {
            return;
        };
        let mut existing = existing.borrow_mut();
        let names: HashSet<QualName> = existing.iter().map(|a| a.name.clone()).collect();
        existing.extend(attributes.into_iter().filter(|a| !names.contains(&a.name)));
    }

    fn remove_from_parent(&self, target: &Handle) {
        detach(target);
    }

    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        let children = std::mem::take(&mut *node.children.borrow_mut());
        for child in &children {
            child.parent.set(Some(Rc::downgrade(new_parent)));
        }
        new_parent.children.borrow_mut().extend(children);
    }

    fn set_current_line(&self, line: u64) {
        self.line.set(u32::try_from(line).unwrap_or(u32::MAX));
    }
}

/// Parses a document. Every text is HTML, but a tree deeper than that of libxml2 is an error.
pub fn parse(text: &str) -> Result<Document, String> {
    let sink = Sink {
        document: Rc::new(SinkNode {
            data: SinkData::Document,
            line: 1,
            parent: Cell::new(None),
            children: RefCell::new(vec![]),
        }),
        line: Cell::new(1),
    };
    let root = parse_document(sink, ParseOpts::default()).one(text);
    let mut document = Document::new(true);
    // Iterative, as deep documents would exhaust the stack: the nodes to copy with the parent of their copy, in reverse
    let mut pending: Vec<(Handle, Id, usize)> = children(&root).into_iter().rev().map(|child| (child, 0, 1)).collect();
    while let Some((node, parent, depth)) = pending.pop() {
        if matches!(node.data, SinkData::Element { .. }) && depth > MAX_DEPTH + 1 {
            drop_iteratively(root);
            return Err(format!("the document is nested deeper than {MAX_DEPTH} levels"));
        }
        let data = match &node.data {
            SinkData::Document | SinkData::Doctype => continue,
            SinkData::Text(text) => Data::Text(text.borrow().to_string()),
            SinkData::Comment(text) => Data::Comment(text.to_string()),
            SinkData::Instruction(target, value) => Data::Instruction {
                target: target.to_string(),
                value: value.to_string(),
            },
            SinkData::Element { name, attributes, .. } => Data::Element(element(name, &attributes.borrow())),
        };
        let id = document.append(parent, data, node.line);
        pending.extend(children(&node).into_iter().rev().map(|child| (child, id, depth + 1)));
    }
    document.finish();
    drop_iteratively(root);
    Ok(document)
}

/// The children of a node, and the contents of a template.
fn children(node: &Handle) -> Vec<Handle> {
    let mut children = node.children.borrow().clone();
    if let SinkData::Element {
        template: Some(contents),
        ..
    } = &node.data
    {
        children.extend(contents.children.borrow().iter().cloned());
    }
    children
}

/// Drops the tree without recursion, which deep documents would need.
fn drop_iteratively(root: Handle) {
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        nodes.extend(std::mem::take(&mut *node.children.borrow_mut()));
        if let SinkData::Element {
            template: Some(contents),
            ..
        } = &node.data
        {
            nodes.extend(std::mem::take(&mut *contents.children.borrow_mut()));
        }
    }
}

fn element(name: &QualName, attributes: &[HtmlAttribute]) -> Element {
    let attribute = |attribute: &HtmlAttribute| Attribute {
        name: Name {
            prefix: attribute.name.prefix.as_ref().map(|prefix| prefix.to_string().into()),
            local: attribute.name.local.to_string().into(),
            namespace: None,
        },
        value: attribute.value.to_string(),
    };
    let foreign = name.ns != ns!(html);
    Element {
        name: Name {
            prefix: name
                .prefix
                .as_ref()
                .filter(|_| foreign)
                .map(|prefix| prefix.to_string().into()),
            local: name.local.to_string().into(),
            namespace: None,
        },
        attributes: attributes.iter().map(attribute).collect(),
        declarations: vec![],
    }
}

/// Escapes text for HTML: `&`, `<`, `>`, `"` and carriage returns, as upstream does after libxml2.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// Decodes the character references of text, as an HTML parser decodes those in the text of `body`: named ones also
/// without the semicolon where browsers accept that, and CR LF becomes LF. Markup stays as it is.
pub fn unescape(text: &str) -> String {
    if !text.contains(['&', '\r', '\0']) {
        return text.to_owned();
    }
    let escaped = text.replace('<', "&lt;");
    let Ok(document) = parse(&format!("<body>{escaped}")) else {
        return text.to_owned();
    };
    let body = document.root_element().and_then(|html| {
        document
            .element_children(html)
            .find(|child| is_named(&document, *child, "body"))
    });
    match body {
        Some(body) => document.string_value(crate::dom::NodeRef::Node(body)),
        None => text.to_owned(),
    }
}

pub fn is_named(document: &Document, id: Id, name: &str) -> bool {
    document.element(id).is_some_and(|element| &*element.name.local == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::NodeRef;

    #[test]
    fn builds_the_tree_of_a_browser() {
        let document = parse("<p>a<b>b</b></p>\n<table><tr><td>1</td></tr></table>").unwrap();
        let html = document.root_element().unwrap();
        assert_eq!(
            document.serialize(NodeRef::Node(html)),
            "<html><head></head><body><p>a<b>b</b></p>\n<table><tbody><tr><td>1</td></tr></tbody></table></body></html>"
        );
        let lines: Vec<u32> = document.descendants(html).map(|id| document.node(id).line).collect();
        assert_eq!(lines.last(), Some(&2), "the text of td is on the second line");
    }

    #[test]
    fn rejects_deep_documents() {
        assert!(parse(&"<div>".repeat(200)).is_ok());
        assert!(
            parse(&"<div>".repeat(10_000)).is_err(),
            "the tree is dropped without recursion"
        );
    }

    #[test]
    fn escapes_and_unescapes() {
        assert_eq!(
            escape("<p class=\"a\">Tom & Jerry</p>"),
            "&lt;p class=&quot;a&quot;&gt;Tom &amp; Jerry&lt;/p&gt;"
        );
        assert_eq!(
            unescape("&lt;p&gt;Caf&eacute; &amp; r&eacute;sum&eacute;&lt;/p&gt;"),
            "<p>Café & résumé</p>"
        );
        assert_eq!(unescape("see </body> rest"), "see </body> rest");
        assert_eq!(unescape("&amp;lt; &#60;b&#x3e;"), "&lt; <b>");
        assert_eq!(
            unescape("<!-- c -->&lt;<script>x</script>"),
            "<!-- c --><<script>x</script>"
        );
        assert_eq!(unescape("a\r\nb"), "a\nb");
    }
}
