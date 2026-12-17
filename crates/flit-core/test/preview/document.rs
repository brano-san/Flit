use super::*;
use crate::preview::{Block, TEXT_CHARS};

#[test]
fn a_book_starts_with_its_title_and_nested_contents() {
    let book = Book { title: "The Book".into(), authors: "Ann <Author>".into(), contents: vec![(0, "Part One".into()), (1, "The Beginning".into()), (0, "Part Two".into())], body: "<h1>Chapter</h1><p>First words.</p>".into(), truncated: false };
    let doc = Extract::Book(book).into_doc(|| true).unwrap();
    for part in ["The Book", "Ann <Author>", "Part One", "The Beginning", "Part Two", "Chapter", "First words."] {
        assert!(doc.text.contains(part), "{part} in {}", doc.text);
    }
    assert!(doc.paras.iter().any(|p| matches!(p.block, Block::Item { depth: 1 })), "a nested entry is indented");
    assert!(doc.html.is_none() && doc.wrap && !doc.truncated);
    let long = Book { body: "<p>word </p>".repeat(20_000), ..Book::default() };
    let doc = Extract::Book(long).into_doc(|| true).unwrap();
    assert!(doc.truncated && doc.text.chars().count() <= TEXT_CHARS);
}

#[test]
fn a_database_shows_each_table_as_a_grid_with_its_row_count() {
    let small = DbTable { name: "people".into(), columns: vec!["id".into(), "name".into()], rows: vec![vec!["1".into(), "<Alpha>".into()]], total: 1, more: false };
    let big = DbTable { name: "big".into(), columns: vec!["n".into()], rows: (1..=3).map(|n| vec![n.to_string()]).collect(), total: 500, more: false };
    let huge = DbTable { name: "huge".into(), columns: vec!["n".into()], rows: vec![vec!["1".into()]], total: 9000, more: true };
    let doc = Extract::Database(Database { tables: vec![small, big, huge], views: vec!["top".into()], truncated: false }).into_doc(|| true).unwrap();
    assert_eq!(doc.tables.len(), 3);
    for part in ["people", "1 row", "<Alpha>", "First 3 rows of 500", "First 1 row of 9,000+", "Views", "top"] {
        assert!(doc.text.contains(part), "{part} in {}", doc.text);
    }
    let many = Database { tables: (0..MAX_TABLES).map(|i| DbTable { name: format!("t{i}"), columns: vec!["c".repeat(100)], rows: vec![vec!["v".repeat(100)]; MAX_ROWS], total: 60, more: false }).collect(), ..Database::default() };
    assert!(Extract::Database(many).into_doc(|| true).unwrap().truncated);
}
