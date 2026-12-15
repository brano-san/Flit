use super::*;

#[test]
fn cancelled_space_map_before_finish_has_no_children() {
    let mut report = Report::new();
    report.push(0, b"f", 1, 1);
    let ctl = OpCtl::default();
    ctl.cancel();
    report.finish(&ctl);
    assert!(report.children(0).is_empty());
    assert!(report.children(1).is_empty());
}

#[test]
fn cancelled_space_map_during_finish_never_exposes_partial_order() {
    for stop in [2, 3, 4] {
        let mut report = Report::new();
        let folder = report.push(0, b"folder", 0, 0).unwrap();
        for _ in 0..4100 {
            report.push(folder, b"f", 1, 1);
        }
        let ctl = OpCtl::default();
        let mut checks = 0;
        report.finish_with(|| {
            checks += 1;
            if checks == stop {
                ctl.cancel();
            }
            ctl.is_cancelled()
        });
        assert!(ctl.is_cancelled());
        assert!(report.children(0).is_empty());
        assert!(report.children(folder).is_empty());
    }
}
