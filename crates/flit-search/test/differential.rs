use crate::engine::{Engine, ResultSet, Visibility};
use crate::index::{lowercase, Checkpoint, IndexRecord, IndexSink, Order, VolumeIndex, NONE};
use crate::proto::{Sort, SortKey};
use crate::query::{parse, Clock, Facts, Plain, Query};
use crate::session::SharedIndex;
use crate::snapshot;
use flit_core::query_attrs::FacetCounts;
use flit_core::{attr, FsPath, Meta};
use std::collections::{BTreeMap, HashSet};

const DAY: i64 = 864_000_000_000;
const TODAY: i64 = 400;
const ROOT_ID: u64 = 5;
const DRIVES: [&str; 3] = ["C:", "D:", "E:"];
const SMALL_QUERIES: [&str; 41] = [
    "",
    "report",
    "rep*",
    "!rep*",
    "*.txt",
    "ext:txt;rs",
    "!ext:rs",
    "size:300..900",
    "!size:0",
    "dm:>=1602-01-25",
    "report | main",
    "<report | main> !ext:txt",
    "file:",
    "folder:",
    "folder: report",
    "path:report",
    "!path:rep",
    "path:report\\main",
    "\\rep",
    "path:*main*",
    "regex:^rep.*\\d$",
    "path:regex:main.*rep",
    "attrib:hidden",
    "!attrib:hidden file:",
    "empty:true",
    "!empty:true folder:",
    "child-count:2..5",
    "folder: <child-count:0 | rep>",
    "depth:2",
    "!depth:1",
    "отчёт",
    "ОТЧЁТ*",
    "i\u{307}stan",
    "a?*",
    "??",
    "\"x y\"",
    "report !main ext:txt size:>0",
    "path:t\\r",
    "path:c:\\",
    "path:.txt\\",
    "NOT <a | b>",
];
const BROAD_QUERIES: [&str; 9] = ["", "!main", "!size:0", "file:", "path:r", "e", "!ext:rs", "regex:[a-r]", "dm:>=1602-01-20"];

struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % limit as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

#[derive(Clone)]
struct Record {
    parent: u64,
    name: Vec<u8>,
    size: u64,
    modified: i64,
    attrs: u32,
}

impl Record {
    fn is_dir(&self) -> bool {
        self.attrs & attr::DIR != 0
    }
}

struct Model {
    root: Vec<u8>,
    records: BTreeMap<u64, Record>,
    next: u64,
}

type Row = (Vec<u8>, Vec<u8>, u64);

impl Model {
    fn dirs(&self) -> Vec<u64> {
        self.records.iter().filter(|(_, r)| r.is_dir() && r.attrs & attr::LINK == 0).map(|(&id, _)| id).collect()
    }

    fn chain(&self, id: u64) -> Vec<u64> {
        std::iter::successors(Some(id), |id| Some(self.records[id].parent)).take_while(|&id| id != ROOT_ID).collect()
    }

    fn path(&self, id: u64) -> Vec<u8> {
        let mut out = self.root.clone();
        for id in self.chain(id).iter().rev() {
            if out.last() != Some(&b'\\') {
                out.push(b'\\');
            }
            out.extend(&self.records[id].name);
        }
        out
    }

    fn put(&self, v: &mut VolumeIndex, id: u64) {
        let r = &self.records[&id];
        v.upsert(&IndexRecord { id, parent: r.parent, name: &r.name, size: r.size, modified: r.modified, attrs: r.attrs });
    }

    fn create(&mut self, rng: &mut Rng, v: &mut VolumeIndex, parent: u64, dir: bool) {
        self.next += 1;
        let hidden = if rng.below(6) == 0 { attr::HIDDEN } else { 0 };
        let link = if dir && rng.below(5) == 0 { attr::LINK } else { 0 };
        let size = if dir { 0 } else { rng.below(12) as u64 * 300 };
        let record = Record { parent, name: random_name(rng), size, modified: (TODAY - rng.below(20) as i64) * DAY, attrs: hidden | link | if dir { attr::DIR } else { 0 } };
        self.records.insert(self.next, record);
        self.put(v, self.next);
    }

    fn mutate(&mut self, rng: &mut Rng, v: &mut VolumeIndex) {
        let dirs = self.dirs();
        let parent = *rng.pick(&dirs);
        let ids: Vec<u64> = self.records.keys().copied().filter(|&id| id != ROOT_ID).collect();
        let action = rng.below(10);
        if ids.is_empty() || action < 4 {
            let dir = rng.below(4) == 0;
            return self.create(rng, v, parent, dir);
        }
        let id = *rng.pick(&ids);
        match action {
            4 | 5 => self.records.get_mut(&id).unwrap().name = random_name(rng),
            6 | 7 if !self.chain(parent).contains(&id) => self.records.get_mut(&id).unwrap().parent = parent,
            8 => self.records.get_mut(&id).unwrap().modified = (TODAY - rng.below(20) as i64) * DAY,
            9 => {
                v.remove(id);
                if rng.below(4) != 0 {
                    let dead: Vec<u64> = ids.into_iter().filter(|&k| self.chain(k).contains(&id)).collect();
                    dead.iter().for_each(|k| drop(self.records.remove(k)));
                    return;
                }
            }
            _ => {}
        }
        self.put(v, id);
    }
}

fn random_name(rng: &mut Rng) -> Vec<u8> {
    const STEMS: [&[u8]; 14] = [b"report", b"Report", b"main", b"MAIN.old", "Отчёт".as_bytes(), "отчёт за".as_bytes(), b"a", b"x y", "İstanbul".as_bytes(), b"\xED\xA0\x80bad", "ﬁle".as_bytes(), b"data", b"entry", b"rep"];
    const EXTENSIONS: [&[u8]; 8] = [b"", b".txt", b".TXT", b".rs", b".tar.gz", b".", ".док".as_bytes(), b".r"];
    let mut name = rng.pick(&STEMS).to_vec();
    if rng.below(2) == 0 {
        name.extend(rng.below(30).to_string().bytes());
    }
    name.extend(*rng.pick(&EXTENSIONS));
    name
}

struct EveryThirdFolderIsPrivate;

fn private(id: u64) -> bool {
    id % 3 == 1
}

impl Visibility for EveryThirdFolderIsPrivate {
    fn can_list(&self, v: &VolumeIndex, dir: u32) -> bool {
        dir == NONE || !private(v.ids[dir as usize])
    }
}

struct World {
    engine: Engine,
    models: Vec<Model>,
}

impl World {
    fn new(rng: &mut Rng, volumes: usize, changes: usize, files: usize) -> Self {
        let mut world = Self { engine: Engine::default(), models: Vec::new() };
        for (k, id) in DRIVES.iter().take(volumes).enumerate() {
            let root = format!("{id}\\").into_bytes();
            let mut v = VolumeIndex::new(id, &root, b'\\');
            let top = Record { parent: ROOT_ID, name: b".".to_vec(), size: 0, modified: 0, attrs: attr::DIR };
            let mut model = Model { root, records: BTreeMap::from([(ROOT_ID, top)]), next: 100 };
            model.put(&mut v, ROOT_ID);
            for _ in 0..changes / (1 + 2 * k) {
                model.mutate(rng, &mut v);
            }
            let dirs = model.dirs();
            for _ in 0..files / (1 + 2 * k) {
                let parent = *rng.pick(&dirs);
                model.create(rng, &mut v, parent, false);
            }
            v.commit();
            if rng.below(2) == 0 {
                v.shrink();
            }
            world.engine.volumes.push(v);
            world.models.push(model);
        }
        world
    }

    fn change(&mut self, rng: &mut Rng) {
        for (model, v) in self.models.iter_mut().zip(&mut self.engine.volumes) {
            for _ in 0..rng.below(30) {
                model.mutate(rng, v);
            }
            v.commit();
            if rng.below(4) == 0 {
                let mut bytes = Vec::new();
                snapshot::try_save(v, Checkpoint { journal: 1, next: 2 }, &mut bytes).unwrap();
                *v = snapshot::load(&bytes).unwrap().0;
            }
        }
        if rng.below(2) == 0 {
            let id = rng.pick(&DRIVES[..self.models.len()]);
            let shared = SharedIndex::new();
            *shared.write() = std::mem::take(&mut self.engine);
            assert!(shared.compact(id));
            self.engine = std::mem::take(&mut *shared.write());
            let v = self.engine.volume_mut(id).unwrap();
            assert_eq!(v.len(), v.live() + 1);
        }
    }

    fn sort(&mut self) {
        for order in [Order::Path, Order::Size, Order::Modified] {
            self.engine.build_order(order);
        }
    }

    fn random_scope(&self, rng: &mut Rng, query: &mut Query) {
        let mut folder = || {
            let model = rng.pick(&self.models);
            FsPath::parse_exact(&model.path(*rng.pick(&model.dirs())))
        };
        let (first, second) = (folder(), folder());
        match rng.below(8) {
            0 => query.paths.under = first,
            1 => query.paths.parent = first,
            2 => query.paths.exclude.extend(first),
            3 => {
                query.paths.under = first;
                query.paths.exclude.extend(second);
            }
            _ => {}
        }
    }

    fn expected(&self, query: &Query, sort: Sort, filtered: bool) -> (Vec<Row>, FacetCounts) {
        let mut hits = Vec::new();
        let mut facets = FacetCounts::default();
        for (volume, model) in self.models.iter().enumerate() {
            let mut children = BTreeMap::<u64, u32>::new();
            for (_, r) in model.records.iter().filter(|(&id, _)| id != ROOT_ID) {
                *children.entry(r.parent).or_default() += 1;
            }
            for (&id, r) in model.records.iter().filter(|(&id, _)| id != ROOT_ID) {
                if filtered && private(r.parent) {
                    continue;
                }
                let path = model.path(id);
                let plain = Plain { name: &r.name, lower_name: &lowercase(&r.name), path: &path, lower_path: &lowercase(&path), size: r.size, modified: r.modified, dir: r.is_dir() };
                let count = (r.attrs & attr::LINK == 0 && !(filtered && r.is_dir() && private(id))).then(|| children.get(&id).copied().unwrap_or(0));
                let facts = Facts { attrs: r.attrs, children: count, depth: Some(model.chain(id).len() as u32), ..Default::default() };
                if query.matches_with(&plain, facts, &|_| false, &|_| false) {
                    facets.add(&r.name, Meta { size: r.size, modified: r.modified, created: 0, attrs: r.attrs }, 0);
                    hits.push((volume, r, if r.parent == ROOT_ID { model.root.clone() } else { model.path(r.parent) }));
                }
            }
        }
        hits.sort_by(|(va, a, _), (vb, b, _)| {
            let by_name = || lowercase(&a.name).cmp(&lowercase(&b.name)).then_with(|| a.name.cmp(&b.name));
            match sort.key {
                SortKey::Name => by_name(),
                SortKey::Size => a.size.cmp(&b.size).then_with(by_name),
                SortKey::Modified => a.modified.cmp(&b.modified).then_with(by_name),
                SortKey::Path => va.cmp(vb),
            }
        });
        if sort.descending {
            hits.reverse();
        }
        (hits.into_iter().map(|(_, r, dir)| (dir, r.name.clone(), r.size)).collect(), facets)
    }

    fn folder_paths_are_unique(&self) -> bool {
        self.models.iter().all(|m| {
            let mut seen = HashSet::new();
            m.dirs().into_iter().all(|id| seen.insert(m.path(id)))
        })
    }

    fn check(&self, rng: &mut Rng, text: &str, seed: u64) {
        let mut query = parse(text, Clock { now: TODAY * DAY, utc_offset_min: 0 }).unwrap();
        self.random_scope(rng, &mut query);
        let sort = Sort { key: *rng.pick(&[SortKey::Name, SortKey::Path, SortKey::Size, SortKey::Modified]), descending: rng.below(2) == 0 };
        let filtered = rng.below(4) == 0;
        let context = format!("seed {seed}, query {text:?}, {:?}, {sort:?}, filtered {filtered}", query.paths);
        let access: Option<&dyn Visibility> = if filtered { Some(&EveryThirdFolderIsPrivate) } else { None };
        let search = || self.engine.search_as(&query, sort, access, &|| false).unwrap();
        let (expected, facets) = self.expected(&query, sort, filtered);
        let mut forward = search();
        assert_eq!(forward.total as usize, expected.len(), "total: {context}");
        let mut all = Vec::new();
        while all.len() < expected.len() {
            let page = rows(&self.engine, &mut forward, all.len(), all.len() + 1024);
            assert!(!page.is_empty(), "empty page: {context}");
            all.extend(page);
        }
        let sorted = |rows: &[Row]| {
            let mut rows = rows.to_vec();
            rows.sort();
            rows
        };
        assert!(sorted(&all) == sorted(&expected), "rows: {context}");
        if sort.key != SortKey::Path {
            let names = |rows: &[Row]| rows.iter().map(|(_, name, size)| (name.clone(), if sort.key == SortKey::Size { *size } else { 0 })).collect::<Vec<_>>();
            assert!(names(&all) == names(&expected), "order: {context}");
        }
        let mut random = search();
        if !all.is_empty() {
            for _ in 0..6 {
                let from = rng.below(all.len());
                let to = from + 1 + rng.below(200);
                assert!(rows(&self.engine, &mut random, from, to) == all[from..to.min(all.len())], "page {from}..{to}: {context}");
            }
        }
        let mut folders = BTreeMap::<&[u8], u64>::new();
        for (dir, _, _) in &expected {
            *folders.entry(dir).or_default() += 1;
        }
        if folders.len() <= 256 {
            let mut counted = BTreeMap::<Vec<u8>, u64>::new();
            for (dir, count) in self.engine.result_folders(&random, &|| false).unwrap() {
                *counted.entry(dir).or_default() += count;
            }
            assert!(counted.iter().map(|(dir, &n)| (dir.as_slice(), n)).eq(folders), "folders: {context}");
        }
        assert_eq!(self.engine.result_facets(&random, 0, &|| false).unwrap(), facets.finish(), "facets: {context}");
        if sort.key == SortKey::Path && !all.is_empty() && self.folder_paths_are_unique() {
            let mut starts = vec![0];
            starts.extend((1..all.len()).filter(|&k| all[k - 1].0 != all[k].0).map(|k| k as u64));
            assert_eq!(self.engine.groups(&mut random).unwrap(), starts, "groups: {context}");
        }
    }
}

fn rows(engine: &Engine, results: &mut ResultSet, from: usize, to: usize) -> Vec<Row> {
    let (batch, dirs) = engine.rows(results, from as u64, to as u64);
    batch.entries(true).unwrap().zip(dirs).map(|((name, meta), dir)| (dir, name.to_vec(), meta.size)).collect()
}

fn run(seed: u64, volumes: usize, changes: usize, files: usize, rounds: usize, queries: &[&str]) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut world = World::new(&mut rng, volumes, changes, files);
    for round in 0..rounds {
        if round > 0 {
            world.change(&mut rng);
        }
        world.sort();
        for text in queries {
            world.check(&mut rng, text, seed);
        }
    }
}

#[test]
fn small_indexes_answer_like_a_naive_search() {
    for seed in 1..=24 {
        run(seed, 1 + seed as usize % 3, [10, 60, 300][seed as usize / 3 % 3], 0, 3, &SMALL_QUERIES);
    }
}

#[test]
fn masked_results_and_deep_pages_answer_like_a_naive_search() {
    for seed in 1..=6 {
        run(seed, 1 + seed as usize % 3, 200, 3000, 2, &BROAD_QUERIES);
    }
}
