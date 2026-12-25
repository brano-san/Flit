use super::*;
use flit_core::ui::SettingsCmd;

#[test]
fn the_picker_accepts_listing_and_selection_but_cannot_launch_files_or_manage_windows() {
    let path = FsPath::parse("/tmp").unwrap();
    let local = |req| Effect::Provider { provider: ProviderId::Local, req };
    assert!(picker_allows(&local(ProviderRequest::Watch { tab: 1, gen: 2, path: Some(path.clone()) })));
    assert!(picker_allows(&Effect::Window(WindowCmd::Close)));
    assert!(!picker_allows(&local(ProviderRequest::Open { tab: 1, path: path.clone() })));
    assert!(!picker_allows(&Effect::StartDrag(vec![path])));
    assert!(!picker_allows(&Effect::NewWindow(Vec::new())));
    assert!(!picker_allows(&Effect::NewNetworkWindow(Vec::new())));
    assert!(!picker_allows(&Effect::RestoreSession));
    assert!(!picker_allows(&Effect::DeclineSession));
    assert!(!picker_allows(&Effect::Settings(SettingsCmd::CacheSize)));
    assert!(!picker_allows(&Effect::Update(UpdateRequest::Check { manual: true })));
}
