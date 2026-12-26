//! The extension through `dbdcx-driver`. Most cases and their expected results are those of upstream's tests,
//! test/sql/*.test of duckdb_webbed (MIT License, Copyright (c) 2024-2026 Teague Sterling), and so are the documents
//! of the readers, from its test/xml and test/html.

use std::sync::{Arc, LazyLock};

use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::{Date32Type, Float64Type, Int32Type, Int64Type};
use dbdcx::arrow_array::{Array, ArrayRef, ListArray, RecordBatch, StringArray};
use dbdcx::arrow_ipc::writer::StreamWriter;
use dbdcx::arrow_schema::{DataType, Field, Schema};
use dbdcx_driver::{Argument, Call, Extension, ExternalSourceFile, Kind, Output};

static WEBBED: LazyLock<Extension> = LazyLock::new(|| {
    let path = std::env::var_os("WEBBED_WASM").expect("WEBBED_WASM is set by bazel test");
    Extension::load_file(path).unwrap()
});

fn text(value: &str) -> Argument {
    Argument::Text(value.to_owned())
}

fn list(values: &[&str]) -> Argument {
    let values = StringArray::from(values.to_vec());
    let field = Arc::new(Field::new("element", DataType::Utf8, true));
    let offsets = dbdcx::arrow_buffer::OffsetBuffer::from_lengths([values.len()]);
    Argument::Constant(Arc::new(ListArray::new(field, offsets, Arc::new(values), None)))
}

/// An Arrow stream with one batch of columns of strings, the varying arguments of a scalar function.
fn input(columns: Vec<(&str, Vec<Option<&str>>)>) -> Argument {
    let fields: Vec<Field> = columns
        .iter()
        .map(|(name, _)| Field::new(*name, DataType::Utf8, true))
        .collect();
    let schema = Arc::new(Schema::new(fields));
    let arrays: Vec<ArrayRef> = columns
        .into_iter()
        .map(|(_, values)| Arc::new(StringArray::from(values)) as ArrayRef)
        .collect();
    let batch = RecordBatch::try_new(schema.clone(), arrays).unwrap();
    let mut stream = vec![];
    let mut writer = StreamWriter::try_new(&mut stream, &schema).unwrap();
    writer.write(&batch).unwrap();
    writer.finish().unwrap();
    drop(writer);
    Argument::Input(stream)
}

/// Calls a scalar function on rows of its first argument; the other arguments are constants.
fn call_rows(function: &str, first: &[Option<&str>], rest: Vec<Argument>) -> Result<ArrayRef, String> {
    let mut call = Call::new(Kind::Scalar, function);
    call.arguments.push(input(vec![("value", first.to_vec())]));
    call.arguments.extend(rest);
    let output = WEBBED.run(&call, &()).map_err(|e| e.0)?;
    Ok(output.one_batch().unwrap().column(0).clone())
}

/// The result of a scalar function for one row, as text: lists as `[a, b]`, NULL as `NULL`.
fn scalar(function: &str, first: &str, rest: Vec<Argument>) -> String {
    let array = call_rows(function, &[Some(first)], rest).unwrap_or_else(|e| panic!("{function}: {e}"));
    render(array.as_ref(), 0)
}

fn scalar_error(function: &str, first: &str, rest: Vec<Argument>) -> String {
    match call_rows(function, &[Some(first)], rest) {
        Ok(array) => panic!("{function} returned {}", render(array.as_ref(), 0)),
        Err(error) => error,
    }
}

/// The items of a list result of one row.
fn items(function: &str, first: &str, rest: Vec<Argument>) -> Vec<Option<String>> {
    let array = call_rows(function, &[Some(first)], rest).unwrap_or_else(|e| panic!("{function}: {e}"));
    let values = array.as_list::<i32>().value(0);
    (0..values.len())
        .map(|at| (!values.is_null(at)).then(|| render(values.as_ref(), at)))
        .collect()
}

fn json(function: &str, first: &str, rest: Vec<Argument>) -> serde_json::Value {
    serde_json::from_str(&scalar(function, first, rest)).unwrap()
}

/// A value as DuckDB's tests print it.
fn render(array: &dyn Array, at: usize) -> String {
    if array.is_null(at) {
        return "NULL".to_owned();
    }
    match array.data_type() {
        DataType::Utf8 => array.as_string::<i32>().value(at).to_owned(),
        DataType::Boolean => array.as_boolean().value(at).to_string(),
        DataType::Int32 => array.as_primitive::<Int32Type>().value(at).to_string(),
        DataType::Int64 => array.as_primitive::<Int64Type>().value(at).to_string(),
        DataType::Float64 => array.as_primitive::<Float64Type>().value(at).to_string(),
        DataType::Date32 => array
            .as_primitive::<Date32Type>()
            .value_as_date(at)
            .unwrap()
            .to_string(),
        DataType::List(_) => {
            let values = array.as_list::<i32>().value(at);
            let items: Vec<String> = (0..values.len()).map(|item| render(values.as_ref(), item)).collect();
            format!("[{}]", items.join(", "))
        }
        other => format!("<{other}>"),
    }
}

fn some(values: &[&str]) -> Vec<Option<String>> {
    values.iter().map(|value| Some(value.to_string())).collect()
}

/// Calls a table function.
fn table(function: &str, arguments: Vec<Argument>) -> Result<Output, String> {
    let mut call = Call::new(Kind::Table, function);
    call.arguments = arguments;
    call.parallelism = 4;
    let output = WEBBED.run(&call, &()).map_err(|e| e.0)?;
    assert_eq!(output.live_external_sources, 0, "every reader is dropped");
    Ok(output)
}

/// The rows of a table function as text, tab-separated, in the order of the output.
fn rows(output: &Output) -> Vec<String> {
    let mut rows = vec![];
    for batch in output.batches().unwrap() {
        for row in 0..batch.num_rows() {
            let values: Vec<String> = batch
                .columns()
                .iter()
                .map(|column| render(column.as_ref(), row))
                .collect();
            rows.push(values.join("\t"));
        }
    }
    rows
}

/// The columns of a table function with their types.
fn types(output: &Output) -> Vec<String> {
    let batches = output.batches().unwrap();
    let schema = batches.first().map(|batch| batch.schema()).expect("a batch");
    let field = |field: &Arc<Field>| {
        let json = field.metadata().get("dbdcx:type").is_some_and(|kind| kind == "JSON");
        let kind = match field.data_type() {
            DataType::Utf8 if json => "JSON".to_owned(),
            DataType::Utf8 => "VARCHAR".to_owned(),
            DataType::Int32 => "INTEGER".to_owned(),
            DataType::Int64 => "BIGINT".to_owned(),
            DataType::Float64 => "DOUBLE".to_owned(),
            DataType::Boolean => "BOOLEAN".to_owned(),
            DataType::Date32 => "DATE".to_owned(),
            DataType::List(item) if item.data_type() == &DataType::Utf8 => "VARCHAR[]".to_owned(),
            other => format!("{other}"),
        };
        format!("{} {kind}", field.name())
    };
    schema.fields().iter().map(field).collect()
}

fn file(path: &str, content: &str) -> ExternalSourceFile {
    ExternalSourceFile::new(path, content.as_bytes().to_vec())
}

// Documents of upstream's test/xml and test/html

const SIMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<books>
  <book id="1" available="true">
    <title>Database Systems</title>
    <author>John Smith</author>
    <price>49.99</price>
    <published>2024-01-15</published>
  </book>
  <book id="2" available="false">
    <title>XML Processing</title>
    <author>Jane Doe</author>
    <price>39.95</price>
    <published>2023-12-01</published>
  </book>
</books>"#;

const RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>Tech News Feed</title>
    <link>https://example.com/feed</link>
    <item>
      <title>First Article</title>
      <link>https://example.com/articles/first</link>
      <pubDate>Mon, 01 Jan 2024 10:00:00 GMT</pubDate>
      <guid>article-1</guid>
    </item>
    <item>
      <title>Second Article</title>
      <link>https://example.com/articles/second</link>
      <pubDate>Mon, 01 Jan 2024 11:00:00 GMT</pubDate>
      <guid>article-2</guid>
    </item>
    <item>
      <title>Third Article</title>
      <link>https://example.com/articles/third</link>
      <pubDate>Mon, 01 Jan 2024 12:00:00 GMT</pubDate>
      <guid>article-3</guid>
    </item>
  </channel>
</rss>"#;

const SKILLS: &str = r#"<?xml version="1.0"?>
<employees>
  <employee>
    <id>1</id>
    <name>Alice Johnson</name>
    <skills><skill>Python</skill><skill>SQL</skill><skill>DuckDB</skill></skills>
  </employee>
  <employee>
    <id>2</id>
    <name>Bob Smith</name>
    <skills><skill>Java</skill><skill>C++</skill></skills>
  </employee>
  <employee>
    <id>3</id>
    <name>Carol White</name>
    <skills><skill>JavaScript</skill></skills>
  </employee>
</employees>"#;

const ATTRIBUTE_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<catalog>
  <product>
    <name>Widget</name>
    <price currency="USD">19.99</price>
    <count unit="items">42</count>
  </product>
  <product>
    <name>Gadget</name>
    <price currency="EUR">29.99</price>
    <count unit="boxes">7</count>
  </product>
</catalog>"#;

const EMPLOYEES_HTML: &str = r#"<!DOCTYPE html>
<html>
<body>
    <employees>
        <employee>
            <id>1</id>
            <name>Alice</name>
            <age>28</age>
            <salary>75000.50</salary>
            <active>true</active>
        </employee>
        <employee>
            <id>2</id>
            <name>Bob</name>
            <age>35</age>
            <salary>85000.00</salary>
            <active>false</active>
        </employee>
    </employees>
</body>
</html>"#;

// Scalar functions: validity

#[test]
fn xml_valid_checks_well_formedness() {
    let valid = |xml: &str| scalar("xml_valid", xml, vec![]);
    for xml in [
        "<test>valid</test>",
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><root><item>test</item></root>",
        "<root xmlns:ns=\"http://example.com\"><ns:item>test</ns:item></root>",
        "<root><![CDATA[This is some CDATA content with <special> characters]]></root>",
        "<!-- This is a comment --><root><!-- Another comment --><item>test</item></root>",
        "<?xml version=\"1.0\"?><?xml-stylesheet type=\"text/xsl\" href=\"style.xsl\"?><root><item>test</item></root>",
        "<root><item>Content with &amp; &lt; &gt; &quot; &apos; entities</item></root>",
        "<root><item>Unicode: αβγδε 中文 русский العربية</item></root>",
    ] {
        assert_eq!(valid(xml), "true", "{xml}");
    }
    for xml in [
        "<invalid><unclosed>",
        "<root><item>test</root>",
        "<root><item test</item></root>",
        "",
    ] {
        assert_eq!(valid(xml), "false", "{xml}");
    }
    assert_eq!(
        scalar("xml_well_formed", "<invalid><mismatched></wrong>", vec![]),
        "false"
    );
    let nulls = call_rows("xml_valid", &[None, Some("<a/>")], vec![]).unwrap();
    assert_eq!(
        (render(nulls.as_ref(), 0), render(nulls.as_ref(), 1)),
        ("NULL".into(), "true".into())
    );
}

// Scalar functions: XPath

#[test]
fn xml_extract_text_returns_every_match() {
    let extract = |xml: &str, xpath: &str| items("xml_extract_text", xml, vec![text(xpath)]);
    assert_eq!(
        extract("<books><book><title>Test Book</title></book></books>", "//title"),
        some(&["Test Book"])
    );
    assert_eq!(
        extract(
            "<root><item id=\"1\">First</item><item id=\"2\">Second</item></root>",
            "//item[@id=\"2\"]"
        ),
        some(&["Second"])
    );
    assert_eq!(extract("<root><item>test</item></root>", "//nonexistent"), some(&[]));
    assert_eq!(
        extract("<root><item>First</item><item>Second</item></root>", "//item"),
        some(&["First", "Second"])
    );
    assert_eq!(extract("<item id=\"123\"/>", "/item/@id"), some(&["123"]));
    let books = "<catalog><book price=\"29.99\"><title>Cheap Book</title></book><book price=\"59.99\"><title>Expensive \
        Book</title></book></catalog>";
    assert_eq!(extract(books, "//book[@price < 50]/title"), some(&["Cheap Book"]));
    assert_eq!(
        extract("<root><item>Direct text</item></root>", "//item/text()"),
        some(&["Direct text"])
    );
    let namespaced = "<root xmlns:ns=\"http://example.com\"><ns:item>Namespaced Content</ns:item></root>";
    assert_eq!(extract(namespaced, "//ns:item"), some(&["Namespaced Content"]));
    assert_eq!(extract("<r><a>x</a></r>", "//a"), some(&["x"]));
    assert_eq!(
        extract("<invalid>", "//a"),
        some(&[]),
        "a document that is not XML has no matches"
    );
    assert_eq!(
        scalar("xml_extract_text", "<r><a>x</a></r>", vec![Argument::Null]),
        "NULL"
    );
}

#[test]
fn xml_extract_text_returns_the_value_of_other_expressions() {
    let orders = "<r><order><total>2</total></order><order><total>3.5</total></order></r>";
    let extract = |xpath: &str| scalar("xml_extract_text", orders, vec![text(xpath)]);
    assert_eq!(extract("count(//order)"), "[2]");
    assert_eq!(extract("sum(//order/total)"), "[5.5]");
    assert_eq!(extract("boolean(//order)"), "[true]");
    assert_eq!(extract("boolean(//missing)"), "[false]");
    assert_eq!(extract("string(//order/total)"), "[2]");
    assert_eq!(extract("number(//missing)"), "[NaN]");
    assert_eq!(
        scalar("xml_extract_text", orders, vec![text("count(//total)"), text("strict")]),
        "[2]"
    );
    let namespaced = "<r xmlns:ns=\"urn:x\"><ns:a/><ns:a/></r>";
    let namespaces = text("{\"ns\": \"urn:x\"}");
    assert_eq!(
        scalar("xml_extract_text", namespaced, vec![text("count(//ns:a)"), namespaces]),
        "[2]"
    );
    assert_eq!(
        items("xml_extract_text", "<r><a/></r>", vec![text("string(//a)")]),
        some(&[""])
    );
    let each = "<r><a><b>1</b><b>2</b></a><a/></r>";
    assert_eq!(
        scalar("xml_extract_text_each", each, vec![text("//a"), text("count(b)")]),
        "[2, 0]"
    );
    assert_eq!(
        scalar("xml_extract_text_each", each, vec![text("//a"), text("b")]),
        "[1, NULL]"
    );
}

#[test]
fn invalid_xpath_is_an_error() {
    for xpath in ["//a[", "this is not xpath"] {
        let error = scalar_error("xml_extract_text", "<r><a>x</a></r>", vec![text(xpath)]);
        assert!(
            error.contains("Invalid XPath expression") && error.contains(xpath),
            "{error}"
        );
    }
    let error = scalar_error("xml_extract_elements", "<r><a>x</a></r>", vec![text("//a[")]);
    assert!(error.contains("Invalid XPath expression"), "{error}");
    let html = "<html><body><h2>Two</h2></body></html>";
    let error = scalar_error("html_extract_text", html, vec![text("//h2[")]);
    assert!(error.contains("Invalid XPath expression"), "{error}");
    let orders = "<r><order><total>2</total></order></r>";
    let error = scalar_error("xml_extract_elements", orders, vec![text("count(//order)")]);
    assert!(error.contains("evaluates to a number"), "{error}");
    let error = scalar_error("xml_extract_elements_string", orders, vec![text("boolean(//order)")]);
    assert!(error.contains("evaluates to a boolean"), "{error}");
    let error = scalar_error("xml_extract_attributes", orders, vec![text("string(//order)")]);
    assert!(error.contains("evaluates to a string"), "{error}");
    let error = scalar_error("xml_extract_text", "<r/>", vec![text("//x:a"), text("strict")]);
    assert!(error.contains("undefined namespace prefix"), "{error}");
}

#[test]
fn xpath_varies_by_row() {
    let mut call = Call::new(Kind::Scalar, "xml_extract_text");
    call.arguments.push(input(vec![
        ("xml", vec![Some("<r><a>1</a><b>2</b></r>"); 3]),
        ("xpath", vec![Some("//a"), Some("//b"), None]),
    ]));
    let output = WEBBED.run(&call, &()).unwrap();
    let batch = output.one_batch().unwrap();
    let rendered: Vec<String> = (0..3).map(|row| render(batch.column(0).as_ref(), row)).collect();
    assert_eq!(rendered, ["[1]", "[2]", "NULL"]);
}

#[test]
fn xml_extracts_elements_and_text() {
    assert_eq!(
        scalar("xml_extract_all_text", "<root><a>Hello</a><b>World</b></root>", vec![]),
        "HelloWorld"
    );
    assert_eq!(
        scalar(
            "xml_extract_all_text",
            "<root>Start <item>middle</item> end</root>",
            vec![]
        ),
        "Start middle end"
    );
    assert_eq!(
        items(
            "xml_extract_elements",
            "<root><item id=\"1\">Test</item></root>",
            vec![text("//item")]
        ),
        some(&["<item id=\"1\">Test</item>"])
    );
    assert_eq!(
        items(
            "xml_extract_elements",
            "<ul><li>Item 1</li><li>Item 2</li></ul>",
            vec![text("//li")]
        ),
        some(&["<li>Item 1</li>", "<li>Item 2</li>"])
    );
    let document = "<root><item id=\"1\">Test Content</item></root>";
    let fragment = items("xml_extract_elements", document, vec![text("//item")]);
    let fragment = fragment[0].as_deref().unwrap();
    assert_eq!(
        items("xml_extract_text", fragment, vec![text("//item")]),
        some(&["Test Content"])
    );
    assert_eq!(
        scalar("xml_wrap_fragment", fragment, vec![text("wrapper")]),
        "<wrapper><item id=\"1\">Test Content</item></wrapper>"
    );
    let error = scalar_error("xml_wrap_fragment", "<a/>", vec![text("a><evil")]);
    assert!(error.contains("is not a valid XML element name"), "{error}");
    assert_eq!(
        scalar(
            "xml_extract_elements_string",
            "<items><item>A</item><item>B</item></items>",
            vec![text("//item")]
        ),
        "<item>A</item>\n<item>B</item>"
    );
    let one = "<root><item id=\"1\" name=\"test\">content</item></root>";
    let attributes = json("xml_extract_attributes", one, vec![text("//item")]);
    assert_eq!(attributes.as_array().unwrap().len(), 2);
    assert_eq!(attributes[0]["attribute_name"], "id");
    assert_eq!(attributes[0]["attribute_value"], "1");
    assert_eq!(attributes[0]["element_path"], "/root/item");
    assert_eq!(attributes[1]["attribute_name"], "name");
    let two = "<root><item id=\"1\" name=\"first\"/><item id=\"2\" name=\"second\"/></root>";
    let attributes = json("xml_extract_attributes", two, vec![text("//item")]);
    assert_eq!(attributes.as_array().unwrap().len(), 4);
}

#[test]
fn xml_extracts_comments_and_cdata() {
    let comments = json(
        "xml_extract_comments",
        "<root><!-- This is a comment --></root>",
        vec![],
    );
    assert_eq!(
        comments,
        serde_json::json!([{"content": " This is a comment ", "line_number": 1}])
    );
    let cdata = json(
        "xml_extract_cdata",
        "<root>\n<a><![CDATA[Some <raw> content]]></a></root>",
        vec![],
    );
    assert_eq!(
        cdata,
        serde_json::json!([{"content": "Some <raw> content", "line_number": 2}])
    );
    assert_eq!(json("xml_extract_comments", "<invalid", vec![]), serde_json::json!([]));
}

#[test]
fn xml_describes_documents() {
    let stats = |xml: &str| json("xml_stats", xml, vec![]);
    assert_eq!(stats("<root><item>test</item></root>")["element_count"], 2);
    let deep = "<root><level1><level2><level3>deep</level3></level2></level1></root>";
    assert_eq!(stats(deep)["max_depth"], 5);
    let catalog = stats(
        "<catalog xmlns:book=\"http://example.com/book\"><book:book id=\"1\" available=\"true\"><title>Database \
         Systems</title><author>John Doe</author></book:book></catalog>",
    );
    let counts = ["element_count", "attribute_count", "max_depth", "namespace_count"].map(|key| catalog[key].clone());
    assert_eq!(counts, [4, 2, 4, 1].map(serde_json::Value::from));
    let root = stats("<root/>");
    assert_eq!((&root["element_count"], &root["max_depth"]), (&1.into(), &1.into()));
    assert_eq!(
        stats("<invalid>unclosed"),
        serde_json::json!({
            "element_count": 0, "attribute_count": 0, "max_depth": 0, "size_bytes": 0, "namespace_count": 0
        })
    );
    let namespaces = |xml: &str| scalar("xml_namespaces", xml, vec![]);
    assert_eq!(namespaces("<root><item>test</item></root>"), "{}");
    assert_eq!(
        namespaces("<root xmlns=\"http://default.com\"><item>test</item></root>"),
        r#"{"":"http://default.com"}"#
    );
    assert_eq!(
        namespaces("<root xmlns:a=\"http://a.com\" xmlns:b=\"http://b.com\"><a:item/><b:item/></root>"),
        r#"{"a":"http://a.com","b":"http://b.com"}"#
    );
    assert_eq!(
        scalar("xml_lookup_namespace", "gml", vec![]),
        "http://www.opengis.net/gml"
    );
    assert_eq!(scalar("xml_lookup_namespace", "unknown", vec![]), "NULL");
}

#[test]
fn xml_is_laid_out() {
    let pretty = scalar(
        "xml_pretty_print",
        "<root><item id=\"1\">test</item><b><c/></b></root>",
        vec![],
    );
    assert_eq!(
        pretty,
        "<?xml version=\"1.0\"?>\n<root>\n  <item id=\"1\">test</item>\n  <b>\n    <c/>\n  </b>\n</root>\n"
    );
    let formatted = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n  <item>test</item>\n</root>";
    assert_eq!(
        scalar("xml_minify", formatted, vec![]),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root><item>test</item></root>\n"
    );
    assert_eq!(scalar("xml_pretty_print", "not xml", vec![]), "not xml");
}

// Scalar functions: conversions

#[test]
fn xml_converts_to_json_as_upstream() {
    let cases = [
        (
            "<root><name>test</name></root>",
            r##"{"root":{"name":{"#text":"test"}}}"##,
        ),
        (
            "<root><item id=\"1\" name=\"test\">content</item></root>",
            r##"{"root":{"item":{"@id":"1","@name":"test","#text":"content"}}}"##,
        ),
        (
            "<root><item>first</item><item>second</item></root>",
            r##"{"root":{"item":[{"#text":"first"},{"#text":"second"}]}}"##,
        ),
        (
            "<book id=\"1\"><title>Test Book</title><price>29.99</price></book>",
            r##"{"book":{"@id":"1","price":{"#text":"29.99"},"title":{"#text":"Test Book"}}}"##,
        ),
        ("<root><empty/></root>", r#"{"root":{"empty":{}}}"#),
        (
            "<root><item id=\"1\" type=\"test\"/></root>",
            r#"{"root":{"item":{"@id":"1","@type":"test"}}}"#,
        ),
        (
            "<root xmlns:ns=\"http://example.com\"><ns:item>test</ns:item></root>",
            r##"{"root":{"item":{"#text":"test"}}}"##,
        ),
        (
            "<root>Some text <item>nested</item> more text</root>",
            r##"{"root":{"#text":"Some text  more text","item":{"#text":"nested"}}}"##,
        ),
        (
            "<root>   <item>   test   </item>   </root>",
            r##"{"root":{"item":{"#text":"test"}}}"##,
        ),
        ("<root><item>unclosed", "{}"),
    ];
    for (xml, expected) in cases {
        assert_eq!(scalar("xml_to_json", xml, vec![]), expected, "{xml}");
    }
    let options = vec![
        list(&["item"]),
        text("_"),
        text("$"),
        text("keep"),
        Argument::Null,
        text("null"),
    ];
    assert_eq!(
        scalar("xml_to_json", "<r xmlns:a=\"urn:a\"><item>1</item><a:x/></r>", options),
        r#"{"r":{"a:x":null,"item":[{"$":"1"}]}}"#
    );
    let error = scalar_error(
        "xml_to_json",
        "<r/>",
        vec![Argument::Null, Argument::Null, Argument::Null, text("wrong")],
    );
    assert!(error.contains("namespaces"), "{error}");
}

#[test]
fn json_converts_to_xml_as_upstream() {
    let xml = |json: &str| scalar("json_to_xml", json, vec![]).replace('\n', "|");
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
    let roundtrip = scalar("xml_to_json", "<root><name>test</name></root>", vec![]);
    assert_eq!(xml(&roundtrip), format!("{declaration}<root><name>test</name></root>"));
    assert_eq!(
        xml(r#"{"root":{"items":["first","second","third"]}}"#),
        format!(
            "{declaration}<root><items_list><items>first</items><items>second</items><items>third</items>\
             </items_list></root>"
        )
    );
}

#[test]
fn values_convert_to_xml_as_upstream() {
    let xml = |value: &str| scalar("xml", value, vec![]).replace('\n', "");
    let declaration = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>";
    assert_eq!(xml("test"), format!("{declaration}<xml>test</xml>"));
    assert_eq!(
        xml("Text with <brackets> & \"quotes\""),
        format!("{declaration}<xml>Text with &lt;brackets&gt; &amp; \"quotes\"</xml>")
    );
    assert_eq!(xml(""), format!("{declaration}<xml></xml>"));
    assert_eq!(xml("<test>content</test>"), "<test>content</test>");
    assert_eq!(scalar("to_xml", "same", vec![]), scalar("xml", "same", vec![]));
    assert_eq!(
        scalar("to_xml", "hello", vec![text("greeting")]).replace('\n', ""),
        format!("{declaration}<greeting>hello</greeting>")
    );
    assert_eq!(
        scalar("xml_valid", &scalar("xml", "test content", vec![]), vec![]),
        "true"
    );
}

// Scalar functions: HTML

#[test]
fn html_extract_text_finds_text() {
    let extract = |html: &str, xpath: &str| items("html_extract_text", html, vec![text(xpath)]);
    assert_eq!(
        extract("<h1>Main Title</h1><p>Some content here.</p>", "//h1"),
        some(&["Main Title"])
    );
    assert_eq!(
        extract("<div><p>First</p><p>Second</p></div>", "//p"),
        some(&["First", "Second"])
    );
    assert_eq!(
        extract(
            "<html><head><title>Page Title</title></head><body><h1>Header</h1></body></html>",
            "//title"
        ),
        some(&["Page Title"])
    );
    assert_eq!(
        extract("<html><body><p>Price: €50 &amp; £30</p></body></html>", "//p"),
        some(&["Price: €50 & £30"])
    );
    assert_eq!(
        extract("<html><body><p>你好世界</p></body></html>", "//p"),
        some(&["你好世界"])
    );
    assert_eq!(
        extract("<html><body><div>No paragraphs here</div></body></html>", "//p"),
        some(&[])
    );
    assert_eq!(
        extract(
            "<html><body><div><p>Outer <span>inner</span> text</p></div></body></html>",
            "//p"
        ),
        some(&["Outer inner text"])
    );
    assert_eq!(
        extract(
            "<html><body><p class=\"a\">First</p><p class=\"b\">Second</p></body></html>",
            "//p[@class=\"b\"]"
        ),
        some(&["Second"])
    );
    assert_eq!(
        extract(
            "<html><body><p>Hello &amp; goodbye &lt;tag&gt;</p></body></html>",
            "//p"
        ),
        some(&["Hello & goodbye <tag>"])
    );
    assert_eq!(extract("<p>hi</p><p>yo</p>", "count(//p)"), some(&["2"]));
    assert_eq!(extract("<html><body><h2>Two</h2></body></html>", "h2"), some(&[]));
    assert_eq!(
        items(
            "html_extract_text",
            "<html><body><p>Hello World</p></body></html>",
            vec![]
        ),
        some(&["Hello World"]),
        "without an expression, all text"
    );
}

#[test]
fn html_extracts_links_images_and_tables() {
    let links = json(
        "html_extract_links",
        "<a href=\"https://example.com\">Example</a>\n<a href=\"/internal\" title=\"Inside\">Internal</a><a>none</a>",
        vec![],
    );
    assert_eq!(
        links,
        serde_json::json!([
            {"text": "Example", "href": "https://example.com", "title": null, "line_number": 1},
            {"text": "Internal", "href": "/internal", "title": "Inside", "line_number": 2},
        ])
    );
    let images = json(
        "html_extract_images",
        "<img src=\"photo.jpg\" alt=\"A photo\" width=\"800\" height=\"50%\">\
         <img src=\"icon.png\" alt=\"Icon\" title=\"App Icon\">",
        vec![],
    );
    assert_eq!(
        images,
        serde_json::json!([
            {"alt": "A photo", "src": "photo.jpg", "title": null, "width": 800, "height": null, "line_number": 1},
            {"alt": "Icon", "src": "icon.png", "title": "App Icon", "width": null, "height": null, "line_number": 1},
        ])
    );
    let html = "<table><tr><th>Name</th><th>Age</th></tr><tr><td>John</td><td>25</td></tr>\
        <tr><td>Jane</td><td>30</td></tr></table>";
    let tables = json("html_extract_tables_json", html, vec![]);
    assert_eq!(tables[0]["headers"], serde_json::json!(["Name", "Age"]));
    assert_eq!(
        tables[0]["table_data"],
        serde_json::json!([["John", "25"], ["Jane", "30"]])
    );
    assert_eq!(
        tables[0]["table_json"]["records"][1],
        serde_json::json!({"Name": "Jane", "Age": "30"})
    );
    assert_eq!(tables[0]["num_rows"], 2);
    let cells = json("html_extract_table_rows", html, vec![]);
    assert_eq!(cells.as_array().unwrap().len(), 6);
    assert_eq!(cells[0]["row_type"], "header");
    let cell = ["row_type", "row_index", "cell_value"].map(|key| cells[2][key].clone());
    assert_eq!(cell, [serde_json::json!("data"), 1.into(), "John".into()]);
}

#[test]
fn html_is_escaped_and_unescaped() {
    let escape = |text: &str| scalar("html_escape", text, vec![]);
    let unescape = |text: &str| scalar("html_unescape", text, vec![]);
    assert_eq!(escape("<p>Hello & World</p>"), "&lt;p&gt;Hello &amp; World&lt;/p&gt;");
    assert_eq!(unescape("&lt;p&gt;Hello &amp; World&lt;/p&gt;"), "<p>Hello & World</p>");
    assert_eq!(unescape("<p>Caf&eacute; résumé</p>"), "<p>Café résumé</p>");
    assert_eq!(unescape("see </body> rest"), "see </body> rest");
    assert_eq!(unescape("Tom &amp; <Jerry> ok"), "Tom & <Jerry> ok");
    assert_eq!(unescape("<plaintext>&amp;"), "<plaintext>&");
    assert_eq!(unescape("&amp;lt; &#60;b&#x3e;"), "&lt; <b>");
    let html = "<a href=\"x\">Tom & Jerry</a>";
    assert_eq!(unescape(&escape(html)), html);
    assert_eq!(
        scalar("html_normalize", "<p>Hello</p>", vec![]),
        "<html><head></head><body><p>Hello</p></body></html>"
    );
}

// Table functions

#[test]
fn parse_xml_objects_returns_the_text() {
    let output = table("parse_xml_objects", vec![text("<root><item>test</item></root>")]).unwrap();
    assert_eq!(output.columns(), ["xml"]);
    assert_eq!(rows(&output), ["<root><item>test</item></root>"]);
    let error = table("parse_xml_objects", vec![text("invalid xml")]).unwrap_err();
    assert!(error.contains("Invalid XML"), "{error}");
    let output = table("parse_xml_objects", vec![text("invalid xml"), Argument::Boolean(true)]).unwrap();
    assert_eq!(output.row_count().unwrap(), 0);
    let output = table("parse_html_objects", vec![text("<div><p>Hello World</p></div>")]).unwrap();
    assert_eq!(rows(&output), ["<div><p>Hello World</p></div>"]);
}

#[test]
fn parse_xml_infers_columns() {
    let catalog = "<catalog><book><title>DuckDB</title><price>29.99</price></book></catalog>";
    assert_eq!(
        rows(&table("parse_xml", vec![text(catalog)]).unwrap()),
        ["DuckDB\t29.99"]
    );
    let items = "<items><item><name>A</name><value>1</value></item><item><name>B</name><value>2</value></item></items>";
    let output = table("parse_xml", vec![text(items)]).unwrap();
    assert_eq!(types(&output), ["name VARCHAR", "value INTEGER"]);
    assert_eq!(rows(&output), ["A\t1", "B\t2"]);
    let record = "<data><record><id>1</id><name>Test</name></record></data>";
    assert_eq!(
        rows(&table("parse_xml", vec![text(record), text("record")]).unwrap()),
        ["1\tTest"]
    );
    assert_eq!(
        rows(&table("parse_xml", vec![text("<root><item>42</item></root>")]).unwrap()),
        ["42"]
    );
    let error = table("parse_xml", vec![text("not valid xml")]).unwrap_err();
    assert!(error.contains("Invalid XML"), "{error}");
    let mut ignored = vec![text("invalid")];
    ignored.extend((0..6).map(|_| Argument::Null));
    ignored.push(Argument::Boolean(true));
    assert_eq!(table("parse_xml", ignored).unwrap().row_count().unwrap(), 0);
    let document = text("<data><item><num>123</num><text>hello</text></item></data>");
    let output = table(
        "parse_xml",
        vec![document, Argument::Null, Argument::Null, Argument::Boolean(true)],
    )
    .unwrap();
    assert_eq!(types(&output), ["num VARCHAR", "text VARCHAR"]);
    assert_eq!(rows(&output), ["123\thello"]);
    let error = table("parse_xml", vec![text("<r><a/></r>"), text("missing")]).unwrap_err();
    assert!(error.contains("matches no element") && error.contains("<r>"), "{error}");
}

#[test]
fn read_xml_infers_types() {
    let output = table(
        "read_xml",
        vec![Argument::Files(vec![file("test/xml/simple.xml", SIMPLE)])],
    )
    .unwrap();
    assert_eq!(
        types(&output),
        [
            "id VARCHAR",
            "available VARCHAR",
            "title VARCHAR",
            "author VARCHAR",
            "price DOUBLE",
            "published DATE"
        ]
    );
    assert_eq!(
        rows(&output),
        [
            "1\ttrue\tDatabase Systems\tJohn Smith\t49.99\t2024-01-15",
            "2\tfalse\tXML Processing\tJane Doe\t39.95\t2023-12-01"
        ]
    );
}

#[test]
fn read_xml_selects_records() {
    let feed = || Argument::Files(vec![file("feed.xml", RSS)]);
    let count = |record: &str| {
        table("read_xml", vec![feed(), text(record)])
            .unwrap()
            .row_count()
            .unwrap()
    };
    let output = table("read_xml", vec![feed(), text("item")]).unwrap();
    assert_eq!(
        types(&output),
        ["title VARCHAR", "link VARCHAR", "pubDate VARCHAR", "guid VARCHAR"]
    );
    let titles: Vec<String> = rows(&output)
        .iter()
        .map(|row| row.split('\t').next().unwrap().to_owned())
        .collect();
    assert_eq!(titles, ["First Article", "Second Article", "Third Article"]);
    assert_eq!(count("//item"), 3);
    assert_eq!(count("/rss/channel/item"), 3);
    assert_eq!(count("//item[guid = 'article-2']"), 1);
    let output = table("read_xml", vec![feed(), Argument::Null, text("rss")]).unwrap();
    assert_eq!(
        types(&output),
        ["title VARCHAR", "link VARCHAR", "item JSON"],
        "the children of rss are the records"
    );
    let items = r#"[{"title":"First Article","link":"https://example.com/articles/first""#;
    assert!(rows(&output)[0].contains(items), "{:?}", rows(&output));
}

#[test]
fn read_xml_makes_nested_elements_json() {
    let output = table("read_xml", vec![Argument::Files(vec![file("skills.xml", SKILLS)])]).unwrap();
    assert_eq!(types(&output), ["id INTEGER", "name VARCHAR", "skills JSON"]);
    assert_eq!(
        rows(&output),
        [
            r#"1	Alice Johnson	{"skill":["Python","SQL","DuckDB"]}"#,
            r#"2	Bob Smith	{"skill":["Java","C++"]}"#,
            r#"3	Carol White	{"skill":["JavaScript"]}"#,
        ],
        "a list in one record is a list in all"
    );
    let products = || Argument::Files(vec![file("products.xml", ATTRIBUTE_TYPES)]);
    let output = table("read_xml", vec![products()]).unwrap();
    assert_eq!(types(&output), ["name VARCHAR", "price JSON", "count JSON"]);
    assert_eq!(
        rows(&output)[0],
        r##"Widget	{"currency":"USD","#text":"19.99"}	{"unit":"items","#text":"42"}"##
    );
    let discard = table(
        "read_xml",
        vec![
            products(),
            Argument::Null,
            Argument::Null,
            Argument::Null,
            text("discard"),
        ],
    )
    .unwrap();
    assert_eq!(types(&discard), ["name VARCHAR", "price DOUBLE", "count INTEGER"]);
    let simple = Argument::Files(vec![file("simple.xml", SIMPLE)]);
    let prefixed = table(
        "read_xml",
        vec![simple, Argument::Null, Argument::Null, Argument::Null, text("prefixed")],
    )
    .unwrap();
    assert_eq!(types(&prefixed)[..2], ["@id VARCHAR", "@available VARCHAR"]);
    let repeated = "<orders><order><item>A</item><item>B</item></order><order><item>C</item></order></orders>";
    let output = table("parse_xml", vec![text(repeated)]).unwrap();
    assert_eq!(types(&output), ["item VARCHAR[]"]);
    assert_eq!(rows(&output), ["[A, B]", "[C]"]);
    let mut forced = vec![text("<r><o><tag>x</tag></o></r>")];
    forced.extend((0..5).map(|_| Argument::Null));
    forced.push(list(&["tag"]));
    assert_eq!(rows(&table("parse_xml", forced).unwrap()), ["[x]"]);
}

#[test]
fn read_xml_reads_several_files() {
    let files = vec![
        file("a.xml", "<r><row><n>1</n></row></r>"),
        ExternalSourceFile::sequential("b.xml", b"<r><row><n>2</n><m>x</m></row></r>".to_vec()),
        file("c.xml", "<r><row><n>3</n></row></r>"),
    ];
    let mut arguments = vec![Argument::Files(files)];
    arguments.extend((0..7).map(|_| Argument::Null));
    arguments.push(Argument::Boolean(true));
    let output = table("read_xml", arguments).unwrap();
    assert_eq!(types(&output), ["n INTEGER", "m VARCHAR", "filename VARCHAR"]);
    let mut rows = rows(&output);
    rows.sort();
    assert_eq!(rows, ["1\tNULL\ta.xml", "2\tx\tb.xml", "3\tNULL\tc.xml"]);
    let files = vec![
        file("good.xml", "<r><row><n>1</n></row></r>"),
        file("bad.xml", "<r><row>"),
    ];
    let error = table("read_xml", vec![Argument::Files(files.clone())]).unwrap_err();
    assert!(error.contains("Invalid XML in 'bad.xml'"), "{error}");
    let mut arguments = vec![Argument::Files(files)];
    arguments.extend((0..6).map(|_| Argument::Null));
    arguments.push(Argument::Boolean(true));
    assert_eq!(table("read_xml", arguments).unwrap().row_count().unwrap(), 1);
}

#[test]
fn read_xml_objects_reads_files() {
    let files = vec![file("test/xml/simple.xml", SIMPLE), file("bad.xml", "<r>")];
    let error = table("read_xml_objects", vec![Argument::Files(files.clone())]).unwrap_err();
    assert!(error.contains("Invalid XML in 'bad.xml'"), "{error}");
    let arguments = vec![Argument::Files(files), Argument::Boolean(true), Argument::Boolean(true)];
    let output = table("read_xml_objects", arguments).unwrap();
    assert_eq!(output.columns(), ["xml", "filename"]);
    assert_eq!(rows(&output), [format!("{SIMPLE}\ttest/xml/simple.xml")]);
    let page = Argument::Files(vec![file("page.html", "<p>Unclosed <b>tags")]);
    assert_eq!(
        rows(&table("read_html_objects", vec![page]).unwrap()),
        ["<p>Unclosed <b>tags"]
    );
}

#[test]
fn read_html_infers_types() {
    let source = || Argument::Files(vec![file("employees.html", EMPLOYEES_HTML)]);
    let output = table("read_html", vec![source(), text("employee")]).unwrap();
    assert_eq!(
        types(&output),
        [
            "id INTEGER",
            "name VARCHAR",
            "age INTEGER",
            "salary VARCHAR",
            "active BOOLEAN"
        ]
    );
    assert_eq!(
        rows(&output),
        ["1\tAlice\t28\t75000.50\ttrue", "2\tBob\t35\t85000.00\tfalse"]
    );
    let output = table(
        "read_html",
        vec![source(), text("employee"), Argument::Null, Argument::Boolean(true)],
    )
    .unwrap();
    assert_eq!(types(&output)[0], "id VARCHAR");
    let output = table("parse_html", vec![text("<ul><li>a</li><li>b</li></ul>"), text("li")]).unwrap();
    assert_eq!(rows(&output), ["a", "b"]);
}

#[test]
fn html_extract_tables_returns_rows() {
    let html = "<table><tr><th>Name</th><th>Age</th></tr><tr><td>John</td><td>25</td></tr>\
        <tr><td>Jane</td><td>30</td></tr></table>";
    let output = table("html_extract_tables", vec![text(html)]).unwrap();
    assert_eq!(output.columns(), ["table_index", "row_index", "columns"]);
    assert_eq!(
        rows(&output),
        ["0\t0\t[Name, Age]", "0\t1\t[John, 25]", "0\t2\t[Jane, 30]"]
    );
    let two = "<table><tr><td>Table1</td></tr></table><table><tr><td>Table2</td></tr></table>";
    assert_eq!(
        rows(&table("html_extract_tables", vec![text(two)]).unwrap()),
        ["0\t0\t[Table1]", "1\t0\t[Table2]"]
    );
    let none = table("html_extract_tables", vec![text("<p>none</p>")]).unwrap();
    assert_eq!(none.row_count().unwrap(), 0);
}

#[test]
fn namespaces_are_found() {
    let undeclared = "<root>\n  <gml:posList>1 2 3</gml:posList>\n</root>";
    assert_eq!(
        scalar("xml_valid", undeclared, vec![]),
        "true",
        "libxml2 reads undeclared prefixes"
    );
    let auto = items(
        "xml_extract_text",
        undeclared,
        vec![text("//gml:posList"), text("auto")],
    );
    assert_eq!(auto, some(&["1 2 3"]));
    let local = items(
        "xml_extract_text",
        undeclared,
        vec![text("//*[local-name()=\"posList\"]")],
    );
    assert_eq!(local, some(&["1 2 3"]));
    let feed = "<feed xmlns=\"http://www.w3.org/2005/Atom\"><entry><title>A</title></entry><entry><title>B</title></entry></feed>";
    assert_eq!(
        items("xml_extract_text", feed, vec![text("//entry/title")]),
        some(&[]),
        "a default namespace"
    );
    assert_eq!(
        items("xml_extract_text", feed, vec![text("//atom:title"), text("auto")]),
        some(&["A", "B"])
    );
    let output = table("parse_xml", vec![text(feed), text("entry")]).unwrap();
    assert_eq!(rows(&output), ["A", "B"], "records match by local name");
}

#[test]
fn large_documents_are_emitted_in_batches() {
    let records: String = (0..5000).map(|n| format!("<r><n>{n}</n><s>text {n}</s></r>")).collect();
    let document = format!("<rows>{records}</rows>");
    let files = vec![file("large.xml", &document)];
    let output = table("read_xml", vec![Argument::Files(files)]).unwrap();
    assert_eq!(output.row_count().unwrap(), 5000);
    assert!(output.batches().unwrap().len() > 1, "in several batches");
    let rows = rows(&output);
    assert_eq!(rows[4999], "4999\ttext 4999");
}

#[test]
fn names_are_checked() {
    let error = scalar_error("json_to_xml", r#"{"x":1,"a><evil/><b":2}"#, vec![]);
    assert!(
        error.contains("key 'a><evil/><b' is not a valid XML element name"),
        "{error}"
    );
    let error = scalar_error("json_to_xml", r#"{"r":{"@x\"><evil/":1}}"#, vec![]);
    assert!(error.contains("is not a valid XML attribute name"), "{error}");
    let error = scalar_error("json_to_xml", r#"{"r":{"":1}}"#, vec![]);
    assert!(error.contains("is not a valid XML element name"), "{error}");
    assert_eq!(
        scalar("json_to_xml", r##"{"r":{"ns:k":1,"@id":"7","#text":"t"}}"##, vec![]),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<r id=\"7\"><ns:k>1</ns:k>t</r>"
    );
    let items = r#"{"items":{"item":[{"@n":"1","v":"a"},{"@n":"2","v":"b"}],"_x.y-z":true}}"#;
    assert_eq!(
        scalar("xml_valid", &scalar("json_to_xml", items, vec![]), vec![]),
        "true"
    );
    for (name, wrapped) in [("ns:items", "<ns:items>x</ns:items>"), ("über", "<über>x</über>")] {
        assert_eq!(scalar("xml_wrap_fragment", "x", vec![text(name)]), wrapped);
    }
    for name in ["a onload=\"evil\"", "", "1abc", " "] {
        let error = scalar_error("xml_wrap_fragment", "x", vec![text(name)]);
        assert!(error.contains("not a valid XML element name"), "{error}");
        let error = scalar_error("to_xml", "42", vec![text(name)]);
        assert!(error.contains("Invalid XML element name"), "{error}");
    }
    assert_eq!(scalar("xml_wrap_fragment", "x", vec![Argument::Null]), "NULL");
    assert_eq!(
        scalar("to_xml", "42", vec![text("ns:count")]).replace('\n', ""),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ns:count>42</ns:count>"
    );
}

#[test]
fn json_is_converted_up_to_a_depth() {
    let arrays = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let objects = |depth: usize| format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
    assert_eq!(
        scalar("xml_valid", &scalar("json_to_xml", &arrays(256), vec![]), vec![]),
        "true"
    );
    assert_eq!(
        scalar("xml_valid", &scalar("json_to_xml", &objects(257), vec![]), vec![]),
        "true"
    );
    for json in [arrays(257), objects(258), arrays(30_000), objects(30_000)] {
        let error = scalar_error("json_to_xml", &json, vec![]);
        assert!(error.contains("nested deeper than 256 levels"), "{error}");
    }
    assert_eq!(
        scalar("json_to_xml", r#"{"a":{"b":[1,2]}}"#, vec![]),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<a><b_list><b>1</b><b>2</b></b_list></a>"
    );
    let unescaped = scalar("html_unescape", "Hei&nbsp;maailma", vec![]);
    assert_eq!(unescaped, "Hei\u{a0}maailma");
    assert_eq!(scalar("html_unescape", "&lt;&gt;&amp;&quot;", vec![]), "<>&\"");
    assert_eq!(scalar("html_escape", "<>&\"", vec![]), "&lt;&gt;&amp;&quot;");
}

#[test]
fn arguments_have_the_types_of_their_parameters() {
    let document = || text("<r><row><n>1</n></row></r>");
    let error = table(
        "parse_xml",
        vec![document(), Argument::Null, Argument::Null, text("true")],
    )
    .unwrap_err();
    assert!(
        error.contains("argument 4 of parse_xml, all_varchar, is Utf8 and not Boolean"),
        "{error}"
    );
    let error = table("parse_xml_objects", vec![document(), Argument::Integer(1)]).unwrap_err();
    assert!(error.contains("ignore_errors"), "{error}");
    let output = table(
        "parse_xml",
        vec![document(), Argument::Null, Argument::Null, Argument::Boolean(true)],
    )
    .unwrap();
    assert_eq!(types(&output), ["n VARCHAR"]);
}
