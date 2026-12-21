use super::*;

pub fn event_burst(dir: &Path) -> impl Fn() {
    let watches = Mutex::new(Watches { dirs: HashMap::from([(1, (dir.to_owned(), vec![1]))]), keys: HashMap::new() });
    let mut events = Vec::new();
    for i in 0..1024 {
        for word in [1, libc::IN_DELETE, 0, 16] {
            events.extend(word.to_ne_bytes());
        }
        let end = events.len() + 16;
        events.extend(format!("file{i}").as_bytes());
        events.resize(end, 0);
    }
    move || {
        let (mut pending, mut overflow) = (HashMap::new(), false);
        parse(&events, &mut pending, &mut overflow);
        let dirty = std::cell::Cell::new(0);
        flush(&watches, pending, overflow, Delivery::Dirty, &|key, _| dirty.set(key));
        assert_eq!(dirty.get(), 1);
    }
}
