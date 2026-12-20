use super::*;

#[test]
fn the_thread_keeps_its_first_apartment_and_balances_ole() {
    std::thread::spawn(|| {
        enter(Model::Sta).unwrap();
        enter(Model::Sta).unwrap();
        enter(Model::Mta).unwrap();
        assert_eq!(APARTMENT.get(), Some(Model::Sta));
        assert!(MISMATCH.get());
        {
            let _guard = OleGuard;
            ensure_ole().unwrap();
            ensure_ole().unwrap();
            assert!(OLE.get());
        }
        assert!(!OLE.get());
    })
    .join()
    .unwrap();
}

#[test]
fn externally_initialized_threads_keep_their_apartment() {
    std::thread::spawn(|| {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().unwrap();
        enter(Model::Sta).unwrap();
        assert_eq!(APARTMENT.get(), Some(Model::Mta));
        assert!(MISMATCH.get());
        assert!(ensure_ole().is_err());
        assert!(!OLE.get());
    })
    .join()
    .unwrap();
}
