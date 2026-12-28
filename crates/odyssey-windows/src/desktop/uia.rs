//! Native UI Automation for the owner-drawn client. The STA owns the app.
//! Providers hold only a window and an identity for a visible hit, never a
//! borrowed App or a snapshot of the directory.
#![allow(non_upper_case_globals)]
use super::*;
use windows::{
    Win32::System::{
        Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement},
        Variant::{VARENUM, VT_UNKNOWN},
    },
    core::{BOOL, HRESULT, IUnknown, IUnknownImpl},
};

use std::ffi::c_void;

optional_windows_api!(Automation, "uiautomationcore.dll", {
    respond: unsafe extern "system" fn(HWND, WPARAM, LPARAM, *mut c_void) -> LRESULT => "UiaReturnRawElementProvider",
    listening: unsafe extern "system" fn() -> BOOL => "UiaClientsAreListening",
    raise: unsafe extern "system" fn(*mut c_void, UIA_EVENT_ID) -> HRESULT => "UiaRaiseAutomationEvent",
    host: unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT => "UiaHostProviderFromHwnd",
});

#[test]
fn system_automation_entrypoints_are_available() {
    assert!(Automation::get().is_some());
}

thread_local! {
    static LISTENING: Cell<bool> = const { Cell::new(false) };
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    ISelectionProvider
)]
struct Root {
    element: Element,
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    ISelectionItemProvider
)]
struct Child {
    element: Element,
}

struct Element {
    window: usize,
    child: Option<Request>,
}

fn root(window: usize) -> IRawElementProviderSimple {
    Root {
        element: Element {
            window,
            child: None,
        },
    }
    .into()
}

fn child(a: &App, id: usize, action: A) -> IRawElementProviderSimple {
    Child {
        element: Element {
            window: a.hwnd.0 as usize,
            child: Some(Request::new(a, action, id)),
        },
    }
    .into()
}

fn provider(a: &App, id: usize) -> Result<IRawElementProviderSimple> {
    if id == 0 {
        return Ok(root(a.hwnd.0 as usize));
    }
    Ok(child(a, id, node(a, id)?.1))
}

pub(super) fn object(hwnd: HWND, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(api) = Automation::get() else {
        return unsafe { DefWindowProcW(hwnd, WM_GETOBJECT, w, l) };
    };
    LISTENING.set(true);
    let provider = root(hwnd.0 as usize);
    unsafe { (api.respond)(hwnd, w, l, provider.as_raw()) }
}

pub(super) fn announcement(a: &App, id: usize) -> impl FnOnce() + 'static + use<> {
    let listening = LISTENING.get();
    let hwnd = a.hwnd;
    let focused = if listening && unsafe { GetFocus() } == hwnd {
        provider(a, id).ok()
    } else {
        None
    };
    move || {
        if listening
            && let Some(api) = Automation::get()
            && unsafe { (api.listening)() }.as_bool()
        {
            unsafe {
                if let Some(focused) = focused {
                    let _ = (api.raise)(focused.as_raw(), UIA_AutomationFocusChangedEventId);
                }
                let _ = (api.raise)(
                    root(hwnd.0 as usize).as_raw(),
                    UIA_Selection_InvalidatedEventId,
                );
            }
        }
    }
}

fn unavailable() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn control_type(action: A) -> UIA_CONTROLTYPE_ID {
    match action {
        A::Empty => UIA_ListControlTypeId,
        A::Tab(_) => UIA_TabItemControlTypeId,
        A::Item(..) => UIA_ListItemControlTypeId,
        A::Header(..) => UIA_HeaderItemControlTypeId,
        _ => UIA_ButtonControlTypeId,
    }
}

pub(super) fn shortcut(action: A) -> &'static str {
    match action {
        A::Item(..) => "Enter",
        A::Back => "Alt+Left",
        A::Forward => "Alt+Right",
        A::Up => "Alt+Up",
        A::Home => "Alt+Home",
        A::NewTab => "Ctrl+T",
        A::New => "Ctrl+Shift+N",
        A::Refresh => "F5",
        A::Sidebar => "Ctrl+B",
        A::Path => "Ctrl+L",
        A::Search => "Ctrl+F",
        A::Jobs => "Ctrl+J",
        A::Split => "F3",
        A::Preview => "Space",
        A::Restore => "Ctrl+Z",
        A::View(View::Grid) => "Ctrl+1",
        A::View(View::List) => "Ctrl+2",
        A::View(View::Columns) => "Ctrl+3",
        A::View(View::Gallery) => "Ctrl+4",
        _ => "",
    }
}

// SAFEARRAY takes its own reference to each VT_UNKNOWN. Destroy the whole
// array on failure, otherwise COM takes ownership of it.
fn array(
    vt: VARENUM,
    count: usize,
    mut put: impl FnMut(*mut SAFEARRAY, i32) -> Result<()>,
) -> Result<*mut SAFEARRAY> {
    let ptr = unsafe { SafeArrayCreateVector(vt, 0, count as u32) };
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY.into());
    }
    for i in 0..count as i32 {
        if let Err(e) = put(ptr, i) {
            unsafe {
                let _ = SafeArrayDestroy(ptr);
            }
            return Err(e);
        }
    }
    Ok(ptr)
}

impl Element {
    fn id(&self) -> usize {
        self.child.as_ref().map_or(0, |r| r.command)
    }

    fn resolve(&self, a: &App) -> Result<(Area, A)> {
        let id = self.id();
        let (r, act) = node(a, id).map_err(|_| unavailable())?;
        if let Some(stamp) = &self.child
            && *stamp != Request::new(a, act, id)
        {
            return Err(unavailable());
        }
        Ok((r, act))
    }

    fn read<T>(&self, run: impl FnOnce(&App, Area, A) -> Result<T>) -> Result<T> {
        read_app(self.window, |a| {
            let (r, act) = self.resolve(a)?;
            run(a, r, act)
        })
    }

    fn property(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        self.read(|a, _, act| {
            let file = matches!(act, A::Item(..));
            let is_root = self.child.is_none();
            Ok(match id {
                UIA_ControlTypePropertyId => VARIANT::from(control_type(act).0),
                UIA_NamePropertyId => VARIANT::from(BSTR::from(name(a, act).as_str())),
                UIA_AcceleratorKeyPropertyId => VARIANT::from(BSTR::from(shortcut(act))),
                UIA_HelpTextPropertyId if is_root => VARIANT::from(BSTR::from(a.message.as_str())),
                UIA_HelpTextPropertyId if act == A::Path => {
                    VARIANT::from(BSTR::from(a.pane().folder.path.to_string_lossy().as_ref()))
                }
                UIA_IsContentElementPropertyId | UIA_IsControlElementPropertyId => {
                    VARIANT::from(true)
                }
                UIA_IsEnabledPropertyId => VARIANT::from(a.editing.is_none()),
                UIA_IsOffscreenPropertyId => VARIANT::from(false),
                UIA_IsKeyboardFocusablePropertyId => VARIANT::from(is_root || file),
                UIA_HasKeyboardFocusPropertyId => {
                    VARIANT::from(unsafe { GetFocus() } == a.hwnd && focus(a) as usize == self.id())
                }
                UIA_SelectionItemIsSelectedPropertyId if file => VARIANT::from(selected(a, act)),
                _ => VARIANT::default(),
            })
        })
    }

    fn navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        self.read(|a, _, _| {
            let id = self.id();
            let count = children(a).count();
            let to = match direction {
                NavigateDirection_FirstChild if id == 0 && count > 0 => 1,
                NavigateDirection_LastChild if id == 0 && count > 0 => count,
                NavigateDirection_Parent if id > 0 => 0,
                NavigateDirection_NextSibling if id > 0 && id < count => id + 1,
                NavigateDirection_PreviousSibling if id > 1 => id - 1,
                _ => return missing(),
            };
            provider(a, to)?.cast()
        })
    }

    fn bounds(&self) -> Result<UiaRect> {
        self.read(|a, r, _| {
            let mut origin = POINT {
                x: a.px(r.0),
                y: a.px(r.1),
            };
            unsafe {
                ClientToScreen(a.hwnd, &mut origin).ok()?;
            }
            Ok(UiaRect {
                left: origin.x as f64,
                top: origin.y as f64,
                width: a.px(r.2) as f64,
                height: a.px(r.3) as f64,
            })
        })
    }

    fn runtime_id(&self) -> Result<*mut SAFEARRAY> {
        let Some(stamp) = &self.child else {
            return Ok(std::ptr::null_mut());
        };
        let (side, index) = match stamp.action {
            A::Item(s, i) => (s as i32, i as i32),
            _ => (-1, -1),
        };
        let values = [
            UiaAppendRuntimeId as i32,
            stamp.generation as i32,
            self.id() as i32,
            side,
            index,
        ];
        array(VT_I4, values.len(), |ptr, i| unsafe {
            SafeArrayPutElement(ptr, &i, (&raw const values[i as usize]).cast())
        })
    }

    fn select(&self, add: Option<bool>) -> Result<()> {
        APP.with(|slot| {
            let mut slot = slot
                .try_borrow_mut()
                .map_err(|_| Error::from(RPC_E_SERVERCALL_RETRYLATER))?;
            let a = slot
                .as_mut()
                .filter(|a| a.hwnd.0 as usize == self.window)
                .ok_or_else(unavailable)?;
            let (_, act) = self.resolve(a)?;
            let A::Item(side, index) = act else {
                return unsupported();
            };
            if a.editing.is_some() {
                return Err(RPC_E_SERVERCALL_RETRYLATER.into());
            }
            if add == Some(selected(a, act)) {
                return Ok(());
            }
            a.side(side);
            a.p().folder.click(index, add.is_some(), false);
            a.load_preview();
            a.redraw();
            Ok(())
        })
    }

    fn focus(&self) -> Result<()> {
        self.read(|_, _, act| {
            if matches!(act, A::Item(..) | A::Empty) {
                Ok(())
            } else {
                unsupported()
            }
        })?;
        let hwnd = HWND(self.window as _);
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
            if GetFocus() != hwnd {
                return Err(E_FAIL.into());
            }
        }
        if self.child.is_some() {
            self.select(None)
        } else {
            Ok(())
        }
    }
}

// Share the fragment protocol while keeping the root-only interfaces off
// child objects. COM marshals calls back to the window's apartment.
macro_rules! fragment {
    ($provider:ty) => {
        impl IRawElementProviderSimple_Impl for $provider {
            fn ProviderOptions(&self) -> Result<ProviderOptions> {
                Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
            }
            fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
                self.pattern(id)
            }
            fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
                self.element.property(id)
            }
            fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
                if self.element.child.is_some() {
                    return missing();
                }
                let api = Automation::get().ok_or_else(unavailable)?;
                let mut provider = std::ptr::null_mut();
                unsafe {
                    (api.host)(HWND(self.element.window as _), &mut provider).ok()?;
                    windows::core::Type::from_abi(provider)
                }
            }
        }

        impl IRawElementProviderFragment_Impl for $provider {
            fn Navigate(
                &self,
                direction: NavigateDirection,
            ) -> Result<IRawElementProviderFragment> {
                self.element.navigate(direction)
            }
            fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
                self.element.runtime_id()
            }
            fn BoundingRectangle(&self) -> Result<UiaRect> {
                self.element.bounds()
            }
            fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
                Ok(std::ptr::null_mut())
            }
            fn SetFocus(&self) -> Result<()> {
                self.element.focus()
            }
            fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
                root(self.element.window).cast()
            }
        }
    };
}
fragment!(Root_Impl);
fragment!(Child_Impl);

impl Root_Impl {
    fn pattern(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        match id {
            UIA_SelectionPatternId => self.to_interface::<ISelectionProvider>().cast(),
            _ => missing(),
        }
    }
}

impl Child_Impl {
    fn pattern(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        match id {
            UIA_InvokePatternId => self.to_interface::<IInvokeProvider>().cast(),
            UIA_SelectionItemPatternId
                if matches!(
                    self.element.child.as_ref().map(|r| r.action),
                    Some(A::Item(..))
                ) =>
            {
                self.to_interface::<ISelectionItemProvider>().cast()
            }
            _ => missing(),
        }
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        self.element
            .read(|a, _, _| provider(a, hit_test(a, x as i32, y as i32)?)?.cast())
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        self.element.read(|a, _, _| {
            if unsafe { GetFocus() } != a.hwnd {
                return missing();
            }
            provider(a, focus(a) as usize)?.cast()
        })
    }
}

impl ISelectionProvider_Impl for Root_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        self.element.read(|a, _, _| {
            let selected_rows: Vec<_> = children(a)
                .enumerate()
                .filter_map(|(idx, (_, act))| {
                    (matches!(act, A::Item(..)) && selected(a, act)).then_some((idx + 1, act))
                })
                .collect();
            array(VT_UNKNOWN, selected_rows.len(), |ptr, i| {
                let (id, action) = selected_rows[i as usize];
                let item = child(a, id, action);
                unsafe { SafeArrayPutElement(ptr, &i, item.as_raw()) }
            })
        })
    }
    fn CanSelectMultiple(&self) -> Result<BOOL> {
        Ok(true.into())
    }
    fn IsSelectionRequired(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

impl IInvokeProvider_Impl for Child_Impl {
    fn Invoke(&self) -> Result<()> {
        self.element
            .read(|a, _, act| queue(a, self.element.id(), act, true))
    }
}

impl ISelectionItemProvider_Impl for Child_Impl {
    fn Select(&self) -> Result<()> {
        self.element.select(None)
    }
    fn AddToSelection(&self) -> Result<()> {
        self.element.select(Some(true))
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        self.element.select(Some(false))
    }
    fn IsSelected(&self) -> Result<BOOL> {
        self.element.read(|a, _, act| Ok(selected(a, act).into()))
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        Ok(root(self.element.window))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_and_file_expose_distinct_patterns_and_reject_detached_access() {
        let client = root(0);
        assert!(client.cast::<IRawElementProviderFragmentRoot>().is_ok());
        assert!(client.cast::<IInvokeProvider>().is_err());
        let file: IRawElementProviderSimple = Child {
            element: Element {
                window: 0,
                child: Some(Request {
                    action: A::Item(0, 5),
                    generation: 1,
                    window: 0,
                    target: None,
                    command: 4,
                }),
            },
        }
        .into();
        assert!(file.cast::<IRawElementProviderFragmentRoot>().is_err());
        unsafe {
            assert!(client.GetPatternProvider(UIA_SelectionPatternId).is_ok());
            assert!(file.GetPatternProvider(UIA_SelectionItemPatternId).is_ok());
            assert!(file.cast::<IInvokeProvider>().unwrap().Invoke().is_err());
            assert!(
                file.cast::<ISelectionItemProvider>()
                    .unwrap()
                    .Select()
                    .is_err()
            );
            let fragment = file.cast::<IRawElementProviderFragment>().unwrap();
            let id = fragment.GetRuntimeId().unwrap();
            assert!(!id.is_null());
            SafeArrayDestroy(id).unwrap();
        }
    }
}
