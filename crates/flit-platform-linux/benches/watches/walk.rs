use super::*;

pub fn full_budget(home: &Path) -> impl FnMut() {
    let mut index = WalkIndex::with_roots(Vec::new()).watching(home.to_owned(), 1);
    let mut tree = Tree::default();
    for id in 0..4096 {
        let path = if id == 0 { home.to_owned() } else { home.join(format!("dir{id}")) };
        tree.dirs.insert(id, Dir { path, modified: 0, children: Vec::new() });
    }
    index.trees.insert("v".into(), tree);
    index.sync("v");
    assert!(index.live.as_ref().is_some_and(|live| live.watched["v"].len() == 1));
    move || {
        if let Some(tree) = index.trees.get_mut("v") {
            tree.shape += 1;
        }
        index.sync("v");
    }
}
