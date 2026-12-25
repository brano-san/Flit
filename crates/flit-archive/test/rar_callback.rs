use super::*;

const UNREADABLE: sys::LPARAM = 1;

#[test]
fn volume_names_are_never_read_and_a_missing_volume_stops_the_archive() {
    assert_eq!(callback(sys::UCM_CHANGEVOLUMEW, 0, UNREADABLE, sys::RAR_VOL_NOTIFY), 0);
    assert_eq!(callback(sys::UCM_CHANGEVOLUMEW, 0, UNREADABLE, sys::RAR_VOL_ASK), -1);
    assert_eq!(callback(sys::UCM_CHANGEVOLUME, 0, UNREADABLE, sys::RAR_VOL_NOTIFY), 0);
}

#[test]
fn a_password_stays_inside_the_buffer_and_ends_with_zero() {
    for (password, expected) in [("", [0, 0, 0, 0, 9]), ("ab", [97, 98, 0, 0, 9]), ("abcdef", [97, 98, 99, 0, 9])] {
        let password = wide(password);
        let mut session = Session { password: &password, data: &mut |_| true };
        let mut buffer: [sys::WCHAR; 5] = [9; 5];
        assert_eq!(callback(sys::UCM_NEEDPASSWORDW, &raw mut session as sys::LPARAM, buffer.as_mut_ptr() as sys::LPARAM, 4), 0);
        assert_eq!(buffer, expected);
    }
}
