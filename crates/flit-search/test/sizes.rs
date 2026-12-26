use super::*;
use crate::index::{IndexRecord, IndexSink};
use crate::proto::VolumeInfo;
use std::sync::Arc;

struct Closed(&'static [&'static [u8]]);

impl Visibility for Closed {
    fn can_list(&self, _: &VolumeIndex, _: u32) -> bool {
        unreachable!()
    }

    fn can_open(&self, volume: &str, _: u64, path: &[u8]) -> bool {
        volume == "C:" && !self.0.contains(&path)
    }
}

fn shared(state: VolumeState) -> Arc<SharedIndex> {
    let mut v = VolumeIndex::new("C:", br"C:\", b'\\');
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    let entries: [(u64, u64, &[u8], u64, u32); 7] =
        [(10, 5, b"Work", 0, attr::DIR), (11, 10, b"plan.txt", 100, 0), (12, 10, b"secret", 0, attr::DIR), (13, 12, b"key.bin", 7, 0), (14, 12, b"deep", 0, attr::DIR), (15, 14, b"deeper.bin", 9, 0), (16, 5, b"top.iso", 1000, 0)];
    for (id, parent, name, size, attrs) in entries {
        v.upsert(&IndexRecord { id, parent, name, size, modified: 0, attrs });
    }
    v.commit();
    let s = SharedIndex::new();
    s.write().volumes.push(v);
    s.set_volume(VolumeInfo { id: "C:".into(), label: String::new(), file_system: "NTFS".into(), files: 7, state });
    s
}

fn ask(index: &SharedIndex, path: &str, access: Option<&dyn Visibility>) -> Option<Vec<(String, u32, u64)>> {
    let mut got = Vec::new();
    let found = sizes(index, &FsPath::parse(path).unwrap(), access, &|| false, &mut |m| {
        let Message::Sizes { entries, parents } = m else { panic!("{m:?}") };
        let rows = entries.entries(true).unwrap().zip(parents).map(|((name, meta), parent)| (String::from_utf8(name.to_vec()).unwrap(), parent, meta.size));
        got.extend(rows);
    });
    found.then_some(got)
}

fn row(name: &str, parent: u32, size: u64) -> (String, u32, u64) {
    (name.into(), parent, size)
}

#[test]
fn a_folder_is_sent_with_parents_before_their_children() {
    let index = shared(VolumeState::Ready);
    let all = [row("Work", 0, 0), row("top.iso", 0, 1000), row("plan.txt", 1, 100), row("secret", 1, 0), row("key.bin", 4, 7), row("deep", 4, 0), row("deeper.bin", 6, 9)];
    assert_eq!(ask(&index, r"C:\", None).unwrap(), all);
    assert_eq!(ask(&index, r"c:\work\SECRET", None).unwrap(), [row("key.bin", 0, 7), row("deep", 0, 0), row("deeper.bin", 2, 9)]);
}

#[test]
fn folders_closed_to_the_client_keep_everything_below_them_hidden() {
    let index = shared(VolumeState::Ready);
    let access = Closed(&[br"C:\Work\secret"]);
    assert_eq!(ask(&index, r"C:\", Some(&access)).unwrap(), [row("Work", 0, 0), row("top.iso", 0, 1000), row("plan.txt", 1, 100), row("secret", 1, 0)]);
    assert_eq!(ask(&index, r"C:\Work\secret", Some(&access)), None);
}

#[test]
fn an_unfinished_index_missing_folders_files_and_a_stopped_request_give_nothing() {
    assert_eq!(ask(&shared(VolumeState::Scanning { progress: 0.9 }), r"C:\", None), None);
    let index = shared(VolumeState::Ready);
    for path in [r"C:\nowhere", r"C:\top.iso", r"D:\"] {
        assert_eq!(ask(&index, path, None), None, "{path}");
    }
    assert!(!sizes(&index, &FsPath::parse(r"C:\").unwrap(), None, &|| true, &mut |_| panic!()));
}
