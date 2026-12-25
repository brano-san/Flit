use super::*;
use flit_core::render::Rect;
use std::sync::mpsc;
use windows::core::w;
use windows::Win32::Foundation::LRESULT;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

#[test]
fn property_values_have_the_expected_variant_types() {
    use windows::Win32::System::Variant::{VT_BOOL, VT_BSTR};
    assert_eq!(text("Flit").vt(), VT_BSTR);
    assert_eq!(flag(true).vt(), VT_BOOL);
    assert_eq!(flag(false).vt(), VT_BOOL);
    assert_eq!(int(-1).vt(), VT_I4);
}

#[test]
fn toggled_boxes_edited_fields_and_opened_branches_report_their_new_state() {
    let old = sample();
    assert!(changed_properties(&old, &old).is_empty());
    let mut new = sample();
    let at = |id| old.find(id).unwrap();
    new.nodes[at(21)].selected = false;
    new.nodes[at(5)].value = "*.rs".into();
    new.nodes[at(40)].expanded = Some(true);
    new.nodes[at(30)].selected = true;
    new.add(0, 6, Role::Edit, "New field", Rect::default());
    let changes: Vec<_> = changed_properties(&old, &new).into_iter().map(|(id, property, was, is)| (id, property, was.to_string(), is.to_string())).collect();
    let expected = [(21, UIA_ToggleToggleStatePropertyId, "1", "0"), (5, UIA_ValueValuePropertyId, "*.txt", "*.rs"), (40, UIA_ExpandCollapseExpandCollapseStatePropertyId, "0", "1")];
    assert_eq!(changes, expected.map(|(id, property, was, is)| (id, property, was.to_owned(), is.to_owned())));
}

const WM_TEST_FOCUS: u32 = WM_APP + 20;
const WM_TEST_GROW: u32 = WM_APP + 21;

thread_local! {
    static ACCESS: std::cell::RefCell<Option<Access>> = const { std::cell::RefCell::new(None) };
}

static POSTED: Mutex<Vec<(u32, u64)>> = Mutex::new(Vec::new());

fn sample() -> Tree {
    let mut t = Tree::new("Flit test", Rect::new(0.0, 0.0, 400.0, 300.0));
    let bar = t.add(0, 2, Role::ToolBar, "Commands", Rect::new(0.0, 0.0, 400.0, 30.0));
    let copy = t.add(bar, 20, Role::Button, "Copy", Rect::new(0.0, 0.0, 60.0, 30.0));
    t.nodes[copy].help = "Copy the selection".into();
    let hidden = t.add(bar, 21, Role::CheckBox, "Hidden files", Rect::new(60.0, 0.0, 60.0, 30.0));
    t.nodes[hidden].selected = true;
    let files = t.add(0, 3, Role::List, "Files", Rect::new(0.0, 30.0, 400.0, 270.0));
    t.nodes[files].multiple = true;
    t.add(files, 30, Role::ListItem, "a.txt", Rect::new(0.0, 30.0, 400.0, 20.0));
    for (id, name) in [(32, "c.txt"), (33, "d.txt")] {
        let row = t.add(files, id, Role::ListItem, name, Rect::new(0.0, 70.0, 400.0, 20.0));
        t.nodes[row].selected = true;
    }
    let filter = t.add(0, 5, Role::Edit, "Filter", Rect::new(0.0, 270.0, 400.0, 30.0));
    t.nodes[filter].value = "*.txt".into();
    let tree = t.add(0, 4, Role::Tree, "JSON", Rect::new(0.0, 90.0, 400.0, 100.0));
    let items = t.add(tree, 40, Role::TreeItem, "items: [3]", Rect::new(0.0, 90.0, 400.0, 20.0));
    t.nodes[items].level = Some(2);
    t.nodes[items].expanded = Some(false);
    t.focus = Some(copy);
    t
}

fn with_access(f: impl FnOnce(&Access)) {
    ACCESS.with_borrow(|a| a.as_ref().map(f));
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_GETOBJECT if lp.0 as i32 == UiaRootObjectId => {
            let root = ACCESS.with_borrow_mut(|a| a.get_or_insert_with(|| Access::new(hwnd, sample())).root.clone());
            return UiaReturnRawElementProvider(hwnd, wp, lp, &root);
        }
        WM_A11Y_INVOKE | WM_A11Y_FOCUS | WM_A11Y_SELECT => POSTED.lock().unwrap().push((msg, wp.0 as u64)),
        WM_TEST_FOCUS => with_access(|a| {
            let el: IRawElementProviderFragment = Element { hub: a.hub.clone(), id: wp.0 as u64 }.into();
            let _ = el.SetFocus();
        }),
        WM_TEST_GROW => with_access(|a| {
            let mut t = sample();
            t.add(3, 31, Role::ListItem, "b.txt", Rect::new(0.0, 50.0, 400.0, 20.0));
            a.update(t);
        }),
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn hidden_window(tx: mpsc::Sender<isize>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("FlitUiaSmoke");
        let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, class, w!("Flit test"), WS_POPUP, -32000, -32000, 400, 300, None, None, Some(hinst.into()), None).unwrap();
        tx.send(hwnd.0 as isize).unwrap();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

fn wait_for(want: (u32, u64)) {
    let start = std::time::Instant::now();
    while !POSTED.lock().unwrap().contains(&want) {
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{want:?} never arrived: {:?}", POSTED.lock().unwrap());
        std::thread::yield_now();
    }
}

unsafe fn names(uia: &IUIAutomation, root: &IUIAutomationElement) -> Vec<(String, UIA_CONTROLTYPE_ID, String)> {
    let all = root.FindAll(TreeScope_Descendants, &uia.CreateTrueCondition().unwrap()).unwrap();
    (0..all.Length().unwrap())
        .map(|i| {
            let e = all.GetElement(i).unwrap();
            (e.CurrentName().unwrap().display().to_string(), e.CurrentControlType().unwrap(), e.CurrentHelpText().unwrap().display().to_string())
        })
        .collect()
}

#[test]
fn a_hidden_window_exposes_names_roles_and_help_through_ui_automation() {
    let (tx, rx) = mpsc::channel();
    let ui = std::thread::spawn(move || hidden_window(tx));
    let hwnd = HWND(rx.recv().unwrap() as _);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = windows::core::create_instance(&CUIAutomation).unwrap();
        let root = uia.ElementFromHandle(hwnd).unwrap();
        assert_eq!(root.CurrentName().unwrap().display().to_string(), "Flit test");
        let seen = names(&uia, &root);
        assert!(seen.contains(&("Commands".into(), UIA_ToolBarControlTypeId, String::new())), "{seen:?}");
        assert!(seen.contains(&("Copy".into(), UIA_ButtonControlTypeId, "Copy the selection".into())), "{seen:?}");
        assert!(seen.contains(&("Files".into(), UIA_ListControlTypeId, String::new())), "{seen:?}");
        assert!(seen.contains(&("Filter".into(), UIA_EditControlTypeId, String::new())), "the text of a field is its value, not also its help: {seen:?}");
        assert!(seen.iter().any(|(n, t, _)| n == "Hidden files" && *t == UIA_CheckBoxControlTypeId), "{seen:?}");

        let by_name = |name: &str| root.FindFirst(TreeScope_Descendants, &uia.CreatePropertyCondition(UIA_NamePropertyId, &text(name)).unwrap()).unwrap();
        let toggle: IUIAutomationTogglePattern = by_name("Hidden files").GetCurrentPatternAs(UIA_TogglePatternId).unwrap();
        assert_eq!(toggle.CurrentToggleState().unwrap(), ToggleState_On);
        toggle.Toggle().unwrap();
        wait_for((WM_A11Y_INVOKE, 21));

        let row: IUIAutomationSelectionItemPattern = by_name("a.txt").GetCurrentPatternAs(UIA_SelectionItemPatternId).unwrap();
        row.Select().unwrap();
        wait_for((WM_A11Y_SELECT, 30));

        let list: IUIAutomationSelectionPattern = by_name("c.txt").GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).unwrap().CurrentSelectionContainer().unwrap().GetCurrentPatternAs(UIA_SelectionPatternId).unwrap();
        let selected = list.GetCurrentSelection().unwrap();
        let selected: Vec<_> = (0..selected.Length().unwrap()).map(|i| selected.GetElement(i).unwrap().CurrentName().unwrap().display().to_string()).collect();
        assert_eq!(selected, ["c.txt", "d.txt"]);
        assert!(list.CurrentCanSelectMultiple().unwrap().as_bool());
        let tree: IUIAutomationSelectionPattern = by_name("JSON").GetCurrentPatternAs(UIA_SelectionPatternId).unwrap();
        assert_eq!((tree.GetCurrentSelection().unwrap().Length().unwrap(), tree.CurrentCanSelectMultiple().unwrap().as_bool()), (0, false));
        let filter: IUIAutomationValuePattern = by_name("Filter").GetCurrentPatternAs(UIA_ValuePatternId).unwrap();
        assert_eq!(filter.CurrentValue().unwrap().display().to_string(), "*.txt");
        assert!(!filter.CurrentIsReadOnly().unwrap().as_bool(), "a screen reader must not call a field that takes typing read-only");
        assert!(filter.SetValue(&BSTR::from("x")).is_err());

        let items = by_name("items: [3]");
        assert_eq!(items.CurrentControlType().unwrap(), UIA_TreeItemControlTypeId);
        assert_eq!(i32::try_from(&items.GetCurrentPropertyValue(UIA_LevelPropertyId).unwrap()).unwrap(), 2);
        let branch: IUIAutomationExpandCollapsePattern = items.GetCurrentPatternAs(UIA_ExpandCollapsePatternId).unwrap();
        assert_eq!(branch.CurrentExpandCollapseState().unwrap(), ExpandCollapseState_Collapsed);
        branch.Expand().unwrap();
        wait_for((WM_A11Y_INVOKE, 40));

        PostMessageW(Some(hwnd), WM_TEST_FOCUS, WPARAM(20), LPARAM(0)).unwrap();
        wait_for((WM_A11Y_FOCUS, 20));

        PostMessageW(Some(hwnd), WM_TEST_GROW, WPARAM(0), LPARAM(0)).unwrap();
        let start = std::time::Instant::now();
        while !names(&uia, &root).iter().any(|(n, ..)| n == "b.txt") {
            assert!(start.elapsed() < std::time::Duration::from_secs(5), "the new row never showed up");
            std::thread::yield_now();
        }

        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        let _ = PostMessageW(Some(hwnd), WM_QUIT, WPARAM(0), LPARAM(0));
    }
    ui.join().unwrap();
}
