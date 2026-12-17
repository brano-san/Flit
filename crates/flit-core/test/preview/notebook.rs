use super::*;
use crate::preview::Tone;

const NOTEBOOK: &str = r##"{
 "metadata": {"language_info": {"name": "python"}},
 "nbformat": 4,
 "cells": [
  {"cell_type": "markdown", "source": ["# Analysis\n", "Some *notes*."]},
  {"cell_type": "code", "source": "def total(xs):\n    return sum(xs)\nprint('``` inside')", "outputs": [
    {"output_type": "stream", "name": "stdout", "text": ["``` inside\n"]},
    {"output_type": "execute_result", "data": {"text/plain": ["6"]}},
    {"output_type": "display_data", "data": {"image/png": "iVBORw0KGgo="}},
    {"output_type": "error", "ename": "ValueError", "evalue": "bad"}
  ]},
  {"cell_type": "raw", "source": "raw text"}
 ]
}"##;

#[test]
fn a_notebook_reads_as_cells_with_highlighted_code_and_outputs() {
    let doc = doc(NOTEBOOK.as_bytes()).unwrap();
    for part in ["Analysis", "Some notes.", "def total(xs):", "``` inside", "6", "[image/png]", "ValueError: bad", "raw text"] {
        assert!(doc.text.contains(part), "{part} in {}", doc.text);
    }
    let def = doc.text.find("def").unwrap() as u32;
    assert!(doc.runs.iter().any(|r| r.start == def && r.tone == Tone::Keyword), "the code cell is highlighted as Python");
    assert!(!doc.truncated);
}

#[test]
fn other_json_is_not_a_notebook() {
    assert!(doc(br#"{"cells": "nope"}"#).is_none());
    assert!(doc(br#"{"metadata": {}}"#).is_none());
    assert!(doc(b"not json").is_none());
    assert!(doc(br#"{"cells": []}"#).is_some_and(|d| d.text.is_empty()));
}
