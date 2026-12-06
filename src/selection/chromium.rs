//! Chromium embedders can expose web content through MSAA/IAccessible2 even
//! when their UI Automation proxy has no TextPattern. Querying IA2 also asks
//! Chromium to publish its web accessibility tree, asynchronously on first use.
use super::{
    MAX_SELECTION_RANGES, MAX_SELECTION_UNITS, Selected, Source, read_uia, retry_selection,
};
use std::{cell::OnceCell, ffi::c_void};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        System::{
            Com::{IDispatch, IServiceProvider},
            Variant::VARIANT,
        },
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::{BOOL, BSTR, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface},
};

// IAccessibleText.idl, Linux Foundation IAccessible2 API. Offsets are UTF-16.
#[repr(transparent)]
#[derive(Clone)]
struct AccessibleText(IUnknown);
unsafe impl Interface for AccessibleText {
    type Vtable = TextVtable;
    const IID: GUID = GUID::from_u128(0x24fd2ffb_3aad_4a08_8335_a3ad89c0fb4b);
}
#[repr(C)]
struct TextVtable {
    base: IUnknown_Vtbl,
    before_count: [usize; 4],
    count: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    offset_at_point: usize,
    selection: unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut i32) -> HRESULT,
    text: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *const u16) -> HRESULT,
}

#[repr(transparent)]
#[derive(Clone)]
struct Hypertext(IUnknown);
unsafe impl Interface for Hypertext {
    type Vtable = HypertextVtable;
    const IID: GUID = GUID::from_u128(0x6b4f8bbf_f1f2_418a_b35e_a195bc4103b9);
}
#[repr(C)]
struct HypertextVtable {
    text: TextVtable,
    remaining_text_methods: [usize; 11],
    hyperlink_count: usize,
    hyperlink: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT,
    hyperlink_index: unsafe extern "system" fn(*mut c_void, i32, *mut i32) -> HRESULT,
}
impl Hypertext {
    fn embedded_at(&self, offset: i32) -> Option<IAccessible> {
        let mut index = -1;
        let mut link = std::ptr::null_mut();
        unsafe {
            if (self.vtable().hyperlink_index)(self.as_raw(), offset, &mut index).is_err()
                || index < 0
            {
                return None;
            }
            if (self.vtable().hyperlink)(self.as_raw(), index, &mut link).is_err() {
                return None;
            }
            IUnknown::from_raw_borrowed(&link)?;
            IUnknown::from_raw(link).cast().ok()
        }
    }
}

#[repr(transparent)]
#[derive(Clone)]
struct Accessible2(IUnknown);
unsafe impl Interface for Accessible2 {
    type Vtable = Accessible2Vtable;
    const IID: GUID = GUID::from_u128(0xe89f726e_c4f4_4c19_bb19_b647d7fa8478);
}
#[repr(C)]
struct Accessible2Vtable {
    base: IAccessible_Vtbl,
    relations: [usize; 3],
    role: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
}
fn starts_block(element: &IAccessible) -> bool {
    const IA2_ROLE_HEADING: i32 = 0x414;
    const IA2_ROLE_PARAGRAPH: i32 = 0x41e;
    let Some(node) = element
        .cast::<IServiceProvider>()
        .ok()
        .and_then(|p| unsafe { p.QueryService::<Accessible2>(&Accessible2::IID).ok() })
    else {
        return false;
    };
    let mut role = 0;
    unsafe { (node.vtable().role)(node.as_raw(), &mut role) }.is_ok()
        && (matches!(role, IA2_ROLE_HEADING | IA2_ROLE_PARAGRAPH)
            || role as u32 == ROLE_SYSTEM_LISTITEM)
}

fn is_renderer(window: HWND) -> bool {
    let mut class = [0; 48];
    let count = unsafe { GetClassNameW(window, &mut class) } as usize;
    class[..count]
        .iter()
        .copied()
        .eq("Chrome_RenderWidgetHostHWND".encode_utf16())
}
fn containing_renderer(renderers: &[HWND], source: HWND, mut window: HWND) -> Option<HWND> {
    while !window.is_invalid() {
        if renderers.contains(&window) {
            return Some(window);
        }
        if window == source {
            break;
        }
        window = unsafe { GetAncestor(window, GA_PARENT) };
    }
    None
}

fn renderer_at_point(renderers: &[HWND], source: HWND, point: POINT) -> Option<HWND> {
    let hit = unsafe { WindowFromPhysicalPoint(point) };
    if hit.is_invalid() || unsafe { GetAncestor(hit, GA_ROOT) } != source {
        return None;
    }
    containing_renderer(renderers, source, hit).or_else(|| {
        // Some hosts receive native hit tests on behalf of their renderer children.
        renderers.iter().copied().find(|&renderer| {
            let mut rect = RECT::default();
            unsafe { IsChild(hit, renderer) }.as_bool()
                && unsafe { GetWindowRect(renderer, &mut rect) }.is_ok()
                && (rect.left..rect.right).contains(&point.x)
                && (rect.top..rect.bottom).contains(&point.y)
        })
    })
}

fn prioritize_renderers(renderers: &mut [HWND], focused: Option<HWND>, pointed: Option<HWND>) {
    renderers.sort_by_key(|&window| (Some(window) != focused, Some(window) != pointed));
}

pub(super) fn renderer_windows(origin: Source) -> Vec<usize> {
    let source = HWND(origin.window as _);
    let mut visible = Vec::new();
    if source.is_invalid() {
        return Vec::new();
    }
    if is_renderer(source) && unsafe { IsWindowVisible(source) }.as_bool() {
        visible.push(source);
    }
    unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
        if unsafe { IsWindowVisible(hwnd) }.as_bool() && is_renderer(hwnd) {
            unsafe { &mut *(param.0 as *mut Vec<HWND>) }.push(hwnd);
        }
        true.into()
    }
    let _ = unsafe {
        EnumChildWindows(
            Some(source),
            Some(collect),
            LPARAM((&raw mut visible) as isize),
        )
    };
    if visible.len() >= 2 {
        let focused = containing_renderer(&visible, source, HWND(origin.focus_window as _));
        let pointed = origin
            .pointer
            .and_then(|point| renderer_at_point(&visible, source, point));
        prioritize_renderers(&mut visible, focused, pointed);
    }
    visible
        .into_iter()
        .map(|window| window.0 as usize)
        .collect()
}

fn client(renderer: HWND) -> Option<IAccessible> {
    let mut raw = std::ptr::null_mut();
    unsafe {
        AccessibleObjectFromWindow(renderer, OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut raw)
            .ok()?;
        IAccessible::from_raw_borrowed(&raw)?;
        Some(IAccessible::from_raw(raw))
    }
}
fn child(root: &IAccessible, value: &VARIANT) -> Option<IAccessible> {
    if let Ok(dispatch) = IDispatch::try_from(value) {
        dispatch.cast().ok()
    } else if i32::try_from(value).ok()? == 0 {
        Some(root.clone())
    } else {
        unsafe { root.get_accChild(value) }.ok()?.cast().ok()
    }
}
fn text_pattern(element: &IAccessible) -> Option<AccessibleText> {
    let service = element.cast::<IServiceProvider>().ok()?;
    unsafe { service.QueryService::<AccessibleText>(&IAccessible::IID) }.ok()
}
fn protected(element: &IAccessible) -> Option<bool> {
    let state = unsafe { element.get_accState(&0_i32.into()) }.ok()?;
    Some(i32::try_from(&state).ok()? as u32 & STATE_SYSTEM_PROTECTED != 0)
}
fn unprotected_text_pattern(element: &IAccessible) -> Result<Option<AccessibleText>, Selected> {
    if protected(element).ok_or(Selected::Empty)? {
        return Err(Selected::Protected);
    }
    Ok(text_pattern(element))
}
fn selected_text(element: &IAccessible, active: &dyn Fn() -> bool) -> Selected {
    if !active() {
        return Selected::Empty;
    }
    let pattern = match unprotected_text_pattern(element) {
        Ok(Some(pattern)) => pattern,
        Ok(None) => return Selected::Empty,
        Err(result) => return result,
    };
    let mut units = Vec::new();
    match collect_selection(&pattern, active, 0, &mut units) {
        Ok(()) => {
            let text = String::from_utf16_lossy(&units);
            if text.trim().is_empty() {
                Selected::Empty
            } else {
                Selected::Text(text)
            }
        }
        Err(result) => result,
    }
}

fn append(output: &mut Vec<u16>, units: &[u16]) -> Result<(), Selected> {
    if units.len() > MAX_SELECTION_UNITS - output.len() {
        return Err(Selected::Empty);
    }
    output.extend_from_slice(units);
    Ok(())
}

// IA2 offsets count UTF-16 units. Only the embedded objects inside this
// selected range can contribute text, and each reports its own clipped range.
fn append_range<T>(
    range: &[u16],
    output: &mut Vec<u16>,
    mut resolve: impl FnMut(usize) -> Result<Option<T>, Selected>,
    mut collect: impl FnMut(T, bool, &mut Vec<u16>) -> Result<(), Selected>,
) -> Result<(), Selected> {
    let mut from = 0;
    let range_start = output.len();
    for (offset, _) in range
        .iter()
        .enumerate()
        .filter(|(_, unit)| **unit == 0xfffc)
    {
        append(output, &range[from..offset])?;
        if let Some(child) = resolve(offset)? {
            let adjacent = from == offset && output.len() > range_start;
            collect(child, adjacent, output)?;
        }
        from = offset + 1;
    }
    append(output, &range[from..])
}

fn collect_selection(
    pattern: &AccessibleText,
    active: &dyn Fn() -> bool,
    depth: u8,
    output: &mut Vec<u16>,
) -> Result<(), Selected> {
    if !active() || depth > 32 {
        return Err(Selected::Empty);
    }
    let mut count = 0;
    if unsafe { (pattern.vtable().count)(pattern.as_raw(), &mut count) }.is_err()
        || !(1..=MAX_SELECTION_RANGES).contains(&count)
    {
        return Err(Selected::Empty);
    }
    for i in 0..count {
        if !active() {
            return Err(Selected::Empty);
        }
        let (mut start, mut end) = (0, 0);
        if unsafe { (pattern.vtable().selection)(pattern.as_raw(), i, &mut start, &mut end) }
            .is_err()
            || start < 0
            || end <= start
            || (end - start) as usize > MAX_SELECTION_UNITS - output.len()
        {
            return Err(Selected::Empty);
        }
        let mut raw = std::ptr::null();
        let hr = unsafe { (pattern.vtable().text)(pattern.as_raw(), start, end, &mut raw) };
        let range = unsafe { BSTR::from_raw(raw) };
        if hr.is_err() || range.len() != (end - start) as usize {
            return Err(Selected::Empty);
        }
        if i > 0 {
            append(output, &[10])?;
        }
        let hypertext = OnceCell::new();
        append_range(
            &range,
            output,
            |offset| {
                if !active() {
                    return Err(Selected::Empty);
                }
                let Some(embedded) = hypertext
                    .get_or_init(|| pattern.cast::<Hypertext>().ok())
                    .as_ref()
                    .and_then(|h| h.embedded_at(start + offset as i32))
                else {
                    return Ok(None);
                };
                Ok(unprotected_text_pattern(&embedded)?.map(|text| (embedded, text)))
            },
            |(embedded, text), adjacent, output| {
                if adjacent && starts_block(&embedded) {
                    append(output, &[10])?;
                }
                collect_selection(&text, active, depth + 1, output)
            },
        )?;
    }
    Ok(())
}

fn legacy_selection(
    renderer: HWND,
    source: HWND,
    pointer: Option<POINT>,
    active: &dyn Fn() -> bool,
) -> Selected {
    let Some(root) = client(renderer) else {
        return Selected::Empty;
    };
    if !active() {
        return Selected::Empty;
    }
    let focus = unsafe { root.accFocus() }
        .ok()
        .and_then(|v| child(&root, &v));
    if focus.as_ref().and_then(protected) == Some(true) {
        return Selected::Protected;
    }
    // A hovered link can report only the suffix of a selection spanning two
    // elements. Prefer the document, which reports both endpoints.
    match selected_text(&root, active) {
        Selected::Empty => (),
        result => return result,
    }
    if let Some(element) = &focus {
        match selected_text(element, active) {
            Selected::Empty => (),
            result => return result,
        }
    }
    if let Some(p) = pointer
        && active()
        && renderer_at_point(&[renderer], source, p).is_some()
        && let Ok(hit) = unsafe { root.accHitTest(p.x, p.y) }
        && let Some(element) = child(&root, &hit)
    {
        match selected_text(&element, active) {
            Selected::Empty => (),
            result => return result,
        }
    }
    Selected::Empty
}

const RETRY_DELAYS_MS: &[u64] = &[0, 35, 80, 160, 280, 400];

fn probe_renderer(
    in_scope: impl Fn() -> bool,
    read: impl FnOnce() -> Selected,
) -> Option<Selected> {
    if !in_scope() {
        return None;
    }
    match read() {
        Selected::Text(_) if !in_scope() => None,
        result => Some(result),
    }
}

fn read_attempt(
    attempt: usize,
    renderers: &[usize],
    active: &dyn Fn() -> bool,
    mut probe: impl FnMut(usize) -> Option<Selected>,
    fallback: impl FnOnce() -> Selected,
) -> Selected {
    let mut probed = false;
    for &renderer in renderers {
        if !active() {
            return Selected::Empty;
        }
        match probe(renderer) {
            Some(Selected::Empty) => probed = true,
            Some(result) => return result,
            None => (),
        }
    }
    if (!probed || matches!(attempt, 1 | 3 | 5)) && active() {
        fallback()
    } else {
        Selected::Empty
    }
}

pub(super) fn read_with_retry(
    automation: &IUIAutomation,
    origin: Source,
    renderers: &[usize],
    active: &dyn Fn() -> bool,
) -> Option<String> {
    let source = HWND(origin.window as _);
    // A populated shell can still be waiting for a frame to publish its selection.
    retry_selection(RETRY_DELAYS_MS, active, |attempt| {
        read_attempt(
            attempt,
            renderers,
            active,
            |handle| {
                let renderer = HWND(handle as _);
                let in_scope = || {
                    active()
                        && !renderer.is_invalid()
                        && unsafe { GetAncestor(renderer, GA_ROOT) } == source
                        && unsafe { IsWindowVisible(renderer) }.as_bool()
                };
                probe_renderer(
                    || in_scope() && is_renderer(renderer),
                    || legacy_selection(renderer, source, origin.pointer, &in_scope),
                )
            },
            || read_uia(automation, origin, active),
        )
    })
}

#[cfg(test)]
#[path = "chromium_test.rs"]
mod tests;
