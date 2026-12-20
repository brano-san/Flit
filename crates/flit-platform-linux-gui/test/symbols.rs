library_api! {
    struct Math from ["libflit-missing.so", "libc.so.6", "libm.so.6"] {
        pid = c"getpid": fn() -> libc::pid_t;
        cos = c"cos": fn(f64) -> f64;
    }
}

#[test]
fn unavailable_and_incomplete_tables_fall_back_to_the_next_library() {
    fn thread_safe<T: Send + Sync>() {}
    thread_safe::<Math>();
    let threads = std::array::from_fn::<_, 4, _>(|_| std::thread::spawn(Math::load));
    for thread in threads {
        let api = thread.join().unwrap().unwrap();
        assert_eq!(unsafe { (api.pid)() } as u32, std::process::id());
        assert_eq!(unsafe { (api.cos)(0.0) }, 1.0);
    }
}
