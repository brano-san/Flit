use super::*;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

#[test]
fn folders_pinned_to_quick_access_become_bookmarks_in_their_order() {
    let items = vec![(p(r"C:\Work"), true), (p(r"C:\Temp"), false), (p(r"\\nas\share\Docs"), true), (p(r"D:\Photos"), true)];
    assert_eq!(imported(items, &[]), [Location::from_local(p(r"C:\Work")), Location::from_local(p(r"\\nas\share\Docs")), Location::from_local(p(r"D:\Photos"))]);
}

#[test]
fn folders_already_among_places_and_repeats_are_not_imported_twice() {
    let known = [p(r"C:\Users\me\Desktop"), p(r"C:\Users\me\Downloads")];
    let items = vec![(p(r"C:\Users\me\Desktop"), true), (p(r"c:\users\me\downloads"), true), (p(r"C:\Work"), true), (p(r"c:\work"), true)];
    assert_eq!(imported(items, &known), [Location::from_local(p(r"C:\Work"))]);
}

#[test]
fn nothing_pinned_imports_nothing() {
    assert!(imported(Vec::new(), &[]).is_empty());
    assert!(imported(vec![(p(r"C:\Temp"), false)], &[]).is_empty(), "frequent folders that are not pinned stay out");
}

type Item = Result<Option<(Option<FsPath>, bool)>, &'static str>;

fn listing(items: Vec<Item>) -> Result<Read, &'static str> {
    let mut it = items.into_iter();
    gather(|| it.next().unwrap_or(Ok(None)))
}

#[test]
fn an_error_in_the_middle_of_reading_quick_access_is_not_a_short_list() {
    let read = listing(vec![Ok(Some((Some(p(r"C:\Work")), true))), Err("enumeration failed")]);
    assert!(read.is_err());
    let read = listing(vec![Ok(Some((Some(p(r"C:\Work")), true))), Ok(Some((Some(p(r"C:\Temp")), false))), Ok(None)]).unwrap();
    assert!(read.complete);
    assert_eq!(read.items.len(), 2);
}

#[test]
fn the_read_limit_counts_pinned_folders_and_marks_the_list_partial() {
    let mut items: Vec<_> = (0..200).map(|i| Ok(Some((Some(p(&format!(r"C:\Frequent{i}"))), false)))).collect();
    items.push(Ok(Some((Some(p(r"C:\Work")), true))));
    let read = listing(items).unwrap();
    assert!(read.complete, "frequent folders do not use up the limit");
    assert!(read.items.iter().any(|(path, pinned)| *pinned && path.same(&p(r"C:\Work"))));
    let pinned: Vec<_> = (0..100).map(|i| Ok(Some((Some(p(&format!(r"C:\Pinned{i}"))), true)))).collect();
    let read = listing(pinned).unwrap();
    assert!(!read.complete, "a list cut at the limit is partial");
}

struct Explorer {
    items: Vec<(FsPath, bool)>,
    shell: ShellQuickAccess,
    pinned_now: Vec<String>,
}

impl QuickAccess for Explorer {
    fn tracks(&self, folder: &FsPath) -> bool {
        self.shell.tracks(folder)
    }
    fn pinned(&mut self) -> Option<Snapshot> {
        Some(Snapshot { pinned: synced(self.items.clone(), &self.shell.standard), complete: true })
    }
    fn stamp(&mut self) -> Option<(u64, u128)> {
        Some((1, 0))
    }
    fn set_pinned(&mut self, folder: &FsPath, pin: bool) -> bool {
        self.items.retain(|(path, _)| !path.same(folder));
        if pin {
            self.pinned_now.push(folder.display().into_owned());
            self.items.push((folder.clone(), true));
        }
        true
    }
    fn is_dir(&mut self, _: &FsPath) -> bool {
        true
    }
}

#[test]
fn turning_sync_on_leaves_standard_folders_out_of_bookmarks() {
    let standard = vec![p(r"C:\Users\me\Desktop"), p(r"C:\Users\me\Downloads"), p(r"C:\Users\me\Documents"), p(r"C:\Users\me\Pictures")];
    let items = vec![(p(r"C:\Users\me\Desktop"), true), (p(r"c:\users\me\downloads"), true), (p(r"C:\Users\me\Documents"), true), (p(r"C:\Users\me\Pictures"), true), (p(r"D:\Projects"), true), (p(r"C:\Temp"), false)];
    let shell = ShellQuickAccess { store: None, standard };
    let mut sync = flit_core::quick_sync::QuickSync::new(Box::new(Explorer { items, shell, pinned_now: Vec::new() }));
    let flit = [Location::from_local(p(r"C:\Users\me\Desktop")), Location::from_local(p(r"E:\Work"))];
    let change = sync.enable(&flit);
    assert_eq!(change.added, [p(r"D:\Projects")], "standard folders stay in Places, an ordinary pinned folder becomes a bookmark");
    let pinned = &sync.quick().pinned_now;
    assert!(pinned.iter().any(|x| x == r"E:\Work"));
    assert!(pinned.iter().any(|x| x == r"C:\Users\me\Desktop"), "a standard folder the user bookmarked in Flit may be pinned in Quick access");
    let merged = flit_core::quick_sync::apply_incoming(&flit, &change).unwrap();
    let mut bookmarks = merged.clone();
    for _ in 0..2 * flit_core::quick_sync::HOLD_POLLS {
        if let Some(change) = sync.poll() {
            if let Some(updated) = flit_core::quick_sync::apply_incoming(&bookmarks, &change) {
                bookmarks = updated;
            }
        }
    }
    assert!(sync.quick().items.iter().any(|(path, pinned)| *pinned && path.same(&p(r"C:\Users\me\Desktop"))));
    assert_eq!(bookmarks, merged);
    let mut extended = bookmarks.clone();
    extended.push(Location::from_local(p(r"c:\users\me\downloads")));
    sync.flit_changed(&bookmarks, &extended);
    assert!(sync.quick().pinned_now.iter().any(|x| x.eq_ignore_ascii_case(r"C:\Users\me\Downloads")));
    for _ in 0..=flit_core::quick_sync::HOLD_POLLS {
        assert_eq!(sync.poll(), None);
    }
}

#[test]
fn standard_folders_are_not_reported_as_quick_access_changes() {
    let standard = vec![p(r"C:\Users\me\Desktop"), p(r"C:\Users\me\Music")];
    let before = synced(vec![(p(r"C:\Users\me\Desktop"), true), (p(r"D:\Projects"), true)], &standard);
    let after = synced(vec![(p(r"C:\Users\me\Desktop"), true), (p(r"C:\Users\me\Music"), true), (p(r"D:\Projects"), true)], &standard);
    assert_eq!(before, after, "pinning Music in Explorer does not reach the bookmarks");
    assert_eq!(after, [p(r"D:\Projects")]);
}
