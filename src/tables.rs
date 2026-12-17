//! The tables of an HTML document: their headers, rows and footers.
//!
//! The rules follow upstream's `ExtractHTMLTables` (xml_utils.cpp of duckdb_webbed, MIT License, Copyright (c)
//! 2024-2026 Teague Sterling): headers are the `th` of `thead` and of the first row, rows the `td` of the other rows,
//! footers the cells of the rows of `tfoot`. html5ever adds `tbody` around rows, as browsers do, where libxml2 does not.

use crate::dom::{Document, Id, NodeRef};
use crate::html;

pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub footers: Vec<Vec<String>>,
    pub line: u32,
}

/// The `thead`, `tbody`, `tfoot` and first rows between a table and one of its descendants.
#[derive(Default)]
struct Scope {
    head: usize,
    body: usize,
    foot: usize,
    first_row: usize,
}

fn named(document: &Document, id: Id, name: &str) -> bool {
    html::is_named(document, id, name)
}

/// Whether a row is the first row among its siblings.
fn first_row(document: &Document, id: Id) -> bool {
    let mut current = document.node(id).previous;
    while let Some(sibling) = current {
        if named(document, sibling, "tr") {
            return false;
        }
        current = document.node(sibling).previous;
    }
    true
}

/// The scope of a descendant of `ancestor`.
fn scope(document: &Document, ancestor: Id, id: Id) -> Scope {
    let mut scope = Scope::default();
    let mut current = document.node(id).parent;
    while let Some(node) = current.filter(|node| *node != ancestor) {
        if named(document, node, "thead") {
            scope.head += 1;
        } else if named(document, node, "tbody") {
            scope.body += 1;
        } else if named(document, node, "tfoot") {
            scope.foot += 1;
        } else if named(document, node, "tr") && first_row(document, node) {
            scope.first_row += 1;
        }
        current = document.node(node).parent;
    }
    scope
}

fn text(document: &Document, id: Id) -> String {
    document.string_value(NodeRef::Node(id))
}

/// The text of the `td`, and of the `th` if `headers` is set, below a row.
fn cells(document: &Document, row: Id, headers: bool) -> Vec<String> {
    let cells = document
        .descendants(row)
        .filter(|id| named(document, *id, "td") || (headers && named(document, *id, "th")));
    cells.map(|id| text(document, id)).collect()
}

/// The tables of an HTML text, in document order; tables without cells are left out.
pub fn tables(html: &str) -> Vec<Table> {
    let Ok(document) = html::parse(html) else {
        return vec![];
    };
    let mut tables = vec![];
    for table in 0..document.len() {
        if !named(&document, table, "table") {
            continue;
        }
        let mut headers = vec![];
        let mut foot_rows = vec![];
        for id in document.descendants(table) {
            let scope = scope(&document, table, id);
            if (scope.head > 0 || scope.first_row > 0) && named(&document, id, "th") {
                headers.push(text(&document, id));
            } else if scope.foot > 0 && named(&document, id, "tr") {
                foot_rows.push(id);
            }
        }
        let mut in_foot = false;
        let mut current = document.node(table).parent;
        while let Some(ancestor) = current {
            in_foot |= named(&document, ancestor, "tfoot");
            current = document.node(ancestor).parent;
        }
        let mut rows = vec![];
        if !in_foot {
            for id in document.descendants(table) {
                if !named(&document, id, "tr") {
                    continue;
                }
                let scope = scope(&document, table, id);
                if scope.foot > 0 {
                    continue;
                }
                let header_row = document.children(id).any(|child| named(&document, child, "th"));
                if headers.is_empty() || scope.body > 0 || !header_row {
                    let cells = cells(&document, id, false);
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                }
            }
        }
        let footers: Vec<Vec<String>> = foot_rows
            .into_iter()
            .map(|row| cells(&document, row, true))
            .filter(|cells| !cells.is_empty())
            .collect();
        if !headers.is_empty() || !rows.is_empty() || !footers.is_empty() {
            tables.push(Table {
                headers,
                rows,
                footers,
                line: document.node(table).line,
            });
        }
    }
    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_headers_rows_and_footers() {
        let html = "<table><tr><th>Name</th><th>Age</th></tr><tr><td>John</td><td>25</td></tr>\
            <tfoot><tr><td>Total</td><td>25</td></tr></tfoot></table><table><tr><td>Table2</td></tr></table>";
        let tables = tables(html);
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].headers, ["Name", "Age"]);
        assert_eq!(tables[0].rows, [["John", "25"]]);
        assert_eq!(tables[0].footers, [["Total", "25"]]);
        assert_eq!(tables[1].headers, Vec::<String>::new());
        assert_eq!(tables[1].rows, [["Table2"]]);
    }
}
