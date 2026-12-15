use super::*;

#[test]
fn mouse_button_mapping_is_symmetric_and_leaves_other_messages_to_windows() {
    for (messages, button, data) in [
        ([WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP], MouseButton::Left, 0),
        ([WM_MBUTTONDOWN, WM_MBUTTONDBLCLK, WM_MBUTTONUP], MouseButton::Middle, 0),
        ([WM_RBUTTONDOWN, WM_RBUTTONDBLCLK, WM_RBUTTONUP], MouseButton::Right, 0),
        ([WM_XBUTTONDOWN, WM_XBUTTONDBLCLK, WM_XBUTTONUP], MouseButton::Back, XBUTTON1),
        ([WM_XBUTTONDOWN, WM_XBUTTONDBLCLK, WM_XBUTTONUP], MouseButton::Forward, XBUTTON2),
    ] {
        for msg in messages {
            assert_eq!(mouse_button(msg, WPARAM(((data as usize) << 16) | 1)), Some(button));
        }
    }
    assert_eq!(mouse_button(WM_SYSKEYDOWN, WPARAM(0)), None);
    assert_eq!(mouse_button(WM_NCLBUTTONDOWN, WPARAM(0)), None);
}

#[test]
fn only_adjacent_surrogates_form_a_character_and_an_orphan_never_inserts_nul() {
    let pending = Cell::default();
    let units = [0xdc00, 0xd83d, 0xde00, 0xd83d, 0x41, 0xde00, 0xd83d, 0xd83d, 0xde00];
    let chars: String = units.into_iter().filter_map(|u| input_char(&pending, u)).collect();
    assert_eq!(chars, "😀A😀");
}
