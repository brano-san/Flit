use super::*;

#[test]
fn only_global_notices_can_fall_back_to_the_active_window() {
    let done = |tab, id| ProviderEvent::OpDone { tab, id, error: Some("notice".into()), report: None };
    let active = Some(2);
    for ev in [done(1, 1), ProviderEvent::Untrashable { tab: 1, id: 1, items: Vec::new() }, ProviderEvent::Denied { tab: 1, error: "denied".into() }] {
        assert_eq!(operation_window(&ev, Some(1), active), Some(1));
        assert_eq!(operation_window(&ev, None, active), None);
    }
    assert_eq!(operation_window(&done(1, 0), None, active), active);
    assert_eq!(operation_window(&done(1, 0), Some(1), active), Some(1));
    assert_eq!(operation_window(&done(0, 0), Some(1), active), active);
}
