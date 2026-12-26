#![allow(non_upper_case_globals)]

use flit_core::a11y::{Node, Role, Tree, ROOT_ID};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4, VT_UNKNOWN};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows_core::{implement, Error, IUnknown, IUnknownImpl, Interface, Result, BOOL, BSTR, HRESULT, PCWSTR};

pub(crate) const WM_A11Y_INVOKE: u32 = WM_APP + 4;
pub(crate) const WM_A11Y_FOCUS: u32 = WM_APP + 5;
pub(crate) const WM_A11Y_SELECT: u32 = WM_APP + 6;

pub(crate) struct Hub {
    hwnd: isize,
    tree: Mutex<Tree>,
}

pub(crate) struct Access {
    pub hub: Arc<Hub>,
    pub root: IRawElementProviderSimple,
}

impl Access {
    pub fn new(hwnd: HWND, tree: Tree) -> Self {
        let hub = Arc::new(Hub { hwnd: hwnd.0 as isize, tree: Mutex::new(tree) });
        let root = Element { hub: hub.clone(), id: ROOT_ID }.into();
        Self { hub, root }
    }

    pub fn update(&self, tree: Tree) {
        let mut cur = self.hub.tree.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut *cur, tree);
        let focused = cur.focus.map(|k| cur.nodes[k].id);
        let reshaped = old.nodes.len() != cur.nodes.len() || old.nodes.iter().zip(&cur.nodes).any(|(a, b)| a.id != b.id || a.parent != b.parent);
        let picked = cur.nodes.iter().find(|n| n.selected && n.role.selectable() && !old.find(n.id).is_some_and(|k| old.nodes[k].selected)).map(|n| n.id);
        let announcement = cur.announcement(Some(&old)).map(|n| n.id);
        let changes = changed_properties(&old, &cur);
        drop(cur);
        if reshaped {
            unsafe {
                let _ = UiaRaiseStructureChangedEvent(&self.root, StructureChangeType_ChildrenInvalidated, std::ptr::null_mut(), 0);
            }
        }
        if focused.is_some() && focused != old.focus.map(|k| old.nodes[k].id) {
            self.raise(focused, UIA_AutomationFocusChangedEventId);
        }
        self.raise(picked, UIA_SelectionItem_ElementSelectedEventId);
        self.raise(announcement, UIA_LiveRegionChangedEventId);
        for (id, property, before, after) in changes {
            let el: IRawElementProviderSimple = Element { hub: self.hub.clone(), id }.into();
            unsafe {
                let _ = UiaRaiseAutomationPropertyChangedEvent(&el, property, &before, &after);
            }
        }
    }

    fn raise(&self, id: Option<u64>, event: UIA_EVENT_ID) {
        let Some(id) = id else { return };
        let el: IRawElementProviderSimple = Element { hub: self.hub.clone(), id }.into();
        unsafe {
            let _ = UiaRaiseAutomationEvent(&el, event);
        }
    }
}

fn changed_properties(old: &Tree, new: &Tree) -> Vec<(u64, UIA_PROPERTY_ID, VARIANT, VARIANT)> {
    let before: HashMap<_, _> = old.nodes.iter().map(|n| (n.id, n)).collect();
    let change = |n: &Node| {
        let o = before.get(&n.id).filter(|o| o.role == n.role)?;
        let (property, was, is) = match n.role {
            Role::CheckBox if o.selected != n.selected => (UIA_ToggleToggleStatePropertyId, int(toggle_state(o.selected).0), int(toggle_state(n.selected).0)),
            Role::Edit if o.value != n.value => (UIA_ValueValuePropertyId, text(&o.value), text(&n.value)),
            Role::TreeItem if o.level.is_some() && n.level.is_some() && o.expanded != n.expanded => (UIA_ExpandCollapseExpandCollapseStatePropertyId, int(expansion_state(o.expanded).0), int(expansion_state(n.expanded).0)),
            _ => return None,
        };
        Some((n.id, property, was, is))
    };
    new.nodes.iter().filter_map(change).collect()
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot, IInvokeProvider, ISelectionProvider, ISelectionItemProvider, IToggleProvider, IExpandCollapseProvider, IValueProvider)]
struct Element {
    hub: Arc<Hub>,
    id: u64,
}

fn gone() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn control_type(role: Role) -> UIA_CONTROLTYPE_ID {
    match role {
        Role::Window | Role::Dialog => UIA_WindowControlTypeId,
        Role::TabList => UIA_TabControlTypeId,
        Role::Tab => UIA_TabItemControlTypeId,
        Role::ToolBar => UIA_ToolBarControlTypeId,
        Role::Button => UIA_ButtonControlTypeId,
        Role::CheckBox => UIA_CheckBoxControlTypeId,
        Role::ComboBox => UIA_ComboBoxControlTypeId,
        Role::Group => UIA_GroupControlTypeId,
        Role::Link => UIA_HyperlinkControlTypeId,
        Role::Edit => UIA_EditControlTypeId,
        Role::Tree => UIA_TreeControlTypeId,
        Role::TreeItem => UIA_TreeItemControlTypeId,
        Role::List => UIA_ListControlTypeId,
        Role::ListItem => UIA_ListItemControlTypeId,
        Role::DataGrid => UIA_DataGridControlTypeId,
        Role::DataItem => UIA_DataItemControlTypeId,
        Role::Header => UIA_HeaderControlTypeId,
        Role::HeaderItem => UIA_HeaderItemControlTypeId,
        Role::Pane => UIA_PaneControlTypeId,
        Role::Text => UIA_TextControlTypeId,
        Role::Status | Role::Alert => UIA_StatusBarControlTypeId,
    }
}

fn text(s: &str) -> VARIANT {
    VARIANT::from(s)
}

fn flag(b: bool) -> VARIANT {
    VARIANT::from(b)
}

fn int(i: i32) -> VARIANT {
    VARIANT::from(i)
}

impl Element {
    fn hwnd(&self) -> HWND {
        HWND(self.hub.hwnd as _)
    }

    fn with<T>(&self, f: impl FnOnce(&Tree, usize) -> T) -> Result<T> {
        let tree = self.hub.tree.lock().unwrap_or_else(|e| e.into_inner());
        let k = tree.find(self.id).ok_or_else(gone)?;
        Ok(f(&tree, k))
    }

    fn other(&self, id: Option<u64>) -> Result<IRawElementProviderFragment> {
        id.map(|id| Element { hub: self.hub.clone(), id }.into()).ok_or_else(Error::empty)
    }

    fn post(&self, msg: u32) -> Result<()> {
        self.with(|_, _| ())?;
        unsafe { PostMessageW(Some(self.hwnd()), msg, WPARAM(self.id as usize), LPARAM(0)) }
    }

    fn invokable(role: Role) -> bool {
        matches!(role, Role::Button | Role::ComboBox | Role::Tab | Role::TreeItem | Role::ListItem | Role::DataItem | Role::HeaderItem | Role::Link)
    }

    fn set_expanded(&self, desired: bool) -> Result<()> {
        match self.with(|t, k| t.nodes[k].expanded)? {
            Some(current) if current == desired => Ok(()),
            Some(_) => self.post(WM_A11Y_INVOKE),
            None => Err(Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32))),
        }
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let (role, level) = self.with(|t, k| (t.nodes[k].role, t.nodes[k].level))?;
        let me = self.to_object();
        match pattern {
            UIA_InvokePatternId if Element::invokable(role) => me.to_interface::<IInvokeProvider>().cast(),
            UIA_SelectionPatternId if role.container() => me.to_interface::<ISelectionProvider>().cast(),
            UIA_ValuePatternId if role == Role::Edit => me.to_interface::<IValueProvider>().cast(),
            UIA_SelectionItemPatternId if role.selectable() => me.to_interface::<ISelectionItemProvider>().cast(),
            UIA_TogglePatternId if role == Role::CheckBox => me.to_interface::<IToggleProvider>().cast(),
            UIA_ExpandCollapsePatternId if role == Role::TreeItem && level.is_some() => me.to_interface::<IExpandCollapseProvider>().cast(),
            _ => Err(Error::empty()),
        }
    }

    fn GetPropertyValue(&self, prop: UIA_PROPERTY_ID) -> Result<VARIANT> {
        self.with(|t, k| {
            let n = &t.nodes[k];
            match prop {
                UIA_NamePropertyId => text(&n.name),
                UIA_ControlTypePropertyId => int(control_type(n.role).0),
                UIA_HelpTextPropertyId if !n.help.is_empty() || n.role == Role::Edit => text(&n.help),
                UIA_HelpTextPropertyId => text(&n.value),
                UIA_ValueValuePropertyId => text(&n.value),
                UIA_IsEnabledPropertyId => flag(n.enabled),
                UIA_HasKeyboardFocusPropertyId => flag(t.focus == Some(k)),
                UIA_IsKeyboardFocusablePropertyId => flag(!matches!(n.role, Role::Text | Role::Status | Role::Alert)),
                UIA_LiveSettingPropertyId if n.role == Role::Status => int(Polite.0),
                UIA_LiveSettingPropertyId if n.role == Role::Alert => int(Assertive.0),
                UIA_SelectionItemIsSelectedPropertyId => flag(n.selected),
                UIA_LevelPropertyId => n.level.map(|level| int(level as i32)).unwrap_or_default(),
                UIA_ExpandCollapseExpandCollapseStatePropertyId if n.role == Role::TreeItem && n.level.is_some() => int(expansion_state(n.expanded).0),
                UIA_ToggleToggleStatePropertyId => int(toggle_state(n.selected).0),
                UIA_AutomationIdPropertyId if k != 0 => text(&format!("{:x}", n.id)),
                UIA_FrameworkIdPropertyId => text("Flit"),
                _ => VARIANT::default(),
            }
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.id == ROOT_ID {
            unsafe { UiaHostProviderFromHwnd(self.hwnd()) }
        } else {
            Err(Error::empty())
        }
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let to = self.with(|t, k| {
            let n = &t.nodes[k];
            let pick = match dir {
                NavigateDirection_Parent if k != 0 => Some(n.parent),
                NavigateDirection_NextSibling => t.sibling(k, 1),
                NavigateDirection_PreviousSibling => t.sibling(k, -1),
                NavigateDirection_FirstChild => n.children.first().copied(),
                NavigateDirection_LastChild => n.children.last().copied(),
                _ => None,
            };
            pick.map(|c| t.nodes[c].id)
        })?;
        self.other(to)
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        if self.id == ROOT_ID {
            return Ok(std::ptr::null_mut());
        }
        let parts = [UiaAppendRuntimeId as i32, (self.id >> 32) as i32, self.id as i32];
        unsafe {
            let sa = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
            for (i, v) in parts.iter().enumerate() {
                SafeArrayPutElement(sa, &(i as i32), v as *const i32 as *const _)?;
            }
            Ok(sa)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if self.id == ROOT_ID {
            return Ok(UiaRect::default());
        }
        let r = self.with(|t, k| t.nodes[k].bounds)?;
        let mut p = POINT { x: r.x as i32, y: r.y as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd(), &mut p);
        }
        Ok(UiaRect { left: p.x as f64, top: p.y as f64, width: r.w as f64, height: r.h as f64 })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        self.post(WM_A11Y_FOCUS)
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Element { hub: self.hub.clone(), id: ROOT_ID }.into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Element_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let mut p = POINT { x: x as i32, y: y as i32 };
        unsafe {
            let _ = ScreenToClient(self.hwnd(), &mut p);
        }
        let tree = self.hub.tree.lock().unwrap_or_else(|e| e.into_inner());
        let id = tree.nodes[tree.at(p.x as f32, p.y as f32)].id;
        drop(tree);
        self.other(Some(id))
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let tree = self.hub.tree.lock().unwrap_or_else(|e| e.into_inner());
        let id = tree.focus.filter(|&k| k != 0).map(|k| tree.nodes[k].id);
        drop(tree);
        self.other(id)
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.post(WM_A11Y_INVOKE)
    }
}

fn expansion_state(expanded: Option<bool>) -> ExpandCollapseState {
    match expanded {
        None => ExpandCollapseState_LeafNode,
        Some(false) => ExpandCollapseState_Collapsed,
        Some(true) => ExpandCollapseState_Expanded,
    }
}

impl IExpandCollapseProvider_Impl for Element_Impl {
    fn Expand(&self) -> Result<()> {
        self.set_expanded(true)
    }

    fn Collapse(&self) -> Result<()> {
        self.set_expanded(false)
    }

    fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
        self.with(|t, k| expansion_state(t.nodes[k].expanded))
    }
}

impl ISelectionProvider_Impl for Element_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        let selected: Vec<u64> = self.with(|t, k| t.nodes[k].children.iter().map(|&c| &t.nodes[c]).filter(|n| n.selected && n.role.selectable()).map(|n| n.id).collect())?;
        unsafe {
            let sa = SafeArrayCreateVector(VT_UNKNOWN, 0, selected.len() as u32);
            for (i, id) in selected.into_iter().enumerate() {
                let item: IRawElementProviderSimple = Element { hub: self.hub.clone(), id }.into();
                SafeArrayPutElement(sa, &(i as i32), item.as_raw())?;
            }
            Ok(sa)
        }
    }

    fn CanSelectMultiple(&self) -> Result<BOOL> {
        Ok(self.with(|t, k| t.nodes[k].multiple)?.into())
    }

    fn IsSelectionRequired(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, _: &PCWSTR) -> Result<()> {
        Err(Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32)))
    }

    fn Value(&self) -> Result<BSTR> {
        self.with(|t, k| BSTR::from(t.nodes[k].value.as_str()))
    }

    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(self.with(|t, k| !t.nodes[k].enabled)?.into())
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.post(WM_A11Y_SELECT)
    }

    fn AddToSelection(&self) -> Result<()> {
        Err(Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32)))
    }

    fn RemoveFromSelection(&self) -> Result<()> {
        Err(Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32)))
    }

    fn IsSelected(&self) -> Result<BOOL> {
        Ok(self.with(|t, k| t.nodes[k].selected)?.into())
    }

    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        let parent = self.with(|t, k| t.nodes[t.nodes[k].parent].id)?;
        Ok(Element { hub: self.hub.clone(), id: parent }.into())
    }
}

fn toggle_state(on: bool) -> ToggleState {
    if on {
        ToggleState_On
    } else {
        ToggleState_Off
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        self.post(WM_A11Y_INVOKE)
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(toggle_state(self.with(|t, k| t.nodes[k].selected)?))
    }
}

#[cfg(test)]
#[path = "../test/uia.rs"]
mod tests;
