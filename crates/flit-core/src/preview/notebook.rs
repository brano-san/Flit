use super::{markdown_doc, Doc, TEXT_CHARS};
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Deserialize)]
struct Notebook {
    cells: Vec<Cell>,
    #[serde(default)]
    metadata: Metadata,
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    kernelspec: Option<Language>,
    #[serde(default)]
    language_info: Option<Name>,
}

#[derive(Deserialize)]
struct Language {
    #[serde(default)]
    language: String,
}

#[derive(Deserialize)]
struct Name {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct Cell {
    cell_type: String,
    #[serde(default)]
    source: Lines,
    #[serde(default)]
    outputs: Vec<Output>,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Lines {
    One(String),
    Many(Vec<String>),
    #[default]
    Missing,
}

impl Lines {
    fn text(&self) -> String {
        match self {
            Lines::One(s) => s.clone(),
            Lines::Many(lines) => lines.concat(),
            Lines::Missing => String::new(),
        }
    }
}

#[derive(Deserialize)]
struct Output {
    output_type: String,
    #[serde(default)]
    text: Lines,
    #[serde(default)]
    data: Map<String, Value>,
    #[serde(default)]
    ename: String,
    #[serde(default)]
    evalue: String,
}

impl Output {
    fn text(&self) -> String {
        match self.output_type.as_str() {
            "stream" => self.text.text(),
            "error" => format!("{}: {}", self.ename, self.evalue),
            _ => match self.data.get("text/plain") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
                _ => self.data.keys().next().map(|kind| format!("[{kind}]")).unwrap_or_default(),
            },
        }
    }
}

fn fence(out: &mut String, language: &str, text: &str) {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let marks = "`".repeat(longest.max(2) + 1);
    out.push_str(&marks);
    out.push_str(language);
    out.push('\n');
    out.push_str(text.trim_end_matches('\n'));
    out.push('\n');
    out.push_str(&marks);
    out.push_str("\n\n");
}

pub fn doc(bytes: &[u8]) -> Option<Doc> {
    let notebook: Notebook = serde_json::from_slice(bytes).ok()?;
    let language = notebook
        .metadata
        .language_info
        .map(|l| l.name)
        .filter(|l| !l.is_empty())
        .or_else(|| notebook.metadata.kernelspec.map(|k| k.language))
        .filter(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '#' || c == '-'))
        .unwrap_or_else(|| "python".to_owned());
    let mut out = String::new();
    let mut cut = false;
    for cell in &notebook.cells {
        if out.len() > TEXT_CHARS * 4 {
            cut = true;
            break;
        }
        let source = cell.source.text();
        match cell.cell_type.as_str() {
            "markdown" => {
                out.push_str(source.trim_end());
                out.push_str("\n\n");
            }
            "code" => {
                fence(&mut out, &language, &source);
                for output in &cell.outputs {
                    let text = output.text();
                    if !text.trim().is_empty() {
                        fence(&mut out, "", &text);
                    }
                }
            }
            _ => fence(&mut out, "", &source),
        }
    }
    let mut doc = markdown_doc(&out);
    doc.truncated |= cut;
    Some(doc)
}

#[cfg(test)]
#[path = "../../test/preview/notebook.rs"]
mod tests;
