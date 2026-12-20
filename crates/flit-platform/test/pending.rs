use super::*;
use flit_core::i18n::Lang;

#[test]
fn inventory_accepts_the_last_object_but_not_the_byte_ceiling() {
    assert!(check_inventory(MAX_OBJECTS, MAX_INVENTORY - 1, false).is_ok());
    for (count, bytes) in [(MAX_OBJECTS + 1, 0), (1, MAX_INVENTORY)] {
        let error = check_inventory(count, bytes, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        for lang in Lang::ALL {
            let message = inventory_error(&error, lang).unwrap();
            assert!(message.contains("100000") && message.contains("64"));
        }
    }
}

#[test]
fn cancellation_still_interrupts_inventory() {
    let error = check_inventory(MAX_OBJECTS + 1, MAX_INVENTORY, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(inventory_error(&error, Lang::En).is_none());
    assert!(inventory_error(&io::ErrorKind::FileTooLarge.into(), Lang::En).is_none());
}
