use super::*;
use std::path::PathBuf;

const CATALOG: &[u8] = include_bytes!("fixtures/catalog.sqlite");

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("flit-sqlite-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }

    fn read(&self) -> Option<Database> {
        read(&mut File::open(&self.0).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn row(cells: &[&str]) -> Vec<String> {
    cells.iter().map(|c| (*c).to_owned()).collect()
}

#[test]
fn tables_show_their_columns_first_rows_and_row_counts() {
    let db = Scratch::new("catalog", CATALOG).read().unwrap();
    assert!(!db.truncated);
    assert_eq!(db.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["people", "odd \"name\"", "big", "copied"]);
    assert_eq!(db.views, ["top"]);
    let people = &db.tables[0];
    assert_eq!(people.columns, row(&["id", "name", "score", "photo", "note"]));
    assert_eq!((people.total, people.more), (3, false));
    assert_eq!(people.rows[0], row(&["1", "Alpha", "4.5", "x'0102030405060708090A0B0C0D0E0F10…'", "NULL"]));
    assert_eq!(people.rows[1], row(&["2", "Бета", "-2.0", "NULL", "short"]));
    assert_eq!(people.rows[2][..4], row(&["3", "Gamma", "1e300", "NULL"]));
    assert_eq!(people.rows[2][4], format!("{}…", "x".repeat(MAX_CELL_CHARS)), "a long text spills into overflow pages");
    let odd = &db.tables[1];
    assert_eq!(odd.columns, row(&["first col", "second", "third"]));
    assert_eq!(odd.rows, [row(&["a", "1", "one"]), row(&["b", "2", "two"])], "a table without rowid keeps its declared column order");
    let big = &db.tables[2];
    assert_eq!((big.total, big.more, big.rows.len()), (500, false, MAX_ROWS));
    assert_eq!((big.rows[0].clone(), big.rows[59].clone()), (row(&["1", "row 1"]), row(&["60", "row 60"])));
    assert_eq!(db.tables[3].columns, row(&["name", "score"]));
}

#[test]
fn a_large_table_leaves_the_next_tables_their_rows_and_counts() {
    let scratch = Scratch::new("large", CATALOG);
    let whole = scratch.read().unwrap();
    let mut file = File::open(&scratch.0).unwrap();
    let limited = read_within(&mut file, 15).unwrap();
    let big = &limited.tables[2];
    assert_eq!((&big.rows, big.more), (&whole.tables[2].rows, true));
    assert!(big.total < whole.tables[2].total);
    for at in [0, 1, 3] {
        assert_eq!(limited.tables[at], whole.tables[at]);
    }
}

#[test]
fn create_statements_give_names_keys_and_the_rowid_alias() {
    let plain = columns("CREATE TABLE t (id INTEGER PRIMARY KEY, \"a,b\" TEXT CHECK (length(\"a,b\") > 0), c NUMERIC(10, 2))");
    assert_eq!(plain, Columns { names: row(&["id", "a,b", "c"]), alias: Some(0), key: vec![0], real: Vec::new(), without_rowid: false });
    let keyed = columns("create table x(a int, b double precision, primary key (b)) without   rowid");
    assert_eq!(keyed, Columns { names: row(&["a", "b"]), alias: None, key: vec![1], real: vec![1], without_rowid: true });
    let not_alias = columns("CREATE TABLE y (n INT PRIMARY KEY, m)");
    assert_eq!(not_alias.alias, None);
    assert_eq!(columns("CREATE TABLE z AS SELECT 1"), Columns::default());
    assert_eq!(columns("CREATE TABLE broken (a, b"), Columns::default());
}

#[test]
fn damaged_databases_are_read_without_panics() {
    assert!(Scratch::new("short", &CATALOG[..60]).read().is_none());
    let mut odd_page = CATALOG.to_vec();
    odd_page[16..18].copy_from_slice(&700u16.to_be_bytes());
    assert!(Scratch::new("page", &odd_page).read().is_none());
    let half = Scratch::new("half", &CATALOG[..CATALOG.len() / 2]).read().unwrap();
    assert!(half.tables.iter().any(|t| t.more) || half.truncated);
    for step in [7usize, 31, 101] {
        let mut bytes = CATALOG.to_vec();
        for at in (100..bytes.len()).step_by(step) {
            bytes[at] = bytes[at].wrapping_mul(31).wrapping_add(at as u8);
        }
        let _ = Scratch::new(&format!("noise{step}"), &bytes).read();
    }
    let mut cycle = CATALOG.to_vec();
    let root = 512 * 4;
    cycle[root] = 0x05;
    cycle[root + 3..root + 5].copy_from_slice(&0u16.to_be_bytes());
    cycle[root + 8..root + 12].copy_from_slice(&5u32.to_be_bytes());
    let looped = Scratch::new("cycle", &cycle).read().unwrap();
    assert!(looped.tables.iter().find(|t| t.name == "big").is_some_and(|t| t.more), "a page that points back at itself ends the walk");
}

#[test]
fn column_names_that_start_like_a_constraint_are_columns() {
    let named = columns("CREATE TABLE f(id INTEGER PRIMARY KEY, checksum TEXT, unique_id INT, primary_mail TEXT, foreign_key INT, constraint_name TEXT, name TEXT, UNIQUE(name), CHECK(unique_id > 0), CONSTRAINT k FOREIGN KEY (unique_id) REFERENCES g(id))");
    assert_eq!(named.names, row(&["id", "checksum", "unique_id", "primary_mail", "foreign_key", "constraint_name", "name"]));
    assert_eq!(columns("CREATE TABLE t(a, b, PRIMARY\tKEY(b))").key, [1]);
}

#[test]
fn comments_in_create_statements_are_ignored() {
    let noted = columns("CREATE TABLE g(id INTEGER PRIMARY KEY, -- user's id (first, one\n /* it's a, \"note\" */ name TEXT DEFAULT '--', \"a--b\" TEXT -- last\n) /* tail */ WITHOUT ROWID");
    assert_eq!(noted.names, row(&["id", "name", "a--b"]));
    assert!(noted.without_rowid);
    assert_eq!(columns("CREATE TABLE h(a, /* open").names, Vec::<String>::new());
}

#[test]
fn virtual_generated_columns_hold_no_stored_value() {
    let generated = columns("CREATE TABLE v(id INTEGER PRIMARY KEY, a INT, b INT GENERATED ALWAYS AS (a * 2) VIRTUAL, c TEXT, d AS(a + 1), e INT AS (a || 'stored') STORED, f TEXT DEFAULT ' as ')");
    assert_eq!(generated.names, row(&["id", "a", "c", "e", "f"]));
    let values = ["", "1", "cee", "2"].map(|v| (!v.is_empty()).then(|| v.to_owned())).to_vec();
    assert_eq!(arranged(&generated, values, Some(9)), row(&["9", "1", "cee", "2", "NULL"]));
}
