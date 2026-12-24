use super::*;

pub(crate) struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 33) as usize) % n
    }

    pub fn path(&mut self) -> FsPath {
        const ROOTS: [&str; 6] = [r"C:\", r"D:\", r"\\srv\share\", r"\\SRV\share\", "/", r"C:\"];
        const NAMES: [&str; 9] = ["a", "A", "ab", "b", "B c", "d", "e", "é", "f.txt"];
        let mut path = FsPath::parse(ROOTS[self.below(ROOTS.len())]).unwrap();
        for _ in 0..self.below(4) {
            path = path.join(NAMES[self.below(NAMES.len())].as_bytes());
        }
        path
    }
}

#[test]
fn holders_of_a_path_are_the_equal_paths_and_the_folders_it_is_inside() {
    let mut random = Random::new(1);
    let special = [r"C:\", r"\\srv\share", r"\\srv", "ftp://host/a", "ftp://HOST/a/b", "shell:RecycleBinFolder", r"\\?\Volume{1}\a", "/", r"\\srv\shares\a"].map(FsPath::parse);
    for _ in 0..300 {
        let mut paths: Vec<FsPath> = (0..12).map(|_| random.path()).collect();
        paths.extend(special.iter().flatten().filter(|_| random.below(2) == 0).cloned());
        paths.extend((random.below(4) == 0).then(FsPath::computer));
        let mut index = PathIndex::default();
        for (n, path) in paths.iter().enumerate() {
            index.at(path).push(n);
        }
        for path in &paths {
            let mut held: Vec<usize> = index.equal(path).chain(index.above(path)).collect();
            held.sort_unstable();
            held.dedup();
            let expected: Vec<usize> = (0..paths.len()).filter(|&n| path.same(&paths[n]) || path.is_inside(&paths[n])).collect();
            assert_eq!(held, expected, "{path:?} among {paths:?}");
        }
    }
}

#[test]
fn paths_are_beside_each_other_only_in_one_spelling_of_the_same_folder() {
    let p = |s: &str| FsPath::parse(s).unwrap();
    for (a, b, beside) in [
        (r"C:\x\a", r"C:\x\b", true),
        (r"C:\a", r"C:\b", true),
        (r"C:\x\a", r"C:\X\b", false),
        (r"C:\x\a", r"C:\xy\b", false),
        (r"C:\x\a", r"C:\x", false),
        (r"C:\x", r"C:\", false),
        (r"C:\", r"C:\", false),
        (r"\\s\h\a", r"\\s\h\b", true),
        (r"\\s\h\a", r"\\s\i\b", false),
        ("/a/x", "/a/y", true),
        ("/x", "/", false),
    ] {
        assert_eq!((p(a).beside(&p(b)), p(b).beside(&p(a))), (beside, beside), "{a} and {b}");
        assert!(!beside || p(a).parent() == p(b).parent());
    }
}
