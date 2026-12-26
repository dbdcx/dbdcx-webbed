//! XML and HTML in SQL, a port of the DuckDB community extension webbed (duckdb_webbed, MIT License, Copyright (c)
//! 2024-2026 Teague Sterling): table functions that read documents from files or texts into rows, and scalar functions
//! that validate, query with XPath, extract and convert them. docs/webbed.md has the functions and the differences.
//!
//! XML is parsed by roxmltree, HTML by html5ever, both into the tree of dom.rs, which xpath.rs queries.

#![forbid(unsafe_code)]

mod dom;
mod functions;
mod html;
mod infer;
mod json;
mod memory;
mod read;
mod scalar;
mod tables;
mod xml;
mod xpath;

use dbdcx::runtime::logging::{self, Level};

use functions::*;
use read::{HtmlExtractTables, ReadDocuments, ReadObjects};
use scalar::Evaluator;

/// Adds an event to the log of the host, for those who run it.
fn log(level: Level, topic: &str, json: serde_json::Value) {
    logging::log(level, topic, &json.to_string());
}

dbdcx::export! {
    table "read_xml" => ReadDocuments<false, true>,
    table "read_html" => ReadDocuments<true, true>,
    table "parse_xml" => ReadDocuments<false, false>,
    table "parse_html" => ReadDocuments<true, false>,
    table "read_xml_objects" => ReadObjects<false, true>,
    table "read_html_objects" => ReadObjects<true, true>,
    table "parse_xml_objects" => ReadObjects<false, false>,
    table "parse_html_objects" => ReadObjects<true, false>,
    table "html_extract_tables" => HtmlExtractTables,
    scalar "xml_valid" => Evaluator<XmlValid>,
    scalar "xml_well_formed" => Evaluator<XmlValid>,
    scalar "xml_extract_text" => Evaluator<XmlExtractText>,
    scalar "xml_extract_all_text" => Evaluator<XmlExtractAllText>,
    scalar "xml_extract_elements" => Evaluator<XmlExtractElements>,
    scalar "xml_extract_elements_string" => Evaluator<XmlExtractElementsString>,
    scalar "xml_extract_attributes" => Evaluator<XmlExtractAttributes>,
    scalar "xml_extract_text_each" => Evaluator<XmlExtractTextEach>,
    scalar "xml_extract_comments" => Evaluator<XmlExtractComments>,
    scalar "xml_extract_cdata" => Evaluator<XmlExtractCdata>,
    scalar "xml_wrap_fragment" => Evaluator<XmlWrapFragment>,
    scalar "xml_pretty_print" => Evaluator<XmlLayout<true>>,
    scalar "xml_minify" => Evaluator<XmlLayout<false>>,
    scalar "xml_stats" => Evaluator<XmlStats>,
    scalar "xml_namespaces" => Evaluator<XmlNamespaces>,
    scalar "xml_common_namespaces" => Evaluator<XmlCommonNamespaces>,
    scalar "xml_lookup_namespace" => Evaluator<XmlLookupNamespace>,
    scalar "xml_to_json" => Evaluator<XmlToJson>,
    scalar "json_to_xml" => Evaluator<JsonToXml>,
    scalar "to_xml" => Evaluator<ToXml>,
    scalar "xml" => Evaluator<ToXml>,
    scalar "html_normalize" => Evaluator<HtmlNormalize>,
    scalar "html_extract_text" => Evaluator<HtmlExtractText>,
    scalar "html_extract_links" => Evaluator<HtmlExtractLinks>,
    scalar "html_extract_images" => Evaluator<HtmlExtractImages>,
    scalar "html_extract_table_rows" => Evaluator<HtmlExtractTableRows>,
    scalar "html_extract_tables_json" => Evaluator<HtmlExtractTablesJson>,
    scalar "html_escape" => Evaluator<HtmlEscape>,
    scalar "html_unescape" => Evaluator<HtmlUnescape>,
}
